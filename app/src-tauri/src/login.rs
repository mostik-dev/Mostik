//! Yandex ID login window.
//!
//! The user types the login, password and captcha on the Yandex page themselves.
//! When Yandex ID sends them back to `telemost.360.yandex.ru`, the session cookies are taken and the window closes.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use mostik_yandex::endpoints::passport_login_url;
use mostik_yandex::session::{CookieJar, StoredCookie};
use serde_json::{Value, json};
use tauri::webview::PageLoadEvent;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tokio::sync::oneshot;

/// Label prefix of login windows; each window gets its own number.
const LABEL_PREFIX: &str = "login-";
const RETURN_HOST: &str = "telemost.360.yandex.ru";

static NEXT_WINDOW: AtomicU32 = AtomicU32::new(1);

/// The way through the login window, rewritten to `probe-login.json` on every step when the
/// diagnostics are on (`MOSTIK_PROBE=1`, see [`crate::backend::probing`]): page addresses
/// without the query (it may carry tokens), load errors and the cookie names on return, never
/// their values. Sign-in problems on other machines are read from it.
#[derive(Clone)]
struct Trace {
    app: AppHandle,
    steps: Arc<Mutex<Vec<Value>>>,
}

impl Trace {
    fn new(app: &AppHandle) -> Self {
        let trace = Self {
            app: app.clone(),
            steps: Arc::default(),
        };
        trace.note(json!({ "opened": mostik_yandex::identity::ua_suffix() }));
        trace
    }

    fn note(&self, step: Value) {
        if !crate::backend::probing() {
            return;
        }
        if let Ok(mut steps) = self.steps.lock() {
            steps.push(step);
            crate::backend::write_probe(&self.app, "probe-login.json", &Value::Array(steps.clone()));
        }
    }
}

/// Scheme, host and path of a page: the query and the fragment may carry tokens. The path only of a page
/// of the network: that of `data:` is the page itself.
fn bare(url: &Url) -> String {
    let path = if is_encrypted(url) { url.path() } else { "" };
    format!("{}{path}", scheme_and_host(url))
}

/// Whether `url` is https, or of the test stand of a debug build.
fn is_encrypted(url: &Url) -> bool {
    url.scheme() == "https" || mostik_yandex::endpoints::is_stand_url(url)
}

/// Whether the window may go to `url`: only https. A redirect asks again with its new address. On Linux
/// and macOS the frames of a page ask here too, and nothing tells them from the page, so what they may
/// hold besides https (`about:`, `blob:`, `data:`) passes; none of it comes over the network. On Windows
/// only the page asks.
fn may_open(url: &Url) -> bool {
    is_encrypted(url) || cfg!(not(windows)) && matches!(url.scheme(), "about" | "blob" | "data")
}

/// Tells the user why window `label` stays as it was: a page that is not https was not opened. One
/// message at a time: a page may try again and again.
fn tell_refused(app: &AppHandle, label: &str, url: &Url, shown: &Arc<AtomicBool>) {
    if shown.swap(true, Ordering::SeqCst) {
        return;
    }
    let text = format!(
        "{} {}\n\n{}",
        crate::backend::text(app, "Мостик не открыл адрес", "Mostik did not open the address"),
        scheme_and_host(url),
        crate::backend::text(
            app,
            "В окне входа открываются только страницы с шифрованием (https): на других пароль могут \
             перехватить. Если войти просит сама сеть (в гостинице, в кафе), войдите в неё в браузере, \
             а потом в Мостик.",
            "The sign-in window opens only encrypted pages (https): on others your password could be \
             intercepted. If it is the network that asks you to sign in (in a hotel, in a café), do it in \
             your browser, then sign in to Mostik.",
        ),
    );
    let title = crate::backend::text(app, "Страница не открыта", "Page not opened");
    let (app, label, shown) = (app.clone(), label.to_owned(), shown.clone());
    // Not from inside the webview's question whether to go there.
    tauri::async_runtime::spawn(async move {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            // Not once the window is closed.
            if let Some(window) = handle.get_webview_window(&label) {
                show_message(&window, title, &text, shown);
            }
        });
    });
}

