//! Message text as views: paragraphs and code blocks, inline markup, links, mentions and custom
//! emoji.

use leptos::prelude::*;
use mostik_core::markup::{
    Inline, MENTION_ALL, Me, MentionNames, Mentionable, is_meeting_url, mismatched_link_destination, parse_inline,
    parse_nested_mentions,
};
use mostik_core::*;

use crate::i18n::tr;
use crate::ops;

use super::state::ctx;

/// Message text: paragraphs with inline markup and code blocks. The "edited" mark, if `edited`,
/// ends the last line, in a code block too, rather than taking a line of its own below the block.
pub(super) fn render_text(text: &str, who: &Mentionable, me: Me, edited: bool) -> AnyView {
    render_blocks(text, who, me, edited, true)
}

/// [`render_text`] by the names a feed has. Followed only by a text with an `@`: the others stay as they are when a
/// name comes or changes, and there are many of them.
pub(super) fn render_by_names(text: &str, names: Memo<MentionNames>, me: Me, edited: bool) -> AnyView {
    if text.contains('@') {
        names.with(|names| names.with(|who| render_text(text, who, me, edited)))
    } else {
        render_text(text, &Mentionable::default(), me, edited)
    }
}

/// An AI agent's answer in a plugin's chat: the markup of a message, but its links and mentions as text. What
/// it says may be what a chat it read told it to say: a caption that hides its address, a link that opens a
/// call or a site at once, is not for it.
pub(super) fn render_answer(text: &str) -> AnyView {
    render_blocks(text, &Mentionable::default(), Me { id: "", name: "" }, false, false)
}

fn render_blocks(text: &str, who: &Mentionable, me: Me, edited: bool, links: bool) -> AnyView {
    let blocks = mostik_core::markup::parse_blocks(text);
    let last = blocks.len().saturating_sub(1);
    let mark = move |i: usize| (edited && i == last).then(|| view! { <span class="edited">{tr().edited}</span> });
    if blocks.is_empty() {
        return mark(0).into_any();
    }
    blocks
        .into_iter()
        .enumerate()
        .map(|(i, b)| match b {
            mostik_core::markup::Block::Code(code) => {
                view! { <pre class="code-block">{code}{mark(i)}</pre> }.into_any()
            }
            mostik_core::markup::Block::Text(t) => view! { {render_inline(&t, who, me, links)}{mark(i)} }.into_any(),
        })
        .collect_view()
        .into_any()
}

fn render_inline(text: &str, who: &Mentionable, me: Me, links: bool) -> AnyView {
    parse_inline(text, who)
        .into_iter()
        .map(|p| render_span(p, who, me, links, false))
        .collect_view()
        .into_any()
}

fn render_mentions(text: &str, who: &Mentionable, me: Me, in_caption: bool) -> AnyView {
    parse_nested_mentions(text, who)
        .into_iter()
        .map(|p| match p {
            Inline::Text(t) => t.into_any(),
            p => render_span(p, who, me, true, in_caption),
        })
        .collect_view()
        .into_any()
}

