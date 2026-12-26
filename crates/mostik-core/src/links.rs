//! Telemost links to chats and messages: the ones Mostik copies, and reading the ones the web
//! clients write, so that a click on one opens it in Mostik.
//!
//! The web client (3.12.4, December 2026) routes `/chats/<chat>[/<time>]`, `/join/<hash>[/<time>
//! [/<reply>]]` and `/c/<alias>[/<time>]`, in the path or after `#`. Its "Copy link" of a chat
//! and "Copy message link" name the chat by its alias or invite hash (`/join#<hash>/<time>`,
//! the time of a reply after that of its thread's parent); the address bar names it by its ID.

use url::Url;

use crate::{ChatId, Timestamp};

/// Where the links Mostik copies lead: the web client of Telemost for organizations.
pub const LINK_BASE: &str = "https://telemost.360.yandex.ru";

/// The sites of Telemost chats: the Messenger before it moved to Telemost, Telemost for
/// organizations and for everyone.
const SITES: [&str; 3] = [
    "messenger.360.yandex.ru",
    "telemost.360.yandex.ru",
    "telemost.yandex.ru",
];

/// What the time of a reply comes after in a link to it.
const REPLY: &str = "reply=";

/// The link to message `ts` of chat `chat`, a reply in the thread of `parent`: the web client
/// route `/chats/<chat>/<time>`, and for a reply its thread's parent with the reply's time
/// besides, for Mostik: the route has no place for it.
pub fn message_link(chat: &ChatId, ts: Timestamp, parent: Option<Timestamp>) -> String {
    let chat = encode(&chat.0);
    match parent {
        Some(parent) => format!("{LINK_BASE}/chats/{chat}/{parent}?{REPLY}{ts}"),
        None => format!("{LINK_BASE}/chats/{chat}/{ts}"),
    }
}

/// The link to chat `chat` by its ID, the address the web client shows for it: it opens the chat
/// for its members, and gives no one else a way in, as an invite link would.
pub fn chat_link(chat: &ChatId) -> String {
    format!("{LINK_BASE}/chats/{}", encode(&chat.0))
}

/// What a Telemost link names: a chat, and in it a message, or a reply in a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub to: LinkTo,
    /// A message of the chat; with [`Link::reply`], the parent of the thread.
    pub ts: Option<Timestamp>,
    /// A reply in the thread of message `ts`; `ts` itself for the thread at its start.
    pub reply: Option<Timestamp>,
}

/// How a [`Link`] names its chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTo {
    /// By its ID.
    Chat(ChatId),
    /// By its invite hash.
    Invite(String),
    /// A public chat by its alias.
    Alias(String),
}

/// The largest time the interface holds exactly (JavaScript's `Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Reads a link to a Telemost chat or message. The route is in the path, or after `#` when the
/// path has none (behind an optional `chat` segment) or is `/join`; an anchor after a route in the
/// path is not part of it, nor is a query. A chat ID may come encoded or with its slashes as
/// they are. A thread chat in a link is its thread: its parent message, and the message the link
/// names in it (or the parent) as the reply.
pub fn parse_link(url: &str) -> Option<Link> {
    let url = Url::parse(url).ok()?;
    // The site exactly, on its own port, without a user: anything else is another site.
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || !url.host_str().is_some_and(|host| SITES.contains(&host))
    {
        return None;
    }
    let mut parts: Vec<&str> = url.path().split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && parts[0] == "chat" {
        parts.remove(0);
    }
    let (fragment, query_after_route) = url
        .fragment()
        .map(|f| f.split_once('?').unwrap_or((f, "")))
        .unwrap_or_default();
    // A query after `#` belongs to a route there; after an anchor it is the anchor's.
    let mut fragment_query = "";
    if parts.is_empty() || parts == ["chat"] {
        parts = fragment.split('/').filter(|p| !p.is_empty()).collect();
        fragment_query = query_after_route;
    } else if parts == ["join"] {
        parts.extend(fragment.split('/').filter(|p| !p.is_empty()));
        fragment_query = query_after_route;
    }
    let time = |part: Option<&&str>| -> Option<Option<Timestamp>> {
        let Some(part) = part else { return Some(None) };
        let ts = part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())??;
        (ts <= MAX_SAFE_INTEGER).then_some(Some(ts))
    };
    let (to, ts, reply) = match parts.as_slice() {
        ["chats", rest @ ..] => {
            // `0/0/<uuid>`, `1/0/<uuid>`, `100/0/<uuid>_<time>` with their slashes as they are;
            // encoded, or a personal chat, in one part.
            let len = if rest.len() >= 3 && rest[0].bytes().all(|b| b.is_ascii_digit()) {
                3
            } else {
                1
            };
            if rest.len() < len || rest.len() > len + 1 {
                return None;
            }
            let id = rest[..len]
                .iter()
                .map(|p| decode(p))
                .collect::<Option<Vec<_>>>()?
                .join("/");
            (!id.is_empty()).then_some(())?;
            (LinkTo::Chat(ChatId(id)), time(rest.get(len))?, None)
        }
        ["join", hash, rest @ ..] if rest.len() <= 2 => {
            (LinkTo::Invite(decode(hash)?), time(rest.first())?, time(rest.get(1))?)
        }
        ["c", alias, rest @ ..] if rest.len() <= 1 => (LinkTo::Alias(decode(alias)?), time(rest.first())?, None),
        _ => return None,
    };
    let reply = reply.or_else(|| ts.and(reply_in(url.query().unwrap_or("")).or(reply_in(fragment_query))));
    if let LinkTo::Chat(chat) = &to
        && let Some((chat, parent)) = chat.thread_of().filter(|(_, parent)| *parent <= MAX_SAFE_INTEGER)
    {
        return Some(Link {
            to: LinkTo::Chat(chat),
            ts: Some(parent),
            reply: Some(ts.unwrap_or(parent)),
        });
    }
    Some(Link { to, ts, reply })
}