/// A message of the sign-in window: it goes with it. Of GTK itself: the dialog plugin's has no parent on
/// Linux.
#[cfg(target_os = "linux")]
fn show_message(window: &tauri::WebviewWindow, title: &str, text: &str, shown: Arc<AtomicBool>) {
    use gtk::prelude::*;

    let Ok(parent) = window.gtk_window() else { return };
    let dialog = gtk::MessageDialog::new(
        Some(&parent),
        gtk::DialogFlags::DESTROY_WITH_PARENT,
        gtk::MessageType::Warning,
        gtk::ButtonsType::Ok,
        title,
    );
    dialog.set_title(title);
    dialog.set_secondary_text(Some(text));
    dialog.connect_response(|dialog, _| dialog.close());
    dialog.connect_destroy(move |_| shown.store(false, Ordering::SeqCst));
    dialog.show_all();
}

/// A message of the sign-in window: it goes with it.
#[cfg(not(target_os = "linux"))]
fn show_message(window: &tauri::WebviewWindow, title: &str, text: &str, shown: Arc<AtomicBool>) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

    window
        .dialog()
        .message(text)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .parent(window)
        .show(move |_| shown.store(false, Ordering::SeqCst));
}

/// What is told of a refused address: the rest of it may carry tokens.
fn scheme_and_host(url: &Url) -> String {
    match url.host_str() {
        Some(host) => format!("{}://{host}", url.scheme()),
        None => format!("{}:", url.scheme()),
    }
}

/// The most characters of a host the title shows.
const TITLE_HOST: usize = 40;

/// The title of the window while it shows page `url`: its host first, as the window has no address
/// bar. A long host keeps its end, which tells whose it is. None for a page without a host.
fn title_of(url: &Url, title: &str) -> String {
    // By the origin: a `blob:` page is of the site that made it.
    let origin = Url::parse(&url.origin().ascii_serialization());
    let Some(host) = origin.as_ref().ok().and_then(Url::host_str) else {
        return title.to_owned();
    };
    // Cut by bytes: the host of a parsed URL is ASCII, other letters are in punycode.
    match host.len().checked_sub(TITLE_HOST) {
        Some(cut @ 1..) => format!("…{} | {title}", &host[cut..]),
        _ => format!("{host} | {title}"),
    }
}

fn window_title(app: &AppHandle) -> &'static str {
    crate::backend::text(
        app,
        "Вход через Яндекс ID | Мостик (неофициальный клиент)",
        "Sign in with Yandex ID | Mostik (unofficial client)",
    )
}

#[cfg(not(target_os = "macos"))]
type Cookies = Vec<tauri::webview::Cookie<'static>>;

/// Tauri waits on a channel for cookies_for_url and unwraps the result. Closing the
/// window during that wait can drop the sender before it answers.
#[cfg(not(target_os = "macos"))]
fn cookie_query(query: impl FnOnce() -> tauri::Result<Cookies>) -> Result<Cookies, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(query))
        .map_err(|_| "login window closed".to_owned())?
        .map_err(|e| e.to_string())
}

/// Tauri's Cookie::domain() strips the leading dot. Ask the browser's cookie store which
/// cookies apply to a child host, once per domain and path. No network request is made.
#[cfg(not(target_os = "macos"))]
fn browser_jar(
    mut all: impl FnMut() -> Result<Cookies, String>,
    mut for_url: impl FnMut(Url) -> Result<Cookies, String>,
) -> Result<CookieJar, String> {
    let mut read = || {
        let mut jar = CookieJar::from_cookies(all()?.iter().map(|c| StoredCookie::from_browser(c, true)));
        let mut scopes = std::collections::HashMap::new();
        for c in &mut jar.cookies {
            let Ok(mut url) = Url::parse(&format!("https://scope.{}/", c.domain)) else {
                continue;
            };
            url.set_path(&c.path);
            // A failed lookup leaves other cookies host-only. Cache the failure too:
            // a session cookie sharing this scope must still trigger a fresh read.
            let matching = match scopes.entry(url.clone()).or_insert_with(|| for_url(url)) {
                Ok(cookies) => cookies,
                Err(e) if c.is_session() => return Err(e.clone()),
                Err(_) => continue,
            };
            c.host_only = !matching.iter().any(|other| {
                other.domain() == Some(&c.domain)
                    && other.path().unwrap_or("/") == c.path
                    && other.name() == c.name
                    && other.value() == c.value
            });
        }
        Ok(jar)
    };
    let jar: CookieJar = read()?;
    // The session may have rotated between the two reads. Recheck both the value and
    // its scope once, without ever promoting a host-only cookie on a guess.
    if jar.cookies.iter().any(|c| c.is_session() && c.host_only) {
        return read();
    }
    Ok(jar)
}