fn render_span(p: Inline, who: &Mentionable, me: Me, links: bool, in_caption: bool) -> AnyView {
    let formatted = |t: String| {
        if links {
            render_mentions(&t, who, me, in_caption)
        } else {
            t.into_any()
        }
    };
    match p {
        // The address as written, after a caption that differs from it.
        Inline::Link { text, url } if !links => {
            let shown = if text == url { url } else { format!("{text} ({url})") };
            view! { <span class="msg-link-text">{shown}</span> }.into_any()
        }
        // Plain text: a chip that looks like a mention would point and underline as if it opened someone.
        Inline::UserMention { name, .. } if !links => {
            let name = name.unwrap_or_else(|| tr().unknown_user.to_owned());
            view! { <span class="mention-text">"@"{name}</span> }.into_any()
        }
        Inline::Mention(n) | Inline::ChannelMention(n) if !links => {
            view! { <span class="mention-text">"@"{n}</span> }.into_any()
        }
        Inline::MentionAll if !links => view! { <span class="mention-text">"@"{MENTION_ALL}</span> }.into_any(),
        Inline::Text(t) => custom_text(t),
        Inline::Bold(t) => view! { <b>{formatted(t)}</b> }.into_any(),
        Inline::Italic(t) => view! { <i>{formatted(t)}</i> }.into_any(),
        Inline::Strike(t) => view! { <s>{formatted(t)}</s> }.into_any(),
        Inline::Underline(t) => view! { <u>{formatted(t)}</u> }.into_any(),
        Inline::Code(t) => view! { <code>{t}</code> }.into_any(),
        Inline::Link { text, url } => render_link(text, url, who, me),
        Inline::Mention(n) => {
            let cls = if n == me.name { "mention me" } else { "mention" };
            view! { <span class=cls>"@"{n}</span> }.into_any()
        }
        Inline::UserMention { id, name } => {
            let cls = match (id == me.id, in_caption) {
                (true, true) => "mention me",
                (false, true) => "mention",
                (true, false) => "mention me person",
                (false, false) => "mention person",
            };
            let name = name.unwrap_or_else(|| tr().unknown_user.to_owned());
            if in_caption {
                return view! { <span class=cls>"@"{name}</span> }.into_any();
            }
            let profile = UserId(id);
            view! {
                <span class=cls on:click=move |e| {
                    e.stop_propagation();
                    ops::open_profile(ctx(), profile.clone());
                }>"@"{name}</span>
            }
            .into_any()
        }
        // Yellow is what mentions the user, as in Slack: a chat only named is not that.
        Inline::ChannelMention(n) => view! { <span class="mention group">"@"{n}</span> }.into_any(),
        Inline::MentionAll => view! { <span class="mention me group">"@"{MENTION_ALL}</span> }.into_any(),
    }
}

fn confirm_meeting_link(caption: &str, url: &str) -> bool {
    caption != url && url.strip_prefix("https://") != Some(caption) && is_meeting_url(url)
}

#[component]
pub(super) fn ConfirmMeetingDialog(url: String) -> impl IntoView {
    let c = ctx();
    let close = move || c.confirm_meeting.set(None);
    view! {
        <crate::modal::Modal alert=tr().call_join_confirm on_close=Callback::new(move |_| close())>
            <header><h2>{tr().call_join_confirm}</h2></header>
            <p class="msg-text meeting-address"><bdi dir="ltr">{url.clone()}</bdi></p>
            <div class="modal-actions">
                <button class="btn" on:click=move |_| close()>{tr().cancel}</button>
                <button class="btn primary" on:click=move |_| {
                    close();
                    ops::open_url(c, url.clone());
                }>{tr().call_join}</button>
            </div>
        </crate::modal::Modal>
    }
}

fn render_link(text: String, url: String, who: &Mentionable, me: Me) -> AnyView {
    let confirm = confirm_meeting_link(&text, &url);
    let destination = mismatched_link_destination(&text, &url);
    let caption = if text == url {
        view! { <bdi dir="ltr">{text}</bdi> }.into_any()
    } else {
        render_mentions(&text, who, me, true)
    };
    let label = if let Some(destination) = destination {
        view! { <bdi>{caption}</bdi>" "<bdi dir="ltr">"("{destination}")"</bdi> }.into_any()
    } else {
        caption
    };
    let target = url.clone();
    let open = move || {
        let c = ctx();
        if confirm {
            c.confirm_meeting.set(Some(target.clone()));
        } else {
            ops::open_url(c, target.clone());
        }
    };
    let open_middle = open.clone();
    // A middle click is no `click`: left to the webview, WebKitGTK opens the link
    // right in the app window. Its release can also paste the X11 selection into the field.
    view! {
        <a class="msg-link" href=url.clone() title=url on:click=move |e| {
            e.prevent_default();
            open();
        } on:auxclick=move |e| {
            e.prevent_default();
            if e.button() == 1 {
                open_middle();
            }
        } on:mouseup=|e| {
            if e.button() == 1 {
                e.prevent_default();
            }
        }>{label}</a>
    }
    .into_any()
}