/// The time of the reply query `query` names ([`message_link`]).
fn reply_in(query: &str) -> Option<Timestamp> {
    query
        .split('&')
        .find_map(|part| part.strip_prefix(REPLY)?.parse().ok())
        .filter(|&ts| ts <= MAX_SAFE_INTEGER)
}

/// `part` as JavaScript's `encodeURIComponent` writes it, as the web client does.
pub fn encode(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for b in part.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The text of an encoded part of a link; `None` for a broken escape or for no UTF-8.
fn decode(part: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(part.len());
    let mut rest = part.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%' {
            let hex = tail.get(..2).filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(b);
            rest = tail;
        }
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(id: &str, ts: Option<Timestamp>, reply: Option<Timestamp>) -> Option<Link> {
        Some(Link {
            to: LinkTo::Chat(ChatId(id.into())),
            ts,
            reply,
        })
    }

    /// Mostik's own links read back as what they were made of.
    #[test]
    fn own_links_read_back() {
        let id = ChatId("0/0/abc-1".into());
        assert_eq!(
            message_link(&id, 9, Some(7)),
            "https://telemost.360.yandex.ru/chats/0%2F0%2Fabc-1/7?reply=9"
        );
        assert_eq!(
            parse_link(&message_link(&id, 9, Some(7))),
            chat("0/0/abc-1", Some(7), Some(9))
        );
        assert_eq!(
            parse_link(&message_link(&id, 7, None)),
            chat("0/0/abc-1", Some(7), None)
        );
        let other = "https://messenger.360.yandex.ru/chats/a_b/7?x=1&reply=no";
        assert_eq!(parse_link(other), chat("a_b", Some(7), None));
        // An anchor after the route is not part of it.
        let anchored = "https://messenger.360.yandex.ru/chats/a_b/7?reply=9&src=x#top";
        assert_eq!(parse_link(anchored), chat("a_b", Some(7), Some(9)));
        // Nor is a reply in the anchor's query; after a route in `#` it is the route's.
        let in_anchor = "https://messenger.360.yandex.ru/chats/a_b/7#top?reply=9";
        assert_eq!(parse_link(in_anchor), chat("a_b", Some(7), None));
        let in_route = "https://messenger.360.yandex.ru/#/chats/a_b/7?reply=9";
        assert_eq!(parse_link(in_route), chat("a_b", Some(7), Some(9)));

        assert_eq!(chat_link(&id), "https://telemost.360.yandex.ru/chats/0%2F0%2Fabc-1");
        assert_eq!(parse_link(&chat_link(&id)), chat("0/0/abc-1", None, None));
    }

    /// The forms the web clients write, before and after the move of the Messenger to Telemost.
    #[test]
    fn reads_web_client_links() {
        for url in [
            "https://telemost.360.yandex.ru/chat/#/chats/a_b/7/",
            "https://messenger.360.yandex.ru/#/chats/a_b/7",
            "https://telemost.360.yandex.ru/chats/a_b/7?utm_source=x",
            "https://telemost.yandex.ru/chats/a_b/7",
            "https://Telemost.360.Yandex.RU:443/chats/a_b/7",
        ] {
            assert_eq!(parse_link(url), chat("a_b", Some(7), None), "{url}");
        }
        // A chat ID encoded in either case, or with its slashes as they are.
        for url in [
            "https://messenger.360.yandex.ru/chats/0%2F0%2Fabc/123",
            "https://messenger.360.yandex.ru/chats/0%2f0%2fabc/123",
            "https://telemost.360.yandex.ru/chats/0/0/abc/123",
            "https://telemost.360.yandex.ru/#/chats/0/0/abc/123",
        ] {
            assert_eq!(parse_link(url), chat("0/0/abc", Some(123), None), "{url}");
        }
        assert_eq!(
            parse_link("https://telemost.360.yandex.ru/chats/1/0/abc"),
            chat("1/0/abc", None, None)
        );
        for url in [
            "https://telemost.360.yandex.ru/chats/a_b",
            "https://telemost.360.yandex.ru/#/chats/a_b/",
        ] {
            assert_eq!(parse_link(url), chat("a_b", None, None), "{url}");
        }
        // A thread chat: its parent, at the reply named, or the thread itself.
        for url in [
            "https://telemost.360.yandex.ru/chats/100%2F0%2Fabc_5/9",
            "https://telemost.360.yandex.ru/chats/100/0/abc_5/9",
        ] {
            assert_eq!(parse_link(url), chat("0/0/abc", Some(5), Some(9)), "{url}");
        }
        let thread = "https://telemost.360.yandex.ru/chats/110%2F0%2Fa_b_5";
        assert_eq!(parse_link(thread), chat("a_b", Some(5), Some(5)));

        let invite = |ts, reply| {
            Some(Link {
                to: LinkTo::Invite("h-1".into()),
                ts,
                reply,
            })
        };
        assert_eq!(
            parse_link("https://telemost.360.yandex.ru/join#h-1/7"),
            invite(Some(7), None)
        );
        assert_eq!(
            parse_link("https://telemost.360.yandex.ru/join#h-1/7/9"),
            invite(Some(7), Some(9))
        );
        assert_eq!(
            parse_link("https://telemost.360.yandex.ru/#/join/h-1"),
            invite(None, None)
        );
        assert_eq!(
            parse_link("https://messenger.360.yandex.ru/join/h-1/7/9"),
            invite(Some(7), Some(9))
        );
        let alias = parse_link("https://telemost.360.yandex.ru/c/dev/7");
        assert_eq!(
            alias,
            Some(Link {
                to: LinkTo::Alias("dev".into()),
                ts: Some(7),
                reply: None
            })
        );
    }

    #[test]
    fn other_links_are_not_telemost_links() {
        let too_late = format!("https://telemost.360.yandex.ru/chats/a_b/{}", MAX_SAFE_INTEGER + 1);
        for other in [
            "https://messenger.360.yandex.ru/chats/x/notanumber",
            "https://messenger.360.yandex.ru/chats/x/+7",
            "https://messenger.360.yandex.ru/chats/x/7/8",
            "https://telemost.360.yandex.ru/chats/0/0/abc/1/2",
            "https://messenger.360.yandex.ru/chats/x%2/7",
            "https://messenger.360.yandex.ru/chats/x%+5/7",
            "https://telemost.360.yandex.ru/join#h-1/7/9/10",
            "https://telemost.360.yandex.ru/chats",
            "https://telemost.360.yandex.ru/",
            "https://telemost.360.yandex.ru/j/123",
            "https://telemost.360.yandex.ru:8443/chats/x/1",
            "http://telemost.360.yandex.ru/chats/x/1",
            "https://telemost.360.yandex.ru@evil.example/chats/x/1",
            "https://user@telemost.360.yandex.ru/chats/x/1",
            "https://telemost.yandex.ru.example.com/chats/x/1",
            "https://example.com/chats/x/1",
            &too_late,
        ] {
            assert_eq!(parse_link(other), None, "{other}");
        }
        let reply = format!(
            "https://telemost.360.yandex.ru/chats/a_b/7?reply={}",
            MAX_SAFE_INTEGER + 1
        );
        assert_eq!(parse_link(&reply), chat("a_b", Some(7), None));
    }

    #[test]
    fn encodes_as_the_web_client() {
        assert_eq!(encode("0/0/a_b-c.d~e"), "0%2F0%2Fa_b-c.d~e");
        assert_eq!(encode("ä #"), "%C3%A4%20%23");
        assert_eq!(decode("%C3%A4%20%23").as_deref(), Some("ä #"));
        assert_eq!(decode("%zz"), None);
        assert_eq!(decode("%+5"), None);
        assert_eq!(decode("%C3"), None);
    }
}