#[cfg(not(target_os = "macos"))]
async fn login_cookies(win: &tauri::WebviewWindow) -> Result<CookieJar, String> {
    browser_jar(
        || cookie_query(|| win.cookies()),
        |url| cookie_query(|| win.cookies_for_url(url)),
    )
}

/// On macOS wry implements cookies_for_url with exact domain equality, so read the original
/// domain (with the dot for a domain cookie) straight from the login window's WKHTTPCookieStore.
#[cfg(target_os = "macos")]
async fn login_cookies(win: &tauri::WebviewWindow) -> Result<CookieJar, String> {
    use objc2_foundation::{NSArray, NSHTTPCookie};
    use objc2_web_kit::WKWebView;
    use std::ptr::NonNull;

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    win.with_webview(move |pw| {
        // SAFETY: with_webview supplies a live WKWebView on its own thread. WebKit supplies
        // a nonnull array valid for the duration of the completion handler.
        unsafe {
            let view = &*pw.inner().cast::<WKWebView>();
            let store = view.configuration().websiteDataStore().httpCookieStore();
            store.getAllCookies(&block2::RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
                let cookies = cookies.as_ref().to_vec();
                let jar = CookieJar::from_cookies(cookies.iter().map(|c| stored_cookie(c)));
                let _ = tx.send(jar);
            }));
        }
    })
    .map_err(|e| e.to_string())?;
    rx.recv().await.ok_or_else(|| "login window closed".to_owned())
}

/// A cookie of WebKit's with the scope it has there: a leading dot marks a domain cookie.
#[cfg(target_os = "macos")]
pub(crate) fn stored_cookie(c: &objc2_foundation::NSHTTPCookie) -> StoredCookie {
    let domain = c.domain().to_string();
    StoredCookie {
        name: c.name().to_string(),
        value: c.value().to_string(),
        host_only: !domain.starts_with('.'),
        domain: domain.trim_start_matches('.').to_ascii_lowercase(),
        path: c.path().to_string(),
        secure: c.isSecure(),
        http_only: c.isHTTPOnly(),
        expires: c.expiresDate().map(|d| d.timeIntervalSince1970() as i64),
        same_site: if objc2::available!(macos = 10.15) {
            c.sameSitePolicy().map(|s| s.to_string())
        } else {
            None
        },
    }
}

/// Retry a failed browser read once. A second failure ends this login attempt:
/// the Telemost page may never load again to trigger another read.
async fn read_login_cookies<F: Future<Output = Result<CookieJar, String>>>(
    mut read: impl FnMut() -> F,
    failed: impl FnOnce(&str),
) -> Option<CookieJar> {
    if let Ok(jar) = read().await {
        return Some(jar);
    }
    match read().await {
        Ok(jar) => Some(jar),
        Err(e) => {
            eprintln!("login: could not read session cookies: {e}");
            failed(&e);
            None
        }
    }
}

