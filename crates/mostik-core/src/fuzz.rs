//! Property tests of what reads the text of messages, on text made to break it: tags, unclosed and
//! nested marks, links of other schemes, control, bidi and zero-width characters, broken mentions.
//! The seed is fixed, so a run repeats and CI does not fail by chance; more or other cases:
//! `PROPTEST_CASES=100000 PROPTEST_RNG_SEED=7 cargo test -p mostik-core fuzz`.

use std::time::{Duration, Instant};

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use url::Url;

use crate::ChatId;
use crate::custom_emoji::{self, Piece};
use crate::links::{chat_link, message_link, parse_link};
use crate::markup::*;
use crate::mock::HOSTILE_TEXT;
use crate::split::{MESSAGE_LIMIT, TEXT_MAX, split_long, utf16_len};

fn config() -> ProptestConfig {
    let env = ProptestConfig::default();
    ProptestConfig {
        rng_seed: match env.rng_seed {
            RngSeed::Random => RngSeed::Fixed(1),
            set => set,
        },
        failure_persistence: None,
        ..env
    }
}

/// Pieces of [`HOSTILE_TEXT`] with any characters between them.
fn hostile() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        4 => prop::sample::select(HOSTILE_TEXT).prop_map(str::to_owned),
        1 => any::<String>(),
    ];
    prop::collection::vec(piece, 0..24).prop_map(|pieces| pieces.concat())
}

/// A few pieces over and over, up to the longest text Telemost takes.
fn long() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(HOSTILE_TEXT), 1..4).prop_map(|pieces| {
        let mut one = pieces.concat();
        one.push_str(if one.is_empty() { "x" } else { "" });
        one.repeat(TEXT_MAX / one.len())
    })
}

const ANNA: &str = "01234567-89ab-cdef-0123-456789abcdef";

/// People and chats whose names are markup themselves.
const WHO: Mentionable = Mentionable {
    people: &["Anna", "**Bob**", "<img src=x>", "all"],
    channels: &["general", "[x](https://evil.example)"],
    ids: &[(ANNA, "Anna"), ("", "nobody")],
};

fn assert_opens_safely(url: &str) {
    assert!(safe_url(url), "{url:?}");
    if let Ok(parsed) = Url::parse(url) {
        assert!(matches!(parsed.scheme(), "http" | "https" | "mailto"), "{url:?}");
    }
}

fn assert_links_are_safe(text: &str) {
    for block in parse_blocks(text) {
        let Block::Text(t) = block else { continue };
        for span in parse_inline(&t, &WHO)
            .into_iter()
            .chain(parse_nested_mentions(&t, &WHO))
        {
            if let Inline::Link { url, .. } = span {
                assert_opens_safely(&url);
            }
        }
    }
}

/// Everything that reads the text of a message, for its panics and its time.
fn read_all(text: &str) {
    assert_links_are_safe(text);
    let me = Me { id: ANNA, name: "Anna" };
    mentions_me(text, &WHO, me);
    mentioned_ids(text);
    plain(text, &WHO);
    link_at(text, 0, 0);
    names_to_ids(&ids_to_names(text, &WHO).0, &[("Anna".to_owned(), ANNA.to_owned())]);
    split_long(text, MESSAGE_LIMIT, &WHO);
    custom_emoji::split(text, |_| true);
    mismatched_link_destination(text, "https://example.org/x");
    parse_link(text);
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn links_lead_only_to_the_web_and_mail(text in hostile()) {
        read_all(&text);
    }

    #[test]
    fn the_field_keeps_its_text(text in hostile()) {
        let mut back = String::new();
        for span in edit_spans(&text) {
            match span {
                EditSpan::Plain(t) => back.push_str(t),
                EditSpan::Marked { open, inner, close, .. } => back.extend([open, inner, close]),
            }
        }
        prop_assert_eq!(&back, &text);
        let back: String = custom_emoji::split(&text, |name| name.len() % 2 == 0)
            .into_iter()
            .map(|piece| match piece {
                Piece::Text(t) => t.to_owned(),
                Piece::Emoji(name) => custom_emoji::caption(name),
            })
            .collect();
        prop_assert_eq!(back, text);
    }

    #[test]
    fn a_typed_address_is_safe_and_reads_back(typed in hostile(), caption in hostile()) {
        typed_address(&typed);
        for address in [link_address(&typed), pasted_link(&typed)].into_iter().flatten() {
            assert_opens_safely(&address);
            typed_address(&address);
            if let Some(markup) = link_markup(&caption, &address) {
                let spans = parse_inline(&markup, &WHO);
                prop_assert_eq!(spans, [Inline::Link { text: caption.clone(), url: address }]);
            }
        }
    }

    #[test]
    fn parts_fit_and_lose_nothing(text in hostile(), limit in 32usize..200) {
        let parts = split_long(&text, limit, &WHO);
        for part in &parts {
            prop_assert!(utf16_len(part) <= limit, "{} > {limit}: {part:?}", utf16_len(part));
        }
        // A cut in code adds marks to close it and open it again.
        if !text.contains('`') {
            let shown = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
            prop_assert_eq!(shown(&parts.concat()), shown(&text));
        }
    }

    #[test]
    fn links_to_any_chat_are_read(id in hostile(), ts in any::<u64>()) {
        let chat = ChatId(id);
        for url in [chat_link(&chat), message_link(&chat, ts, None), message_link(&chat, ts, Some(ts))] {
            assert_opens_safely(&url);
            parse_link(&url);
        }
    }

    #[test]
    fn a_name_from_a_file_can_be_typed(file in hostile()) {
        let name = custom_emoji::name_from_file(&file);
        prop_assert!(
            name.is_empty() || custom_emoji::is_standard_name(&name) || custom_emoji::valid_name(&name),
            "{name:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: config().cases / 8, ..config() })]

    /// The longest text is read in time about proportional to its length: one that grew with its
    /// square would take many times the limit here.
    #[test]
    fn a_long_text_takes_no_time(text in long()) {
        let start = Instant::now();
        read_all(&text);
        prop_assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    }
}
