//! Mostik desktop shell: windows, tray, calls, the `mostikfile://` scheme and the IPC commands.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod appimage;
mod backend;
mod badge;
mod call;
#[cfg(target_os = "linux")]
mod cdp;
mod clipboard;
mod dnd;
mod downloads;
mod folders;
mod instance;
mod login;
mod mcp;
mod package;
mod ring;
mod sound;
mod spelling;
mod update;
mod voice;
mod webview;
mod window_frame;
mod window_size;

use mostik_app::store;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};
use tauri_plugin_notification::NotificationExt;

/// Shows, unminimizes and focuses the main window.
pub(crate) fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        webview::raise(&w);
    }
}

/// A click on a message notification shows the main window on that message (see
/// [`webview::raise`] for how it gets in front, or asks for attention where it cannot).
fn open_from_notification(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.notification().on_action(move |performed| {
        if performed.action_id() != "tap" {
            return;
        }
        // Of a plugin's own chat: that chat.
        let plugin = performed
            .notification()
            .and_then(|n| n.extra().get("plugin")?.as_str().map(str::to_owned));
        if let Some(plugin_id) = plugin {
            let app = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                show_main(&app);
                let _ = app.emit(
                    backend::plugins::PLUGINS_EVENT,
                    mostik_ipc::plugins::PluginEvent::OpenChat { plugin_id },
                );
            });
            return;
        }
        let Some(target) = performed.notification().and_then(|n| backend::open_target(n.extra())) else {
            return;
        };
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            show_main(&app);
            let _ = app.emit(backend::OPEN_EVENT, &target);
        });
    });
}

/// Whether the tray icon can bring the main window back: there is one, and on Linux a panel shows
/// it. There the icon is a StatusNotifier item, and without a host for it (GNOME without the
/// AppIndicator extension) it is built all the same but seen nowhere.
fn tray_shown(app: &AppHandle) -> bool {
    app.tray_by_id("main").is_some() && status_notifier_host()
}

/// Whether a panel shows StatusNotifier items: the watcher's `IsStatusNotifierHostRegistered`.
/// No watcher, or no `gdbus` to ask, counts as no.
#[cfg(target_os = "linux")]
fn status_notifier_host() -> bool {
    use std::process::{Command, Stdio};
    let mut ask = Command::new("gdbus");
    ask.args([
        "call",
        "--session",
        "--timeout",
        "2",
        "--dest",
        "org.kde.StatusNotifierWatcher",
        "--object-path",
        "/StatusNotifierWatcher",
        "--method",
        "org.freedesktop.DBus.Properties.Get",
        "org.kde.StatusNotifierWatcher",
        "IsStatusNotifierHostRegistered",
    ])
    .stdin(Stdio::null())
    .stderr(Stdio::null());
    appimage::outside(&mut ask);
    ask.output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).contains("true"))
}

#[cfg(not(target_os = "linux"))]
fn status_notifier_host() -> bool {
    true
}

/// Tray icon with "Open" and "Quit"; a left click shows the main window.
fn setup_tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(
        app,
        "open",
        backend::text(app, "Открыть Мостик", "Open Mostik"),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit", backend::text(app, "Выйти", "Quit"), true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    app.manage(backend::TrayItems {
        open: open.clone(),
        quit: quit.clone(),
    });
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip(backend::text(
            app,
            "Мостик | неофициальный клиент Телемост",
            "Mostik | unofficial Telemost client",
        ))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(icon) = badge::tray_icon(app) {
        tray = tray.icon(icon).icon_as_template(badge::TEMPLATE);
    }
    #[cfg(target_os = "linux")]
    {
        clear_tray_dirs(app);
        tray = tray.temp_dir_path(make_tray_dir(app)?);
    }
    tray.build(app)?;
    Ok(())
}

/// Where the tray icon is painted on Linux: the panel reads it from a file. Each running copy has a
/// folder of its own: in the shared `$XDG_RUNTIME_DIR/tray-icon` two copies overwrite and delete
/// each other's `tray-icon-main-N.png`, so the unread mark of one shows on the other or vanishes.
/// The folder is the user's own: `$XDG_RUNTIME_DIR`, or without it the app cache, never the shared
/// `/tmp`, where another user of the computer could make the folder first.
#[cfg(target_os = "linux")]
fn tray_dir(app: &AppHandle) -> Option<std::path::PathBuf> {
    let (parent, prefix) = tray_parent(app)?;
    Some(parent.join(format!("{prefix}{}", std::process::id())))
}

/// The folder the tray folders of running copies are in and the start of their names.
#[cfg(target_os = "linux")]
fn tray_parent(app: &AppHandle) -> Option<(std::path::PathBuf, &'static str)> {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        Some(runtime) => Some((runtime.into(), "mostik-tray-")),
        None => app.path().app_cache_dir().ok().map(|cache| (cache, "tray-")),
    }
}