/// Opens the login window. The channel closes without a value if the user closes the window.
pub fn open(app: &AppHandle) -> Result<oneshot::Receiver<CookieJar>, String> {
    // Closing is asynchronous, so a new window cannot reuse the old label: it gets a fresh one.
    for (label, window) in app.webview_windows() {
        if label.starts_with(LABEL_PREFIX) {
            let _ = window.close();
        }
    }
    let label = format!("{LABEL_PREFIX}{}", NEXT_WINDOW.fetch_add(1, Ordering::Relaxed));
    let (tx, rx) = oneshot::channel();
    let tx = Arc::new(Mutex::new(Some(tx)));
    let url = passport_login_url().parse().map_err(|e| format!("login URL: {e}"))?;
    let on_close = tx.clone();
    let trace = Trace::new(app);
    let on_load = trace.clone();
    let (asks, asking, refused) = (app.clone(), label.clone(), trace.clone());
    let told = Arc::new(AtomicBool::new(false));
    // No `on_new_window`: a page in a window of its own would come past `on_navigation` and the title, and
    // without a handler wry opens none on any system. With one that refuses, wry 0.57 on macOS asks for the
    // screen of the window first and panics when it is on none.
    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::External(url))
        // A clean store every time: the session the app uses lives in the password store, and
        // cookies left by an earlier account (or by a sign-out on the Yandex page) would make
        // Yandex ID return the old account or no session at all instead of the login form.
        .incognito(true)
        .title(window_title(app))
        .inner_size(540.0, 760.0)
        // Nothing to sign in with is a file: a page would save it without asking.
        .on_download(|_, _| false)
        .on_navigation(move |url| {
            let open = may_open(url);
            if !open {
                eprintln!("login: refused {}", scheme_and_host(url));
                refused.note(json!({ "refused": scheme_and_host(url) }));
                tell_refused(&asks, &asking, url, &told);
            }
            open
        })
        .on_page_load(move |win, payload| {
            let finished = payload.event() == PageLoadEvent::Finished;
            on_load.note(json!({ if finished { "finished" } else { "started" }: bare(payload.url()) }));
            // "Started" is the page in place of the one before, on every system. "Finished" may on Linux
            // and macOS name the page that is to come next; on Windows it names the one in place too, and
            // it alone may come for a page gone back to.
            if !finished || cfg!(windows) {
                let _ = win.set_title(&title_of(payload.url(), window_title(win.app_handle())));
            }
            if !finished || !is_return_url(payload.url()) {
                return;
            }
            let (tx, trace) = (tx.clone(), on_load.clone());
            // Cookies are read outside the window event handler.
            tauri::async_runtime::spawn(async move {
                let Some(jar) = read_login_cookies(
                    || login_cookies(&win),
                    |e| {
                        trace.note(json!({ "cookies_error": e }));
                        drop(tx.lock().ok().and_then(|mut t| t.take()));
                        let _ = win.close();
                    },
                )
                .await
                else {
                    return;
                };
                let names: Vec<String> = jar.cookies.iter().map(|c| format!("{}@{}", c.name, c.domain)).collect();
                trace.note(json!({ "cookies": names, "session": jar.has_session() }));
                if !jar.has_session() {
                    return;
                }
                if let Some(tx) = tx.lock().ok().and_then(|mut t| t.take()) {
                    let _ = tx.send(jar);
                }
                let _ = win.close();
            });
        })
        .build()
        .map_err(|e| format!("could not open the login window: {e}"))?;
    crate::webview::harden(&window);
    retry_failed_loads(&window, trace);
    // The window was closed before signing in: drop the sender so that `login` reports "sign-in cancelled".
    window.on_window_event(move |event| {
        if matches!(event, WindowEvent::Destroyed) {
            drop(on_close.lock().ok().and_then(|mut t| t.take()));
        }
    });
    Ok(rx)
}

fn is_return_url(url: &Url) -> bool {
    if mostik_yandex::endpoints::stand_origin().is_some() {
        return mostik_yandex::endpoints::is_stand_url(url) && url.path() == "/";
    }
    url.scheme() == "https" && url.host_str() == Some(RETURN_HOST)
}

/// A page of the login window that fails to load, for example over a connection the server has
/// already dropped, is loaded again: the window has no reload button, and the WebKit error page
/// would be a dead end. After a few attempts the error page shows.
#[cfg(target_os = "linux")]
fn retry_failed_loads(window: &tauri::WebviewWindow, trace: Trace) {
    use std::cell::Cell;
    use std::rc::Rc;
    use std::time::Duration;
    use webkit2gtk::{NetworkError, PolicyError, WebViewExt, glib};

    const RETRIES: u32 = 2;

    let _ = window.with_webview(move |pw| {
        let left = Rc::new(Cell::new(RETRIES));
        let view = pw.inner();
        let crashed = trace.clone();
        view.connect_web_process_terminated(move |_, reason| {
            crashed.note(json!({ "web_process_terminated": format!("{reason:?}") }));
        });
        view.connect_load_failed(move |view, _, uri, error| {
            // A navigation stopped on purpose (a new page, a closed window) is no failure.
            let stopped =
                error.kind::<NetworkError>() == Some(NetworkError::Cancelled) || error.kind::<PolicyError>().is_some();
            let retry = !stopped && left.get() > 0;
            let page = Url::parse(uri).map(|u| bare(&u)).unwrap_or_default();
            trace.note(json!({ "failed": page, "error": error.to_string(), "retry": retry }));
            if !retry {
                return false;
            }
            left.set(left.get() - 1);
            let (view, uri) = (view.clone(), uri.to_owned());
            glib::timeout_add_local_once(Duration::from_secs(1), move || view.load_uri(&uri));
            true
        });
    });
}

