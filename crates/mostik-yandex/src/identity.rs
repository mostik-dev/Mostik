//! How Mostik introduces itself to Yandex servers.
//!
//! The client does not hide itself: its name and version are always appended to the browser
//! `User-Agent` it sends, the way desktop clients like Slack do.

pub const CLIENT_NAME: &str = "Mostik";
pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The browser `User-Agent` of every request, the same on all platforms (that of WebKitGTK on
/// Linux), which [`user_agent`] extends with the unofficial client label.
pub const BROWSER_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/60.5 Safari/605.1.15";

/// Suffix by which Yandex can tell Mostik traffic apart: `Mostik/<version>`.
pub fn ua_suffix() -> String {
    format!("{CLIENT_NAME}/{CLIENT_VERSION}")
}

/// `User-Agent` for requests: the browser UA plus the Mostik suffix.
pub fn user_agent(webview_ua: &str) -> String {
    let base = webview_ua.trim();
    if base.is_empty() {
        ua_suffix()
    } else {
        format!("{base} {}", ua_suffix())
    }
}

/// The name of Telemost's web client in the `UserAgent` of its requests.
const WEB_CLIENT: &str = "telemost-web/3.12.6";

/// `UserAgent` in the body of a heartbeat: [`user_agent`] with the name of the web client before it. Telemost
/// takes heartbeats from anyone, but counts as online only those with that name and a version, any one
/// (checked on 2026-12-29, #174). The answer is the same for both. Mostik is still named.
pub fn heartbeat_user_agent(user_agent: &str) -> String {
    format!("{WEB_CLIENT} {user_agent}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_heartbeat_names_both_the_web_client_and_mostik() {
        assert_eq!(
            heartbeat_user_agent(&user_agent("Mozilla/5.0 (X11; Linux x86_64)")),
            format!("telemost-web/3.12.6 Mozilla/5.0 (X11; Linux x86_64) Mostik/{CLIENT_VERSION}")
        );
    }

    #[test]
    fn always_names_mostik() {
        let ua = user_agent("Mozilla/5.0 (X11; Linux x86_64)");
        assert_eq!(ua, format!("Mozilla/5.0 (X11; Linux x86_64) Mostik/{CLIENT_VERSION}"));
        assert_eq!(user_agent("  "), format!("Mostik/{CLIENT_VERSION}"));
    }
}