/// Makes this copy's tray folder, empty and open to the user only. Without a folder of the user's
/// own the tray is left out: the tray library would fall back to `/tmp`.
#[cfg(target_os = "linux")]
fn make_tray_dir(app: &AppHandle) -> std::io::Result<std::path::PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let not_own = || std::io::Error::other("no folder of the user's own for the tray icon");
    let dir = tray_dir(app).ok_or_else(not_own)?;
    let parent = dir.parent().ok_or_else(not_own)?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
    // In a folder others can write to, they could swap this copy's folder for a link to elsewhere
    // between the checks here and the icon written into it.
    let meta = std::fs::metadata(parent)?;
    // SAFETY: `geteuid` only reads the process's credentials and cannot fail.
    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o002 != 0 {
        return Err(not_own());
    }
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Removes the tray folders of copies that are gone: one stopped by a signal leaves its folder.
#[cfg(target_os = "linux")]
fn clear_tray_dirs(app: &AppHandle) {
    let Some((parent, prefix)) = tray_parent(app) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.strip_prefix(prefix)) else {
            continue;
        };
        if pid.parse::<u32>().is_ok() && !std::path::Path::new("/proc").join(pid).exists() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The main window, as `tauri.conf.json` describes it (`"create": false` there), kept on the
/// app's own pages: links from messages open in the default browser, never in its place.
fn create_main_window(app: &AppHandle) -> tauri::Result<()> {
    let Some(config) = app.config().app.windows.iter().find(|w| w.label == "main") else {
        return Ok(());
    };
    let min = (config.min_width.unwrap_or(0.0), config.min_height.unwrap_or(0.0));
    let saved = window_size::load(app, min);
    let saved_titlebar = window_frame::load(app);
    let mut builder = WebviewWindowBuilder::from_config(app, config)?;
    #[cfg(debug_assertions)]
    if let Some(origin) = mostik_yandex::endpoints::stand_origin() {
        builder = builder.initialization_script(format!("window.__MOSTIK_STAND_ORIGIN__ = {origin:?};"));
    }
    if let Some(size) = saved {
        builder = builder.inner_size(size.width, size.height);
    }
    if saved_titlebar == mostik_ipc::cmd::Titlebar::Custom {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        {
            builder = builder.decorations(false).visible(false);
        }
        #[cfg(target_os = "macos")]
        {
            // Keep the native traffic lights over our top bar, without a separate title bar.
            builder = builder
                .title_bar_style(tauri::TitleBarStyle::Overlay)
                .hidden_title(true)
                .traffic_light_position(tauri::LogicalPosition::<f64>::new(14.0, 26.0));
        }
    }
    let window = builder
        .on_navigation(|url| {
            let own = webview::is_app_url(url);
            if !own {
                eprintln!(
                    "main window: refused to leave the app for {}",
                    url.origin().ascii_serialization()
                );
                // `cargo tauri dev` without the flag serves the UI over its own HTTP server.
                #[cfg(debug_assertions)]
                if url.host_str() == Some("127.0.0.1") {
                    eprintln!("hint: start Mostik with `cargo tauri dev --no-dev-server`");
                }
            }
            own
        })
        .on_new_window(|_, _| NewWindowResponse::Deny)
        .build()?;
    window_frame::set_applied(app, saved_titlebar);
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    if saved_titlebar == mostik_ipc::cmd::Titlebar::Custom {
        let _ = window.show();
    }
    // Maximized as it was closed, or when the saved size does not fit this screen any more.
    let too_big = || {
        let monitor = window.current_monitor().ok().flatten()?;
        let screen: tauri::LogicalSize<f64> = monitor.size().to_logical(monitor.scale_factor());
        saved.map(|s| s.width > screen.width || s.height > screen.height)
    };
    if saved.is_some_and(|s| s.maximized) || too_big().unwrap_or(false) {
        let _ = window.maximize();
    }
    webview::harden(&window);
    // Its page crashed: Mostik starts anew, the backend's connection, attachments and sign-in being
    // that page's (see `webview::watch_crash`).
    #[cfg(target_os = "linux")]
    {
        let app = window.app_handle().clone();
        webview::watch_crash(&window, move || {
            update::relaunch_after_crash(&app, || webview::restart_allowed(&app))
        });
    }
    webview::forget_site_data(&window, webview::SiteData::Cookies);
    Ok(())
}