#[cfg(not(target_os = "linux"))]
fn retry_failed_loads(_window: &tauri::WebviewWindow, _trace: Trace) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_on_the_return_host_finishes_sign_in() {
        for (scheme_host, expected) in [
            ("https://telemost.360.yandex.ru", true),
            ("http://telemost.360.yandex.ru", false),
            ("https://telemost.360.yandex.ru.example.org", false),
        ] {
            assert_eq!(is_return_url(&Url::parse(scheme_host).unwrap()), expected);
        }
    }

    #[test]
    fn the_window_opens_only_encrypted_pages() {
        for (address, expected) in [
            ("https://passport.yandex.ru/auth?retpath=x", true),
            // A sign-in through the user's organization or a network's own page.
            ("https://login.example.org/", true),
            // What the frames of a page hold: on Windows they do not ask.
            ("about:blank", !cfg!(windows)),
            ("about:srcdoc", !cfg!(windows)),
            ("blob:https://passport.yandex.ru/0a1b", !cfg!(windows)),
            ("data:text/html,x", !cfg!(windows)),
            ("http://passport.yandex.ru/auth", false),
            ("http://192.168.1.1/portal", false),
            ("http://127.0.0.1:8123/auth", false),
            ("http://tauri.localhost/", false),
            ("tauri://localhost/", false),
            ("mostikfile://localhost/1", false),
            ("file:///etc/passwd", false),
            ("ftp://example.org/", false),
            ("mailto:a@example.org", false),
        ] {
            assert_eq!(may_open(&Url::parse(address).unwrap()), expected, "{address}");
        }
    }

    #[test]
    fn a_refused_address_is_told_without_what_may_be_secret() {
        for (address, expected) in [
            ("http://portal.example.org/a?token=1#b", "http://portal.example.org"),
            ("http://user:pass@example.org:8080/", "http://example.org"),
            ("mailto:a@example.org?subject=x", "mailto:"),
        ] {
            assert_eq!(scheme_and_host(&Url::parse(address).unwrap()), expected);
        }
    }

    #[test]
    fn the_trace_holds_no_query_and_no_page_itself() {
        for (address, expected) in [
            (
                "https://passport.yandex.ru/auth?a=1#b",
                "https://passport.yandex.ru/auth",
            ),
            ("http://portal.example.org/a?token=1", "http://portal.example.org"),
            ("data:text/html,secret", "data:"),
            ("blob:https://example.org/0a1b", "blob:"),
            ("about:blank", "about:"),
        ] {
            assert_eq!(bare(&Url::parse(address).unwrap()), expected);
        }
    }

    #[test]
    fn the_title_begins_with_the_host_of_the_page() {
        for (address, expected) in [
            ("https://passport.yandex.ru/auth?a#b", "passport.yandex.ru | Sign in"),
            ("https://passport.yandex.ru@example.org/", "example.org | Sign in"),
            // Letters that look like Latin ones stay in punycode.
            ("https://yаndex.ru/", "xn--yndex-4ve.ru | Sign in"),
            ("blob:https://example.org/0a1b", "example.org | Sign in"),
            ("about:blank", "Sign in"),
            ("data:text/html,x", "Sign in"),
        ] {
            assert_eq!(
                title_of(&Url::parse(address).unwrap(), "Sign in"),
                expected,
                "{address}"
            );
        }
        let long = format!("https://passport.yandex.ru.{}.example.org/", "a".repeat(60));
        let title = title_of(&Url::parse(&long).unwrap(), "Sign in");
        assert_eq!(title, format!("…{}.example.org | Sign in", "a".repeat(28)));
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod browser_tests {
    use super::*;
    use tauri::webview::Cookie;

    #[test]
    fn login_uses_browser_scope_even_when_the_dot_is_lost() {
        let domain = Cookie::build(("Session_id", "s"))
            .domain(".yandex.ru")
            .path("/")
            .http_only(true)
            .secure(true)
            .build();
        let host = Cookie::build(("local", "l"))
            .domain("yandex.ru")
            .path("/")
            .http_only(false)
            .build();
        let mut calls = 0;
        let jar = browser_jar(
            || Ok(vec![domain.clone(), host.clone()]),
            |url| {
                calls += 1;
                assert_eq!(url.as_str(), "https://scope.yandex.ru/");
                Ok(vec![domain.clone()])
            },
        )
        .unwrap();
        assert_eq!(calls, 1);
        assert!(jar.cookies[0].http_only && jar.cookies[0].secure);
        assert!(!jar.cookies[1].http_only);
        assert_eq!(jar.header_for("telemost.360.yandex.ru", "/"), "Session_id=s");
        assert_eq!(jar.header_for("yandex.ru", "/"), "Session_id=s; local=l");
        let closed = browser_jar(|| Ok(vec![domain.clone()]), |_| Ok(Vec::new())).unwrap();
        assert_eq!(closed.header_for("telemost.360.yandex.ru", "/"), "");
    }

    #[test]
    fn a_failed_scope_lookup_never_becomes_a_host_only_session() {
        let session = Cookie::build(("Session_id", "s")).domain(".yandex.ru").build();
        let jar = browser_jar(|| Ok(vec![session.clone()]), |_| Err("lookup failed".into()));
        assert_eq!(jar.unwrap_err(), "lookup failed");
        assert!(cookie_query(|| panic!("closed channel")).is_err());
    }

    #[test]
    fn unrelated_lookup_failure_keeps_only_that_cookie_on_its_host() {
        let local = Cookie::build(("local", "l")).domain("passport.yandex.ru").build();
        let session = Cookie::build(("Session_id", "s")).domain(".yandex.ru").build();
        let jar = browser_jar(
            || Ok(vec![local.clone(), session.clone()]),
            |url| match url.host_str() {
                Some("scope.yandex.ru") => Ok(vec![session.clone()]),
                _ => Err("lookup failed".into()),
            },
        )
        .unwrap();
        assert_eq!(jar.header_for(RETURN_HOST, "/"), "Session_id=s");
        assert_eq!(jar.header_for("passport.yandex.ru", "/"), "local=l; Session_id=s");
        assert_eq!(jar.header_for("sso.passport.yandex.ru", "/"), "Session_id=s");
    }

    #[tokio::test]
    async fn a_failed_session_lookup_retries_once_then_ends_the_attempt() {
        for recover in [true, false] {
            let session = Cookie::build(("Session_id", "s")).domain(".yandex.ru").build();
            let local = Cookie::build(("local", "l")).domain(".yandex.ru").build();
            let mut attempts = 0;
            let mut closed = false;
            let jar = read_login_cookies(
                || {
                    attempts += 1;
                    std::future::ready(browser_jar(
                        || Ok(vec![local.clone(), session.clone()]),
                        |_| {
                            if recover && attempts == 2 {
                                Ok(vec![session.clone()])
                            } else {
                                Err("lookup failed".into())
                            }
                        },
                    ))
                },
                |e| {
                    assert_eq!(e, "lookup failed");
                    closed = true;
                },
            )
            .await;
            assert_eq!(attempts, 2);
            assert_eq!(closed, !recover);
            if recover {
                assert_eq!(jar.unwrap().header_for(RETURN_HOST, "/"), "Session_id=s");
            } else {
                assert!(jar.is_none());
            }
        }
    }

    #[test]
    fn a_rotated_session_is_read_again_with_its_scope() {
        let session = |v| Cookie::build(("Session_id", v)).domain(".yandex.ru").build();
        let mut calls = 0;
        let jar = browser_jar(
            || {
                calls += 1;
                Ok(vec![session(if calls == 1 { "old" } else { "new" })])
            },
            |_| Ok(vec![session("new")]),
        )
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(jar.header_for(RETURN_HOST, "/"), "Session_id=new");
    }
}