/// Plain text with the custom emoji of its `:name:` codes as images.
fn custom_text(t: String) -> AnyView {
    let set = t.contains(':').then(|| crate::custom::current(ctx())).flatten();
    let Some(set) = set.filter(|s| !s.emoji.is_empty()) else {
        return view! { <span>{t}</span> }.into_any();
    };
    mostik_core::custom_emoji::split(&t, |n| set.by_name(n).is_some())
        .into_iter()
        .map(|p| match p {
            mostik_core::custom_emoji::Piece::Text(x) => view! { <span>{x.to_owned()}</span> }.into_any(),
            mostik_core::custom_emoji::Piece::Emoji(n) => set
                .by_name(n)
                .map(|e| crate::custom::image(e, "custom-emoji").into_any())
                .unwrap_or_else(|| view! { <span>{format!(":{n}:")}</span> }.into_any()),
        })
        .collect_view()
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captioned_meeting_links_require_confirmation() {
        for url in [
            "https://telemost.yandex.ru/j/123",
            "HTTPS://telemost.360.yandex.ru/private-join/123?theme=dark",
            "https://TELEMOST.YANDEX.RU/room/../j/123",
        ] {
            assert!(confirm_meeting_link("report.pdf", url));
            assert!(confirm_meeting_link("https://telemost.yandex.ru/j/456", url));
            assert!(!confirm_meeting_link(url, url));
        }
        let url = "https://telemost.yandex.ru/j/123";
        assert!(!confirm_meeting_link("telemost.yandex.ru/j/123", url));
        assert!(confirm_meeting_link("telemost.yandex.ru/j/123 ", url));
        assert!(confirm_meeting_link("http://telemost.yandex.ru/j/123", url));
        assert!(!confirm_meeting_link("Meeting", "https://telemost.yandex.ru/"));
        assert!(!confirm_meeting_link("Meeting", "https://example.org/j/123"));
    }

    /// What "Invite" in the call window sends shows the meeting as its bare link, which opens the
    /// call without asking first.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_invitation_to_a_call_shows_its_link() {
        let who = Mentionable::default();
        let me = Me { id: "", name: "" };
        let url = "https://telemost.360.yandex.ru/j/12345678901234";
        // Plain text looks for the custom emoji of the page.
        provide_context(crate::ops::test_ctx());
        for t in [&crate::i18n::RU, &crate::i18n::EN] {
            let text = t.call_invite_text(url);
            let links: Vec<(String, String)> = parse_inline(&text, &who)
                .into_iter()
                .filter_map(|i| match i {
                    Inline::Link { text, url } => Some((text, url)),
                    _ => None,
                })
                .collect();
            assert_eq!(links, [(url.to_owned(), url.to_owned())], "{text}");
            let (caption, address) = &links[0];
            assert!(is_meeting_url(address));
            assert!(!confirm_meeting_link(caption, address));
            let html = render_inline(&text, &who, me, true).to_html();
            assert!(html.contains(&format!("<a href=\"{url}\"")), "{html}");
            assert!(html.contains("class=\"msg-link\""), "{html}");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn renders_destination_and_nested_mention_chips() {
        let who = Mentionable::default();
        let me = Me { id: "", name: "" };
        let html = render_inline("[bank.example](https://evil.example/x)", &who, me, true).to_html();
        assert!(html.contains("evil.example"), "{html}");
        assert!(html.contains("<bdi dir=\"ltr\">"), "{html}");
        assert!(html.contains("title=\"https://evil.example/x\""), "{html}");
        let html = render_inline("[read the report](https://evil.example/x)", &who, me, true).to_html();
        assert!(!html.contains("<bdi dir=\"ltr\">"), "{html}");
        for message in [
            "**@all**",
            "__@all__",
            "~~@all~~",
            "++@all++",
            "[@all](https://example.org)",
        ] {
            let html = render_inline(message, &who, me, true).to_html();
            assert!(html.contains("class=\"mention me group\""), "{html}");
        }
        let named = Mentionable {
            channels: &["general"],
            ..Mentionable::default()
        };
        let html = render_inline("**@general**", &named, me, true).to_html();
        assert!(html.contains("class=\"mention group\""), "{html}");
        let html = render_inline("**`@all` https://example.org**", &who, me, true).to_html();
        assert!(!html.contains("class=\"mention"), "{html}");
        assert!(!html.contains("<a "), "{html}");
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn link_captions_disclose_destinations_unless_they_match() {
        let who = Mentionable::default();
        let me = Me { id: "", name: "" };
        for (markup, disclosed) in [
            ("[Вход:passport.yandex.ru\u{200d}](https://evil.example)", true),
            ("[Открыть report.pdf](https://evil.example)", true),
            ("[Email support](mailto:a@b.ru)", true),
            ("[Email A@B.ru](mailto:a@b.ru)", true),
            ("[A@B.ru](mailto:a@b.ru)", false),
            ("[\u{202e}moc.knab.a](mailto:a@b.ru)", true),
            ("[Email b@b.ru](mailto:a@b.ru)", true),
            ("[my_site.example.com](https://my_site.example.com/)", false),
            ("[https://my_site.example.com](https://my_site.example.com/)", false),
            ("[passportꓸyandexꓸru](https://evil.example/x)", true),
            ("[Подробнее…](https://evil.example/x)", false),
        ] {
            let html = render_inline(markup, &who, me, true).to_html();
            assert_eq!(html.contains("<bdi dir=\"ltr\">"), disclosed, "{html}");
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn caption_mention_uses_link_styling() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        let who = Mentionable {
            ids: &[(id, "Anna")],
            ..Mentionable::default()
        };
        for (me, class) in [
            (Me { id, name: "Anna" }, "mention me"),
            (Me { id: "", name: "" }, "mention"),
        ] {
            let link = render_inline(&format!("[@{id}](https://example.org)"), &who, me, true).to_html();
            assert!(link.contains(&format!("class=\"{class}\"")), "{link}");
            assert!(!link.contains("person"), "{link}");
            let mention = render_inline(&format!("@{id}"), &who, me, true).to_html();
            assert!(mention.contains(&format!("class=\"{class} person\"")), "{mention}");
        }
    }

    /// The tags the text of a message is made of, with the attributes each has, and the classes.
    #[cfg(not(target_arch = "wasm32"))]
    const TAGS: [(&str, &[&str]); 10] = [
        ("span", &["class"]),
        ("b", &[]),
        ("i", &[]),
        ("s", &[]),
        ("u", &[]),
        ("code", &[]),
        ("pre", &["class"]),
        ("bdi", &["dir"]),
        ("a", &["class", "href", "title"]),
        ("img", &["class", "src", "alt", "title", "draggable"]),
    ];
    #[cfg(not(target_arch = "wasm32"))]
    const CLASSES: [&str; 12] = [
        "msg-link",
        "msg-link-text",
        "code-block",
        "edited",
        "mention",
        "mention me",
        "mention person",
        "mention me person",
        "mention group",
        "mention me group",
        "mention-text",
        "custom-emoji",
    ];
    /// Where the images of custom emoji are: one part of an address, encoded, comes after it.
    #[cfg(not(target_arch = "wasm32"))]
    const EMOJI: &str = "mostikfile://localhost/emoji/";

    /// What in `html` the views above do not make, if anything: another tag, attribute or class, an
    /// address of another scheme, a mark that is not closed.
    #[cfg(not(target_arch = "wasm32"))]
    fn foreign(html: &str) -> Option<String> {
        let mut open = Vec::new();
        let mut rest = html;
        while let Some(at) = rest.find('<') {
            if rest[..at].contains('>') {
                return Some(rest[..at].to_owned());
            }
            // What Leptos puts between pieces of text.
            if let Some(after) = rest[at..].strip_prefix("<!>") {
                rest = after;
                continue;
            }
            let Some(end) = rest[at..].find('>') else {
                return Some(rest[at..].to_owned());
            };
            let tag = &rest[at + 1..at + end];
            rest = &rest[at + end + 1..];
            if let Some(name) = tag.strip_prefix('/') {
                if open.pop() != Some(name) {
                    return Some(tag.to_owned());
                }
                continue;
            }
            let (name, mut attributes) = tag.split_once(' ').unwrap_or((tag, ""));
            let Some((_, known)) = TAGS.iter().find(|(known, _)| *known == name) else {
                return Some(tag.to_owned());
            };
            if name != "img" {
                open.push(name);
            }
            while !attributes.trim_start().is_empty() {
                let Some((key, value, after)) = attributes
                    .trim_start()
                    .split_once("=\"")
                    .and_then(|(key, after)| after.split_once('"').map(|(value, after)| (key, value, after)))
                else {
                    return Some(tag.to_owned());
                };
                let ours = match key {
                    "class" => CLASSES.contains(&value),
                    "dir" => value == "ltr",
                    "draggable" => value == "false",
                    "src" => value.strip_prefix(EMOJI).is_some_and(|id| {
                        id.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.!~*'()%".contains(&b))
                    }),
                    "href" => {
                        let value = value.to_ascii_lowercase();
                        ["http://", "https://", "mailto:"].iter().any(|s| value.starts_with(s))
                    }
                    _ => true,
                };
                if !known.contains(&key) || !ours {
                    return Some(tag.to_owned());
                }
                attributes = after;
            }
        }
        (rest.contains('>') || !open.is_empty()).then(|| format!("{open:?} {rest}"))
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn markup_of_others_is_told_from_ours() {
        for ours in [
            "a &lt;b&gt;",
            "<b>x</b><!><span class=\"mention me\">@</span>",
            "<a class=\"msg-link\" href=\"https://e.org\" title=\"&quot;\">x</a>",
            "<img class=\"custom-emoji\" src=\"mostikfile://localhost/emoji/a%2Fb\" alt=\":a:\">",
        ] {
            assert_eq!(foreign(ours), None);
        }
        for theirs in [
            "<img src=x onerror=alert(1)>",
            "<img src=\"https://evil.example/x\">",
            "<img src=\"mostikfile://localhost/emoji/../remote/x\">",
            "<img src=\"mostikfile://localhost/emoji/x\" onerror=\"x\">",
            "<script>x</script>",
            "<b onclick=\"x\">x</b>",
            "<b style=\"top:0\">x</b>",
            "<span class=\"modal\">x</span>",
            "<a href=\"javascript:x\">x</a>",
            "</span>",
            "<b>",
            "<!-- x -->",
            "a > b",
            "a <",
        ] {
            assert!(foreign(theirs).is_some(), "{theirs}");
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config {
            // The same texts every time: CI does not fail by chance.
            rng_seed: proptest::test_runner::RngSeed::Fixed(1),
            failure_persistence: None,
            ..Default::default()
        })]

        /// The text of a message, and of names in it, never becomes tags or attributes. A custom emoji
        /// is an image of the app, whatever the server says of its name and file.
        #[test]
        fn text_never_becomes_markup(
            pieces in proptest::collection::vec(proptest::sample::select(mostik_core::mock::HOSTILE_TEXT), 0..24),
            any in proptest::prelude::any::<String>(),
            at in proptest::prelude::any::<proptest::sample::Index>(),
            edited in proptest::bool::ANY,
            name in proptest::sample::select(mostik_core::mock::HOSTILE_TEXT),
            file in proptest::collection::vec(proptest::sample::select(mostik_core::mock::HOSTILE_TEXT), 0..4),
        ) {
            let c = crate::ops::test_ctx();
            let file = format!("{}{any}", file.concat());
            let emoji = |name: &str| custom_emoji::CustomEmoji {
                name: name.to_owned(),
                kind: 0,
                file_id: file.clone(),
                owner: UserId(String::new()),
                ts: 0,
            };
            let mut set = custom_emoji::EmojiSet::empty(ChatId(String::new()), vec![]);
            set.emoji = vec![emoji("party_parrot"), emoji(name)];
            c.custom.set(vec![set]);
            provide_context(c);
            let id = "01234567-89ab-cdef-0123-456789abcdef";
            let who = Mentionable {
                people: &["Anna", "**Bob**"],
                channels: &["general", "<img src=x onerror=alert(1)>"],
                ids: &[(id, "\" onclick=\"alert(1)\"><script>")],
            };
            let mut pieces = pieces;
            let place = at.index(pieces.len() + 1);
            pieces.insert(place, &any);
            let text = format!("{}:{name}:", pieces.concat());
            let me = Me { id, name: "Anna" };
            for html in [render_text(&text, &who, me, edited).to_html(), render_answer(&text).to_html()] {
                proptest::prop_assert!(foreign(&html).is_none(), "{:?} in {html}", foreign(&html));
            }
            let html = render_text("a :party_parrot:", &who, me, false).to_html();
            let src = format!("src=\"{EMOJI}{}\"", mostik_core::links::encode(&file));
            proptest::prop_assert!(html.contains(&src) && foreign(&html).is_none(), "{src} in {html}");
        }
    }
}