/// A debug build holds the interface from the last `scripts/ui.sh build`: `cargo run` does not
/// build it (`cargo tauri dev --no-dev-server` does). Older than its sources, it may not fit the backend.
#[cfg(debug_assertions)]
fn warn_stale_ui() {
    use std::path::Path;
    use std::time::SystemTime;
    fn newest(path: &Path) -> Option<SystemTime> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_dir() {
            return meta.modified().ok();
        }
        std::fs::read_dir(path)
            .ok()?
            .flatten()
            .filter_map(|e| newest(&e.path()))
            .max()
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let Some(built) = newest(&root.join("app/ui/dist/mostik_ui_bg.wasm")) else {
        return;
    };
    let sources = [
        "app/ui/src",
        "app/ui/assets",
        "app/ui/index.html",
        "app/ui/Cargo.toml",
        "crates/mostik-core/src",
        "crates/mostik-ipc/src",
        "crates/mostik-plugin-api/src",
    ];
    if sources.iter().filter_map(|s| newest(&root.join(s))).any(|t| t > built) {
        eprintln!(
            "warning: app/ui/dist is older than the UI sources; run `cargo tauri dev --no-dev-server` or `scripts/ui.sh build`"
        );
    }
}

/// The app as `tauri.conf.json` and the capabilities make it, with its interface: for `main`, and for
/// the tests of what its windows may do.
fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

fn main() {
    // Started again as the voice message decoder (see `voice::decode_apart`): no app, no window.
    if let Some(code) = voice::child_main() {
        std::process::exit(code);
    }
    // Started by an AI agent as its bridge to the plugins' tools (see mcp.rs): no app either.
    if let Some(code) = mcp::child_main() {
        std::process::exit(code);
    }
    #[cfg(debug_assertions)]
    warn_stale_ui();
    // Before anything writes there: the dictionaries below are the first.
    #[cfg(unix)]
    folders::close_to_others();
    // Before Tauri starts any thread: it sets an environment variable for enchant.
    #[cfg(target_os = "linux")]
    spelling::install();
    // So does this, for the page's JavaScriptCore.
    #[cfg(target_os = "linux")]
    webview::calm_wasm_tiers();
    // And this, for its compositor.
    #[cfg(target_os = "linux")]
    webview::steady_compositor();
    // And this, for its GStreamer, in an AppImage.
    #[cfg(target_os = "linux")]
    appimage::own_media_registry();
    #[cfg(target_os = "macos")]
    webview::allow_spell_checking();
    let context = context();
    #[cfg(debug_assertions)]
    let context = {
        use tauri::utils::config::CspDirectiveSources;
        let mut context = context;
        if let Some(origin) = mostik_yandex::endpoints::stand_origin() {
            let security = &mut context.config_mut().app.security;
            let policy = security.csp.take().expect("stand requires a CSP");
            let mut directives: std::collections::HashMap<_, CspDirectiveSources> = policy.into();
            let images = directives.get_mut("img-src").expect("stand requires img-src");
            let mut sources: Vec<String> = std::mem::take(images).into();
            sources.retain(|source| {
                !matches!(
                    source.as_str(),
                    "https://avatars.mds.yandex.net" | "https://files.messenger.yandex.net"
                )
            });
            sources.push(origin.into());
            *images = CspDirectiveSources::List(sources);
            security.csp = Some(directives.into());
        }
        context
    };
    let builder = tauri::Builder::default();
    // First, as the plugin asks: a second start goes no further (see instance.rs).
    #[cfg(target_os = "windows")]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show_main(app)));
    builder
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(backend::AppState::default())
        .manage(window_frame::Applied::default())
        .manage(call::CallState::default())
        .manage(ring::RingState::default())
        .manage(update::UpdateState::default())
        .manage(window_size::WindowSize::default())
        .register_asynchronous_uri_scheme_protocol("mostikfile", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            // Attachments are the main window's: the call and sign-in windows show other sites.
            let main = ctx.webview_label() == "main";
            let path = request.uri().path().to_owned();
            let query = request.uri().query().map(str::to_owned);
            tauri::async_runtime::spawn(async move {
                let served = if main {
                    backend::serve_file(&app, &path, query.as_deref()).await
                } else {
                    Err("attachments are served to the main window only".into())
                };
                match served {
                    // Never a page: a picture keeps its type, anything else goes as bytes, the type
                    // is not guessed, and whatever opens it runs in a sandbox, without scripts.
                    Ok(file) => {
                        let response = tauri::http::Response::builder()
                            .header("Content-Type", backend::served_type(&file.kind))
                            .header("X-Content-Type-Options", "nosniff")
                            .header("Content-Security-Policy", "sandbox")
                            .header("Cache-Control", if file.local { "no-store" } else { "max-age=3600" })
                            // Tauri needs an owned Vec for a body whose bytes are shared with the cache.
                            .body(Vec::from(file.bytes));
                        if let Ok(r) = response {
                            responder.respond(r);
                        }
                    }
                    Err(e) => {
                        let response = tauri::http::Response::builder()
                            .status(if main { 404 } else { 403 })
                            .body(e.into_bytes());
                        if let Ok(r) = response {
                            responder.respond(r);
                        }
                    }
                }
            });
        })
        .on_window_event(|window, event| {
            // On macOS closing the main window (Cmd+W, the red button) hides it, as in Slack:
            // Mostik stays in the Dock and keeps notifying; a click on its Dock icon shows the
            // window again, Cmd+Q quits. Elsewhere closing it quits, unless the user chose otherwise.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && cfg!(target_os = "macos")
                && window.label() == "main"
            {
                api.prevent_close();
                // A full-screen window hidden at once would leave its Space black: it leaves full
                // screen first, and the next Cmd+W hides it.
                if window.is_fullscreen().unwrap_or(false) {
                    let _ = window.set_fullscreen(false);
                } else {
                    let _ = window.hide();
                }
                return;
            }
            // Elsewhere, with "Close to the tray" on, it hides the same way: the tray icon shows
            // it again, its "Quit" quits. Not without a tray icon in sight, which alone could
            // bring it back.
            if let tauri::WindowEvent::CloseRequested { api, .. } = event
                && window.label() == "main"
                && window
                    .app_handle()
                    .state::<backend::AppState>()
                    .prefs
                    .lock()
                    .is_ok_and(|p| p.close_to_tray)
                && tray_shown(window.app_handle())
            {
                api.prevent_close();
                let _ = window.hide();
                return;
            }
            // Closed, it quits also with the call or the sign-in window open: those alone would keep Mostik
            // running with no window to bring back.
            if let tauri::WindowEvent::Destroyed = event
                && cfg!(not(target_os = "macos"))
                && window.label() == "main"
            {
                let app = window.app_handle();
                if app.webview_windows().keys().any(|label| label != "main") {
                    app.exit(0);
                }
                return;
            }
            if let tauri::WindowEvent::Resized(_) = event
                && window.label() == "main"
            {
                window_size::resized(window);
            }
            if let tauri::WindowEvent::Focused(true) = event
                && window.label() == "main"
            {
                backend::window_focused(window.app_handle());
            }
            // Files dropped onto the chat, as in Slack, are attached to the message. The page
            // learns where the drag is, to highlight the chat and to decide where the files go.
            // The other windows (the call and sign-in windows) take no files.
            let tauri::WindowEvent::DragDrop(drag) = event else {
                return;
            };
            if window.label() != "main" {
                return;
            }
            let app = window.app_handle();
            // The page gets the point in logical pixels of the window. Tauri calls it physical,
            // but passes on what the webview reports: physical pixels only on Windows; GTK and
            // AppKit give logical ones, and scaling them again missed the pane under the cursor on
            // a scaled screen.
            let scale = if cfg!(windows) {
                window.scale_factor().unwrap_or(1.0)
            } else {
                1.0
            };
            let logical = |p: &tauri::PhysicalPosition<f64>| (p.x / scale, p.y / scale);
            match drag {
                tauri::DragDropEvent::Enter { position, .. } | tauri::DragDropEvent::Over { position } => {
                    let _ = app.emit(backend::DRAG_EVENT, Some(logical(position)));
                }
                tauri::DragDropEvent::Drop { paths, position } => {
                    let _ = app.emit(backend::DRAG_EVENT, None::<(f64, f64)>);
                    let picked = backend::allow_files(app, paths);
                    if !picked.files.is_empty() || !picked.unopened.is_empty() || picked.limited {
                        let (x, y) = logical(position);
                        let dropped = backend::Dropped { picked, x, y };
                        let _ = app.emit(backend::FILES_EVENT, &dropped);
                    }
                }
                _ => {
                    let _ = app.emit(backend::DRAG_EVENT, None::<(f64, f64)>);
                }
            }
        })
        .setup(|app| {
            // Another Mostik with the same data runs: it shows its window instead.
            if !instance::claim(app.handle()) {
                std::process::exit(0);
            }
            // The release checks stand in for the backend by emitting its events from the page
            // (debug builds only): a release page may only listen.
            #[cfg(debug_assertions)]
            app.add_capability(
                tauri::ipc::CapabilityBuilder::new("debug-emit")
                    .window("main")
                    .permission("core:event:allow-emit"),
            )?;
            create_main_window(app.handle())?;
            // Before anything can notify: clicks are reported only for notifications shown
            // after a handler exists.
            open_from_notification(app.handle());
            // The tray is optional: without an app indicator in the desktop environment we simply run without it.
            if let Err(e) = setup_tray(app.handle()) {
                eprintln!("tray icon unavailable: {e}");
            }
            call::cleanup(app.handle());
            backend::plugins::watch_throttle(app.handle());
            backend::plugins::catalog::start(app.handle());
            backend::plugins::chat::start_scheduler(app.handle());
            update::start(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            backend::connection::bootstrap,
            backend::connection::connect_now,
            backend::connection::login,
            backend::connection::logout,
            backend::messages::history,
            backend::messages::mark_read,
            backend::messages::send_message,
            backend::messages::send_sticker,
            backend::chats::sticker_packs,
            backend::chats::get_sticker_list,
            backend::chats::set_sticker_pack,
            backend::messages::edit_message,
            backend::service::custom_emoji,
            backend::service::pick_emoji_image,
            backend::service::add_custom_emoji,
            backend::service::delete_custom_emoji,
            backend::messages::delete_message,
            backend::messages::set_reaction,
            backend::messages::set_important,
            backend::messages::typing,
            backend::files::open_url,
            backend::chats::search_messages,
            backend::chats::search_directory,
            backend::chats::set_notify_level,
            backend::chats::set_starred,
            backend::chats::save_chat_folders,
            backend::messages::mark_unread,
            backend::messages::pin_message,
            backend::messages::forward_message,
            backend::scheduled::scheduling_enabled,
            backend::scheduled::schedule_message,
            backend::scheduled::scheduled_list,
            backend::scheduled::scheduled_summary,
            backend::scheduled::update_scheduled,
            backend::scheduled::delete_scheduled,
            backend::scheduled::send_attempt_now,
            backend::scheduled::send_scheduled_now,
            backend::calls::start_call,
            backend::calls::focus_call,
            backend::calls::leave_call,
            backend::calls::current_call,
            backend::calls::copy_call_link,
            ring::ring_info,
            ring::answer_ring,
            backend::chats::recommended_chats,
            backend::chats::join_chat,
            backend::files::open_yandex_id,
            backend::report::bug_report,
            backend::files::save_file,
            backend::files::show_saved_file,
            backend::files::cancel_download,
            backend::notify::test_notification,
            backend::video::video_address,
            backend::voice::play_voice,
            backend::messages::message_audience,
            backend::voice::stop_voice,
            backend::threads::followed_threads,
            backend::threads::mark_thread_read,
            backend::prefs::set_preferences,
            backend::prefs::window_frame,
            backend::prefs::set_zoom,
            backend::speller::check_spelling,
            backend::speller::spelling_suggestions,
            backend::speller::learn_spelling,
            backend::prefs::set_window_title,
            backend::prefs::set_unread_badge,
            backend::chats::user_profile,
            backend::chats::open_dm,
            backend::chats::search_people,
            backend::chats::create_channel,
            backend::chats::chat_members,
            backend::chats::change_members,
            backend::chats::update_chat,
            backend::chats::leave_chat,
            backend::chats::chat_details,
            backend::chats::chat_by_link,
            backend::chats::join_linked,
            backend::files::pick_files,
            backend::files::keep_file,
            backend::files::forget_file,
            backend::files::send_files,
            backend::files::cancel_upload,
            backend::presence::presence,
            backend::presence::set_status,
            backend::plugins::plugins,
            backend::plugins::install_plugin,
            backend::plugins::install_from_catalog,
            backend::plugins::plugin_catalog,
            backend::plugins::set_plugin_enabled,
            backend::plugins::set_plugin_setting,
            backend::plugins::set_plugin_choice,
            backend::plugins::remove_plugin,
            backend::plugins::access::grant_plugin_chats,
            backend::plugins::access::revoke_plugin_chats,
            backend::plugins::access::answer_plugin_section,
            backend::plugins::sends::set_plugin_prefix,
            backend::plugins::sends::answer_outgoing,
            backend::plugins::asks::refuse_access,
            backend::plugins::agents::answer_agent,
            backend::plugins::hints::dismiss_hint,
            backend::plugins::set_plugin_tools,
            backend::plugins::disconnect_agents,
            backend::plugins::allow_agents,
            backend::plugins::set_requests_limit,
            backend::plugins::disable_all_plugins,
            backend::plugins::accept_plugins_list,
            backend::plugins::plugin_audit,
            backend::plugins::run_plugin_command,
            backend::plugins::run_plugin_action,
            backend::plugins::plugin_look,
            backend::plugins::plugin_backdrop,
            backend::plugins::chat::plugin_chat,
            backend::plugins::chat::plugin_chat_send,
            backend::plugins::chat::plugin_chat_press,
            backend::plugins::chat::plugin_chat_read,
            backend::plugins::chat::plugin_chat_mute,
            backend::plugins::chat::plugin_chat_keep,
            backend::plugins::chat::plugin_chat_agent,
            backend::plugins::chat::conversations::plugin_chat_stop,
            backend::plugins::chat::conversations::plugin_chat_close,
            backend::plugins::chat::conversations::plugin_chat_fork,
            backend::plugins::chat::conversations::plugin_chat_model,
            backend::plugins::talk::stop_answer,
            backend::plugins::talk::forget_runner,
            update::update_status,
            update::install_update,
            update::set_auto_update,
            update::check_update,
        ])
        .build(context)
        .expect("failed to start Mostik")
        .run(|app, event| {
            // A click on the Dock icon brings back the main window hidden by Cmd+W, also while
            // another window of Mostik (sign-in) is open.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = &event
                && app
                    .get_webview_window("main")
                    .is_some_and(|w| !w.is_visible().unwrap_or(true))
            {
                show_main(app);
            }
            // The call browser and its profile with the session cookies go with the app.
            if let tauri::RunEvent::Exit = event {
                instance::release();
                backend::plugins::agents::release(app);
                window_size::write(app);
                call::shutdown(app);
                #[cfg(target_os = "linux")]
                if let Some(dir) = tray_dir(app) {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use mostik_ipc::cmd;

    /// The main window may call exactly the app's commands and listen to their events: the
    /// `app-commands` permission set lists an `allow-` permission for every command of
    /// [`cmd::ALL`] and nothing else, and the capability grants nothing more. (A debug build lets
    /// the page emit events too, for the release checks to stand in for the backend; a release
    /// page cannot forge the backend's news of plugins, files or messages.)
    #[test]
    fn the_main_window_gets_only_the_app_commands() {
        let set = include_str!("../permissions/app-commands.toml");
        let listed: std::collections::BTreeSet<String> = set
            .lines()
            .filter_map(|l| l.trim().strip_prefix("\"allow-"))
            .map(|l| l.trim_end_matches(['"', ',']).to_owned())
            .collect();
        let expected: std::collections::BTreeSet<String> = cmd::ALL.iter().map(|c| c.name.replace('_', "-")).collect();
        assert_eq!(listed, expected);
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json")).expect("capability");
        assert_eq!(capability["windows"], serde_json::json!(["main"]));
        assert_eq!(
            capability["permissions"],
            serde_json::json!([
                "core:event:allow-listen",
                "core:event:allow-unlisten",
                "core:window:allow-close",
                "core:window:allow-internal-toggle-maximize",
                "core:window:allow-is-maximized",
                "core:window:allow-minimize",
                "core:window:allow-start-dragging",
                "core:window:allow-toggle-maximize",
                "app-commands"
            ])
        );
    }

    /// What Tauri answers to a call of `cmd` from a page at `url` in `window`: whether it lets it through.
    fn lets_through(window: &tauri::WebviewWindow<tauri::test::MockRuntime>, url: &str, cmd: &str) -> bool {
        let answer = tauri::test::get_ipc_response(
            window,
            tauri::webview::InvokeRequest {
                cmd: cmd.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: url.parse().expect("page address"),
                body: serde_json::json!({ "event": "e", "eventId": 0, "handler": 0, "target": { "kind": "Any" } })
                    .into(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.into(),
            },
        );
        match answer {
            Ok(_) => true,
            Err(e) => {
                let e = e.to_string();
                assert!(e.contains("not allowed"), "{cmd} from {url} in {}: {e}", window.label());
                false
            }
        }
    }

    /// Only the page of the main window itself may call Mostik: not a page of Yandex or any other site
    /// in the sign-in window, a call or what a call opens, nor in the main window, and not a page of
    /// Mostik's own in another window. Asked of Tauri's own check, with the capabilities of the app: a
    /// command it lets through comes to the handler here.
    #[test]
    fn only_the_page_of_the_main_window_calls_mostik() {
        let app = tauri::test::mock_builder()
            .invoke_handler(|invoke| {
                invoke.resolver.resolve(());
                true
            })
            .build(super::context())
            .expect("the app without its windows");
        let window = |label: &str| {
            tauri::WebviewWindowBuilder::new(&app, label, Default::default())
                .build()
                .expect("window")
        };
        let own = if cfg!(windows) {
            "http://tauri.localhost/"
        } else {
            "tauri://localhost/"
        };
        let events = ["listen", "unlisten", "emit", "emit_to"].map(|c| format!("plugin:event|{c}"));
        let commands: Vec<&str> = cmd::ALL
            .iter()
            .map(|c| c.name)
            .chain(events.iter().map(String::as_str))
            .collect();

        let main = window("main");
        for cmd in &commands {
            // A release page only listens (a debug build adds to that as it starts, see `main`).
            let expected = !cmd.starts_with("plugin:event|emit");
            assert_eq!(lets_through(&main, own, cmd), expected, "{cmd} from the main window");
        }

        let remote = [
            "https://passport.yandex.ru/auth",
            "https://telemost.360.yandex.ru/j/1",
            "https://tauri.localhost.example.org/",
            "about:blank",
        ];
        let others = ["login-1", "call-1", &crate::call::popup_label(1, 0)].map(window);
        for cmd in &commands {
            for url in remote {
                for window in others.iter().chain([&main]) {
                    assert!(
                        !lets_through(window, url, cmd),
                        "{cmd} from {url} in {}",
                        window.label()
                    );
                }
            }
            for window in &others {
                assert!(
                    !lets_through(window, own, cmd),
                    "{cmd} from {own} in {}",
                    window.label()
                );
            }
        }
    }

    /// Tauri knows a command by the name of its function, which the compiler cannot match with
    /// the `Command` types the UI calls: the handler must register exactly [`cmd::ALL`].
    #[test]
    fn registered_commands_are_the_shared_ones() {
        let src = include_str!("main.rs");
        let start = src.find("generate_handler![").expect("handler list") + "generate_handler![".len();
        let end = start + src[start..].find(']').expect("end of the handler list");
        // A commented-out line is not registered.
        let list: String = src[start..end]
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut registered: Vec<&str> = list
            .split(',')
            .filter_map(|path| path.trim().rsplit("::").next())
            .filter(|name| !name.is_empty())
            .collect();
        registered.sort_unstable();
        let mut shared: Vec<&str> = cmd::ALL.iter().map(|c| c.name).collect();
        shared.sort_unstable();
        assert_eq!(registered, shared);
    }

    /// The parameters a command may take: the app, its state, the raw request (`keep_file`) and
    /// its arguments as one struct, [`cmd::ARGS`]. Anything else would be a top-level JSON key
    /// the UI does not send.
    const PARAMS: [&str; 4] = ["app", "state", "request", cmd::ARGS];

    fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("source folder") {
            let path = entry.expect("source entry").path();
            if path.is_dir() {
                rust_files(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// The page may not style itself from its markup: a tag that got into it could then cover or
    /// restyle the window. WebAssembly is all it is allowed over its own files.
    #[test]
    fn the_page_policy_allows_no_inline_code_or_styles() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).expect("config");
        let policy = config["app"]["security"]["csp"].as_str().expect("policy");
        let sources = |name: &str| -> Vec<&str> {
            policy
                .split(';')
                .map(|directive| directive.split_whitespace())
                .find_map(|mut words| (words.next() == Some(name)).then(|| words.collect()))
                .unwrap_or_default()
        };
        assert_eq!(sources("style-src"), ["'self'"]);
        assert_eq!(sources("script-src"), ["'self'", "'wasm-unsafe-eval'"]);
        assert!(!policy.contains("'unsafe-inline'"), "{policy}");
        // These would go over `style-src` and `script-src`.
        for name in ["style-src-attr", "style-src-elem", "script-src-attr", "script-src-elem"] {
            assert!(!policy.contains(name), "{policy}");
        }
    }

    /// Where `src` sets a style through the attribute, which the policy of the page blocks without an
    /// error: `style="…"`, `style=format!(…)`, `.style("…")`. `style:width=…`, `style=("--x", …)` and
    /// `.style(("--x", …))` set a property.
    fn style_attributes(src: &str) -> Vec<&str> {
        // `("name", …`: a property with its value, not a style in brackets.
        let named = |value: &str| {
            value
                .trim_start()
                .strip_prefix("(\"")
                .and_then(|name| name.split_once('"'))
                .is_some_and(|(_, after)| after.trim_start().starts_with(','))
        };
        let markup = src.match_indices("style").filter(|&(at, name)| {
            let (before, after) = (&src[..at], src[at + name.len()..].trim_start());
            let whole = !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
            let variable = before.trim_end().ends_with("let") || before.trim_end().ends_with("mut");
            let property = after.strip_prefix('=').is_some_and(named);
            let assigned = after.starts_with('=') && !after.starts_with("==") && !after.starts_with("=>");
            whole && ((assigned && !variable && !property) || before.ends_with('<'))
        });
        let calls = ["set_attribute(", "attr("].into_iter().flat_map(|call| {
            src.match_indices(call)
                .filter(|(at, call)| src[at + call.len()..].trim_start().starts_with("\"style\""))
        });
        // `el.style()` reads the styles of an element, to set properties of them.
        let builders = src.match_indices(".style(").filter(|(at, call)| {
            let value = &src[at + call.len()..];
            !value.trim_start().starts_with(')') && !named(value)
        });
        markup
            .chain(calls)
            .chain(builders)
            .map(|(at, _)| src[at..].lines().next().unwrap_or_default())
            .collect()
    }

    #[test]
    fn the_views_set_styles_by_property() {
        for blocked in [
            "<p style=\"top:0\">",
            "<p style=format!(\"top:{y}px\")>",
            "<p attr:style=x>",
            "<p\n    style = x>",
            "<p style=(name, value)>",
            "<p style=(\"top: 0\")>",
            "p().style(\"top: 0\")",
            "p().style(format!(\"top: {y}px\"))",
            "p().style((\"top: 0\"))",
            "<style>",
            "root.set_attribute(\"style\", x)",
            "root.set_attribute(\n    \"style\",\n    x)",
        ] {
            assert_eq!(style_attributes(blocked).len(), 1, "{blocked}");
        }
        for allowed in [
            "<p style:top=x>",
            "<p style=(\"--at\", x)>",
            "p().style((\"--at\", x))",
            "let style = el.style();",
            "font-style=x",
        ] {
            assert!(style_attributes(allowed).is_empty(), "{allowed}");
        }
        let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui");
        let mut files = vec![ui.join("index.html")];
        rust_files(&ui.join("src"), &mut files);
        assert!(files.len() > 50, "the sources of the UI");
        for file in files {
            // The checkout may have CRLF line ends (`core.autocrlf`).
            let src = std::fs::read_to_string(&file)
                .expect("source file")
                .replace("\r\n", "\n");
            // The tests of a file come last and are not in the page.
            let views = src.split("#[cfg(test)]\nmod tests {").next().unwrap_or_default();
            let found = style_attributes(views);
            assert!(found.is_empty(), "{}: {found:?}", file.display());
        }
    }

    /// Splits `params` at the commas outside `<…>` and `(…)`.
    fn split_params(params: &str) -> Vec<&str> {
        let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
        for (i, c) in params.char_indices() {
            match c {
                '<' | '(' => depth += 1,
                '>' | ')' => depth -= 1,
                ',' if depth == 0 => {
                    out.push(params[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        out.push(params[start..].trim());
        out.into_iter().filter(|p| !p.is_empty()).collect()
    }

    /// The compiler ties a command function to its `Command` type through `Args<cmd::X>` and
    /// `Out<cmd::X>`; what it cannot check is checked here: the function is named as the type's
    /// `NAME`, takes `Args` and returns `Out` of that same type (not another command's), takes
    /// `args` exactly when the command has JSON arguments, and has no other parameters than
    /// [`PARAMS`].
    #[test]
    fn commands_take_their_shared_args() {
        // Built from parts, so this test's own text is not taken for a command.
        let marker = concat!("#[tauri", "::command]");
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let mut seen = Vec::new();
        for file in files {
            let src = std::fs::read_to_string(&file).expect("source file");
            for (at, _) in src.match_indices(marker) {
                // Only the attribute on a line of its own, not a mention in a comment.
                let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
                if !src[line_start..at].trim().is_empty() {
                    continue;
                }
                let sig = &src[at + marker.len()..];
                let sig = &sig[..sig.find('{').expect("function body")];
                let name_at = sig.find("fn ").expect("fn") + 3;
                let open = name_at + sig[name_at..].find('(').expect("parameters");
                let name = sig[name_at..open].trim();
                let mut depth = 0;
                let close = open
                    + sig[open..]
                        .char_indices()
                        .find(|&(_, c)| {
                            depth += match c {
                                '(' => 1,
                                ')' => -1,
                                _ => 0,
                            };
                            depth == 0
                        })
                        .expect("end of the parameters")
                        .0;
                let (mut args, mut request) = (None, false);
                for param in split_params(&sig[open + 1..close]) {
                    let (param, ty) = param.split_once(':').expect("typed parameter");
                    let param = param.trim().trim_start_matches("mut ");
                    assert!(PARAMS.contains(&param), "{name}: parameter `{param}`");
                    if param == cmd::ARGS {
                        args = Some(ty.trim().to_owned());
                    }
                    request |= param == "request";
                }
                let info = cmd::ALL
                    .iter()
                    .find(|c| c.name == name)
                    .unwrap_or_else(|| panic!("{name}: not in cmd::ALL"));
                let bare = |t: &str| t.chars().filter(|c| !c.is_whitespace()).collect::<String>();
                let ty = info.ty;
                // `()` takes nothing; `RawBody` (`keep_file`) reads the raw request instead.
                let expected_args = (!matches!(info.args, "()" | "RawBody")).then(|| format!("Args<cmd::{ty}>"));
                assert_eq!(args.map(|a| bare(&a)), expected_args, "{name}: arguments");
                // The raw request is for a command whose body is not JSON, and such a command needs it.
                assert_eq!(request, info.args == "RawBody", "{name}: `request` parameter");
                let ret = bare(sig[close + 1..].trim().strip_prefix("->").unwrap_or(""));
                assert!(
                    ret == format!("Result<Out<cmd::{ty}>,String>") || ret == format!("Out<cmd::{ty}>"),
                    "{name}: returns `{ret}`, not `Out<cmd::{ty}>`"
                );
                seen.push(name.to_owned());
            }
        }
        seen.sort_unstable();
        let mut all: Vec<String> = cmd::ALL.iter().map(|c| c.name.to_owned()).collect();
        all.sort_unstable();
        assert_eq!(seen, all);
    }
}
