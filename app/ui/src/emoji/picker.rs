//! Slack-style emoji picker: search, section tabs, "Frequently used" and a caption at the bottom.
//! One component for two cases: emoji in text (all of Unicode) and reactions (Telemost types only).
//! Both can add the organization's custom emoji as the last section, as in Slack.

use leptos::html;
use leptos::prelude::*;
use mostik_core::custom_emoji::{self as ce, EmojiSet};
use mostik_core::reactions;

use crate::i18n::tr;

use super::{Source, load_recent, remember};

/// Width and height of the picker, as in Slack.
const W: f64 = 352.0;
const H: f64 = 420.0;

/// What an emoji looks like: a character or the image of a custom emoji.
#[derive(Clone)]
enum Glyph {
    Char(&'static str),
    Image(ce::CustomEmoji),
}

/// How many pictures a string of emoji draws: a reaction like "4️⃣➕" is two, a ZWJ family or a flag one.
fn pictures(s: &str) -> usize {
    let mut count = 0;
    let (mut joined, mut flag_half) = (false, false);
    for c in s.chars() {
        let u = u32::from(c);
        if c == '\u{200D}' {
            joined = true;
            continue;
        }
        let modifier = matches!(u, 0xFE0E | 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
        if modifier || std::mem::take(&mut joined) {
            continue;
        }
        if (0x1F1E6..=0x1F1FF).contains(&u) {
            flag_half = !flag_half;
            if !flag_half {
                continue;
            }
        }
        count += 1;
    }
    count
}

impl Glyph {
    fn view(&self, class: &'static str) -> AnyView {
        match self {
            // Two pictures in one cell are drawn smaller so that the cell keeps its width.
            Glyph::Char(c) if pictures(c) > 1 => view! { <span class="ep-multi">{*c}</span> }.into_any(),
            Glyph::Char(c) => view! { <span>{*c}</span> }.into_any(),
            Glyph::Image(e) => crate::custom::image(e, class).into_any(),
        }
    }
}

/// Emoji in the picker: `key` is passed to `on_pick` (the character itself or the reaction type;
/// for a custom emoji its `:name:` or its reaction type).
#[derive(Clone)]
struct Item {
    key: String,
    glyph: Glyph,
    name: String,
    /// What the search finds it by first: its `:code`s, or the name of a custom emoji.
    codes: Vec<String>,
    /// What else it is found by, after the codes: see [`words`].
    names: Vec<String>,
    section: usize,
}

/// What the search finds an emoji by: all its `:code`s, as the composer's suggestions (or its
/// Unicode name if it has none), then its Unicode name and the name of the Telemost reaction drawn with it, so that 👍 is found by `+1`,
/// `thumbsup`, "thumbs up" and "like". Lower case, `_` as a space.
fn words(glyph: &str) -> (Vec<String>, Vec<String>) {
    let emoji = emojis::get(glyph);
    let mut codes: Vec<String> = emoji
        .into_iter()
        .flat_map(emojis::Emoji::shortcodes)
        .map(normalized)
        .collect();
    let mut name = emoji.map(emojis::Emoji::name);
    // With no code, as 🫌, its name is what it is called: found as early as a code.
    if codes.is_empty() {
        codes.extend(name.take().map(normalized));
    }
    let reactions = reactions::all().filter(|(_, _, g)| *g == glyph).map(|(_, n, _)| n);
    let mut names: Vec<String> = name.into_iter().chain(reactions).map(normalized).collect();
    names.sort_unstable();
    names.dedup();
    (codes, names)
}

fn normalized(s: &str) -> String {
    s.to_lowercase().replace('_', " ")
}

/// The search box as the search takes it: spaces around it dropped before `_` turns into a space,
/// so that `_fl` looks for codes with `_fl` inside, as the composer's suggestions do.
fn query_of(typed: &str) -> String {
    normalized(typed.trim())
}

/// How many standard emoji a search shows at most; custom ones it shows all.
const FOUND_MAX: usize = 300;

/// Emoji found by `query` (see [`query_of`]): by a code or the name of a custom emoji before by
/// another name, each by the start of a word before by its middle, as the composer's suggestions.
fn found_by(all: &[Item], query: &str) -> Vec<Item> {
    let tier = |words: &[String]| {
        if words.iter().any(|w| w.starts_with(query)) {
            Some(0)
        } else {
            words.iter().any(|w| w.contains(query)).then_some(1)
        }
    };
    let mut found: Vec<(u8, &Item)> = all
        .iter()
        .filter_map(|i| tier(&i.codes).or_else(|| tier(&i.names).map(|t| t + 2)).map(|t| (t, i)))
        .collect();
    found.sort_by_key(|(t, _)| *t);
    let mut standard = 0;
    found
        .into_iter()
        .filter(|(_, i)| {
            matches!(i.glyph, Glyph::Image(_)) || {
                standard += 1;
                standard <= FOUND_MAX
            }
        })
        .map(|(_, i)| i.clone())
        .collect()
}

/// Section tab icon. The sections are the same as in Slack.
const TEXT_TABS: [&str; 9] = ["😀", "👋", "🐻", "🍔", "✈️", "⚽", "💡", "🔣", "🏳️"];

/// Index of the custom emoji section: after the standard ones.
fn custom_section(source: Source) -> usize {
    match source {
        Source::Text => TEXT_TABS.len(),
        Source::Reactions => 1,
    }
}

fn items(source: Source, custom: Option<&EmojiSet>) -> Vec<Item> {
    let mut items: Vec<Item> = match source {
        Source::Text => emojis::iter()
            .map(|e| {
                let (codes, names) = words(e.as_str());
                Item {
                    key: e.as_str().to_owned(),
                    glyph: Glyph::Char(e.as_str()),
                    name: e.shortcode().map_or_else(|| e.name().replace(' ', "_"), str::to_owned),
                    codes,
                    names,
                    section: e.group() as usize,
                }
            })
            .collect(),
        Source::Reactions => reactions::all()
            .map(|(kind, name, glyph)| {
                let (codes, names) = words(glyph);
                Item {
                    key: kind.to_string(),
                    glyph: Glyph::Char(glyph),
                    name: name.to_lowercase(),
                    codes,
                    names,
                    section: 0,
                }
            })
            .collect(),
    };
    for e in custom.into_iter().flat_map(|s| s.emoji.iter()) {
        items.push(Item {
            key: match source {
                Source::Text => ce::caption(&e.name),
                Source::Reactions => e.kind.to_string(),
            },
            glyph: Glyph::Image(e.clone()),
            name: e.name.clone(),
            codes: vec![normalized(&e.name)],
            names: vec![],
            section: custom_section(source),
        });
    }
    items
}

/// Where to scroll the list, now at `scrolled`, for a section to start at its top: its emoji are
/// `cells_top` below the top of the list, right under its title of `title_height`.
fn section_top(scrolled: i32, cells_top: f64, title_height: f64) -> i32 {
    (f64::from(scrolled) + cells_top - title_height).round() as i32
}

/// Picker position, its `left` and `top`: above the button, or below it if it does not fit; never leaves the window.
fn place(anchor: (f64, f64)) -> (String, String) {
    let w = web_sys::window();
    let iw = w
        .as_ref()
        .and_then(|w| w.inner_width().ok())
        .and_then(|v| v.as_f64())
        .unwrap_or(1280.0);
    let ih = w
        .as_ref()
        .and_then(|w| w.inner_height().ok())
        .and_then(|v| v.as_f64())
        .unwrap_or(800.0);
    let left = (anchor.0 - W).clamp(8.0, (iw - W - 8.0).max(8.0));
    // Below the in-app title bar, which stays over everything.
    let min_top = crate::modal::frame_top() + 8.0;
    let top = if anchor.1 - H - 6.0 >= min_top {
        anchor.1 - H - 6.0
    } else {
        (anchor.1 + 34.0).min(ih - H - 8.0).max(min_top)
    };
    (format!("{left:.0}px"), format!("{top:.0}px"))
}

#[component]
pub fn EmojiPicker(
    source: Source,
    anchor: (f64, f64),
    on_pick: Callback<String>,
    on_close: Callback<()>,
    /// Closes it without giving the focus back, when a resize or another pane takes it away: the focus
    /// is where the user put it, as in a thread just opened. `on_close` when not given.
    #[prop(optional)]
    on_dismiss: Option<Callback<()>>,
    /// Custom emoji to offer as well (not where only a character fits, like a section icon).
    #[prop(default = None)]
    custom: Option<EmojiSet>,
    /// "Add emoji" at the bottom, as in Slack: opens the "Add custom emoji" dialog.
    #[prop(optional)]
    can_add: bool,
    #[prop(default=None)] on_sticker: Option<Callback<mostik_core::Sticker>>,
    #[prop(optional, into)] blocked: Signal<bool>,
) -> impl IntoView {
    let stickers = RwSignal::new(false);
    let custom = custom.filter(|s| !s.emoji.is_empty());
    let all = StoredValue::new(items(source, custom.as_ref()));
    let query = RwSignal::new(String::new());
    let hover: RwSignal<Option<(Glyph, String)>> = RwSignal::new(None);
    // An own custom emoji the user asked to delete (right click), waiting for confirmation.
    let deleting: RwSignal<Option<ce::CustomEmoji>> = RwSignal::new(None);
    let busy = RwSignal::new(false);
    let ctx = expect_context::<crate::app::Ctx>();
    // The top bar's buttons would open their dialogs under it.
    crate::modal::mark_overlay();
    // A narrower window or another pane, as a profile over the chat, may hide what it was opened in; it would
    // go on covering the top bar.
    let dismiss = on_dismiss.unwrap_or(on_close);
    crate::app::scoped_window_listener(leptos::ev::resize, move |_| dismiss.run(()));
    let panes = ctx.panes.get_untracked();
    Effect::new(move |_| {
        if ctx.panes.with(|p| *p != panes) {
            dismiss.run(());
        }
    });
    // The organization's disableRecentStickersAndEmoji: no recent emoji shown ([`remember`] keeps none).
    let recent = if super::recent_hidden() {
        vec![]
    } else {
        load_recent(source)
    };
    let me = StoredValue::new(ctx.snap.with_untracked(|s| s.me.clone()));
    let service_chat = StoredValue::new(custom.as_ref().map(|s| s.chat_id.clone()));
    let body = NodeRef::<html::Div>::new();
    let search = NodeRef::<html::Input>::new();
    // Esc closes the picker wherever the focus is; the search box handles its own Esc.
    crate::app::scoped_window_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" {
            on_close.run(());
        }
    });
    Effect::new(move |_| {
        if !stickers.get()
            && let Some(el) = search.get()
        {
            let _ = el.focus();
        }
    });

    let mut sections: Vec<&'static str> = match source {
        Source::Text => tr().emoji_groups.to_vec(),
        Source::Reactions => vec![tr().all_reactions],
    };
    let mut tabs: Vec<Glyph> = match source {
        Source::Text => TEXT_TABS.iter().map(|t| Glyph::Char(t)).collect(),
        Source::Reactions => vec![Glyph::Char("😄")],
    };
    if let Some(first) = custom.as_ref().and_then(|s| s.emoji.first()) {
        sections.push(tr().custom_emoji);
        tabs.push(Glyph::Image(first.clone()));
    }
    let tab_titles = sections.clone();
    let recent_items: Vec<Item> = all.with_value(|all| {
        recent
            .iter()
            .filter_map(|k| all.iter().find(|i| &i.key == k).cloned())
            .collect()
    });
    let has_recent = !recent_items.is_empty();

    let pick = move |key: String| {
        remember(source, &key);
        on_pick.run(key);
    };
    let cell = move |it: Item| {
        let (key, glyph, name) = (it.key.clone(), it.glyph.clone(), it.name.clone());
        let shown = glyph.view("ep-img");
        // Your own custom emoji is deleted with a right click, as there is no other place for it.
        let own = match &it.glyph {
            Glyph::Image(e) if me.with_value(|m| &e.owner == m) => Some(e.clone()),
            _ => None,
        };
        let title = own.is_some().then_some(tr().emoji_delete_hint);
        view! {
            <button class="ep-cell" title=title
                on:mouseenter=move |_| hover.set(Some((glyph.clone(), name.clone())))
                on:click=move |_| pick(key.clone())
                on:contextmenu=move |e| {
                    // The picker of a reaction sits in its message: no message menu from here.
                    e.prevent_default();
                    e.stop_propagation();
                    if let Some(own) = own.clone() {
                        deleting.set(Some(own));
                    }
                }>{shown}</button>
        }
    };
    let delete = move |e: ce::CustomEmoji| {
        let Some(chat) = service_chat.get_value() else { return };
        busy.set(true);
        leptos::task::spawn_local(async move {
            match crate::bridge::delete_custom_emoji(&chat.0, e.ts).await {
                Ok(sets) => {
                    ctx.custom.set(sets);
                    // The user may have closed the picker while the delete went.
                    on_close.try_run(());
                }
                Err(err) => ctx.error.set(Some(crate::ops::in_own_words(&err))),
            }
            busy.try_set(false);
        });
    };
    // Sections built so far: all 1900 emoji at once keep the picker from showing for a while, so
    // it opens with "Frequently used" and the first section and builds one more each frame.
    let built = RwSignal::new(1usize);
    let section_count = sections.len();
    fn build_next(built: RwSignal<usize>, count: usize) {
        request_animation_frame(move || {
            // None once the picker is closed.
            if built.try_update(|n| *n = (*n + 1).min(count)).is_some() && built.get_untracked() < count {
                build_next(built, count);
            }
        });
    }
    build_next(built, section_count);
    // A section just asked for may come into the page a frame or two later.
    fn scroll_to_section(body: NodeRef<html::Div>, id: String, frames: u32) {
        request_animation_frame(move || {
            // Closed meanwhile: nothing to scroll.
            let Some(b) = body.try_get_untracked().flatten() else {
                return;
            };
            match b.query_selector(&format!("[data-sec='{id}']")).ok().flatten() {
                Some(title) => {
                    // The titles stick to the top of the list: one of a section above is in view
                    // already, so its emoji tell where the section is.
                    let Some(cells) = title.next_element_sibling() else {
                        return;
                    };
                    let title_height = title.get_bounding_client_rect().height();
                    let top = cells.get_bounding_client_rect().top() - b.get_bounding_client_rect().top();
                    b.set_scroll_top(section_top(b.scroll_top(), top, title_height));
                }
                None if frames > 0 => scroll_to_section(body, id, frames - 1),
                None => {}
            }
        });
    }
    let jump = move |id: String| {
        // Clearing an empty search would build the whole grid again.
        if !query.with_untracked(String::is_empty) {
            query.set(String::new());
        }
        if let Ok(i) = id.parse::<usize>() {
            built.update(|n| *n = (*n).max(i + 1));
        }
        scroll_to_section(body, id, 10);
    };

    let grid = move || {
        let q = query_of(&query.get());
        if !q.is_empty() {
            let found = all.with_value(|all| found_by(all, &q));
            return if found.is_empty() {
                view! { <div class="ep-empty">{tr().no_emoji_found}</div> }.into_any()
            } else {
                view! { <div class="ep-grid">{found.into_iter().map(cell).collect_view()}</div> }.into_any()
            };
        }
        let rec = recent_items.clone();
        view! {
            {(!rec.is_empty()).then(|| view! {
                <div class="ep-sec" data-sec="recent">{tr().frequently_used}</div>
                <div class="ep-grid">{rec.into_iter().map(cell).collect_view()}</div>
            })}
            {sections.iter().enumerate().map(|(i, title)| {
                let title = *title;
                // A memo, so that building the next section leaves the ones built alone.
                let shown = Memo::new(move |_| built.get() > i);
                move || shown.get().then(|| {
                    let list: Vec<Item> = all.with_value(|all| all.iter().filter(|it| it.section == i).cloned().collect());
                    view! {
                        <div class="ep-sec" data-sec=i.to_string()>{title}</div>
                        <div class="ep-grid">{list.into_iter().map(cell).collect_view()}</div>
                    }
                })
            }).collect_view()}
        }
        .into_any()
    };

    let (left, top) = place(anchor);
    view! {
        <div class="ep-backdrop" on:click=move |_| on_close.run(()) on:contextmenu=move |e| { e.prevent_default(); on_close.run(()); }></div>
        <div class="emoji-picker" style:left=left style:top=top on:click=|e| e.stop_propagation()
            on:contextmenu=|e| { e.prevent_default(); e.stop_propagation(); }>
            {on_sticker.map(|_| view! {
                <div class="ep-switch">
                    <button aria-pressed=move || (!stickers.get()).to_string()
                        on:click=move |_| stickers.set(false)>{tr().emoji_btn}</button>
                    <button aria-pressed=move || stickers.get().to_string()
                        on:click=move |_| stickers.set(true)>{tr().stickers}</button>
                </div>
            })}
            {move || on_sticker.filter(|_| stickers.get()).map(|pick| view! { <crate::stickers::Picker pick blocked=blocked.get()/> })}
            <div class="ep-emoji" hidden=move || stickers.get()>
                <div class="ep-search">
                    <input node_ref=search class="text-input" placeholder=match source { Source::Text => tr().search_emoji, Source::Reactions => tr().search_reactions }
                        prop:value=move || query.get()
                        on:input=move |e| query.set(event_target_value(&e))
                        on:keydown=move |e| if e.key() == "Escape" { e.stop_propagation(); on_close.run(()); }/>
                </div>
                <div class="ep-tabs">
                    {has_recent.then(|| view! {
                        <button title=tr().frequently_used on:click=move |_| jump("recent".into())>"🕘"</button>
                    })}
                    {tabs.into_iter().enumerate().map(|(i, t)| {
                        let title = tab_titles.get(i).copied().unwrap_or_default();
                        view! { <button title=title on:click=move |_| jump(i.to_string())>{t.view("ep-tab-img")}</button> }
                    }).collect_view()}
                </div>
                <div class="ep-body" node_ref=body on:mouseleave=move |_| hover.set(None)>{grid}</div>
                <div class="ep-foot" class:asks=move || deleting.with(Option::is_some)>
                    {move || match (deleting.get(), hover.get()) {
                        (Some(e), _) => {
                            let gone = e.clone();
                            view! {
                                <span class="ep-big">{Glyph::Image(e.clone()).view("ep-big-img")}</span>
                                <span class="ep-name">{tr().emoji_delete_ask(&e.name)}</span>
                                <button class="btn small" on:click=move |_| deleting.set(None)>{tr().cancel}</button>
                                <button class="btn small danger" disabled=move || busy.get() on:click=move |_| delete(gone.clone())>{tr().delete}</button>
                            }.into_any()
                        }
                        (None, Some((glyph, name))) => view! { <span class="ep-big">{glyph.view("ep-big-img")}</span><span class="ep-name">{format!(":{name}:")}</span> }.into_any(),
                        (None, None) => view! { <span class="ep-big">"🙂"</span><span class="ep-name muted">{tr().pick_emoji}</span> }.into_any(),
                    }}
                    // Out of the way of the question and its buttons.
                    {move || (can_add && deleting.with(Option::is_none)).then(|| view! {
                        <button class="btn small ep-add" on:click=move |_| {
                            on_close.run(());
                            ctx.adding_emoji.set(true);
                        }>{tr().add_emoji}</button>
                    })}
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_match_labels() {
        assert_eq!(emojis::Group::iter().count(), TEXT_TABS.len());
        assert_eq!(
            crate::i18n::for_lang(crate::i18n::Lang::En).emoji_groups.len(),
            TEXT_TABS.len()
        );
    }

    #[test]
    fn a_tab_scrolls_to_a_section_above_or_below() {
        // At the last section, the first one is far above.
        assert_eq!(section_top(7084, -6755.0, 29.0), 300);
        assert_eq!(section_top(0, 329.0, 29.0), 300);
        // There already: it stays.
        assert_eq!(section_top(300, 29.0, 29.0), 300);
        assert_eq!(section_top(7084, -7055.0, 29.0), 0);
    }

    /// What the picker shows for `typed` in its search box.
    fn found(source: Source, custom: Option<&EmojiSet>, typed: &str) -> Vec<Item> {
        found_by(&items(source, custom), &query_of(typed))
    }

    fn finds(source: Source, typed: &str, glyph: &str) -> bool {
        found(source, None, typed)
            .iter()
            .any(|i| matches!(i.glyph, Glyph::Char(g) if g == glyph))
    }

    fn team_flag() -> EmojiSet {
        EmojiSet {
            chat_id: mostik_core::model::ChatId("service".into()),
            organizations: vec![],
            emoji: vec![ce::CustomEmoji {
                name: "team_flag".into(),
                kind: 1,
                file_id: String::new(),
                owner: mostik_core::model::UserId("me".into()),
                ts: 1,
            }],
            taken: vec![],
        }
    }

    #[test]
    fn search_knows_all_names_of_an_emoji() {
        for q in [
            "+1",
            "thumbsup",
            "thumbs",
            "like",
            "thumbs up",
            "THUMBS_UP",
            " thumbsup ",
        ] {
            assert!(finds(Source::Text, q, "👍"), "{q}");
        }
        // Every `:code` the composer suggests, not just the first one of an emoji.
        let all = items(Source::Text, None);
        for e in emojis::iter().filter(|e| e.shortcodes().count() > 1) {
            for code in e.shortcodes() {
                let found = found_by(&all, &query_of(code));
                assert!(found.iter().any(|i| i.key == e.as_str()), "{code}");
            }
        }
        // Reactions: by their Telemost name and by the `:code`s of their emoji.
        for q in ["like", "thumbsup", "+1"] {
            assert!(finds(Source::Reactions, q, "👍"), "{q}");
        }
        assert!(finds(Source::Reactions, "heart", "❤️"));
        assert!(found(Source::Text, None, "zzzzqq").is_empty());
        assert!(found(Source::Reactions, None, "zzzzqq").is_empty());
    }

    #[test]
    fn search_keeps_an_underscore_at_either_end() {
        // `_fl` is inside :checkered_flag:, :triangular_flag_on_post: and :crossed_flags:, as in the
        // composer's suggestions, not just "fl" anywhere.
        for g in ["🏁", "🚩", "🎌"] {
            assert!(finds(Source::Text, "_fl", g), "{g}");
            assert!(finds(Source::Text, " _fl ", g), "{g}");
        }
        assert!(!finds(Source::Text, "_fl", "🇫🇷"));
        // `a_` ends a word, as in :panda_face:, and is not just any "a", as in :apple:.
        assert!(finds(Source::Text, "a_", "🐼"));
        assert!(!finds(Source::Text, "a_", "🍎"));
    }

    #[test]
    fn search_puts_codes_and_custom_emoji_first() {
        let set = team_flag();
        for q in ["fl", "a"] {
            let found = found(Source::Text, Some(&set), q);
            // A custom emoji is never cut off by the limit of the standard ones.
            assert!(found.iter().any(|i| i.name == "team_flag"), "{q}");
            // Found by a code or a custom name, then by another name only.
            let q = query_of(q);
            let by_code: Vec<bool> = found.iter().map(|i| i.codes.iter().any(|w| w.contains(&q))).collect();
            assert!(by_code.windows(2).all(|w| w[0] >= w[1]), "{q}");
        }
        // The standard ones are cut at the limit, the only custom one is not.
        assert_eq!(found(Source::Text, Some(&set), "a").len(), FOUND_MAX + 1);
        // With no code, the name is what an emoji is found by first: not cut off by the limit.
        for g in ["🫌", "🪾"] {
            assert!(finds(Source::Text, "fl", g), "{g}");
        }
        let found = found(Source::Reactions, Some(&set), "fl");
        assert!(found.iter().any(|i| i.name == "team_flag"));
    }

    #[test]
    fn search_puts_a_word_start_first() {
        // Both by a code: :ear: starts with "ear", :heart_eyes: only has it inside, though its 😍
        // comes earlier in the list.
        let found = found(Source::Text, None, "ear");
        let at = |g: &str| found.iter().position(|i| i.key == g);
        assert!(at("👂").is_some() && at("😍").is_some() && at("👂") < at("😍"));
    }

    #[test]
    fn counts_drawn_pictures() {
        assert_eq!(pictures("👍"), 1);
        assert_eq!(pictures("❤️"), 1);
        assert_eq!(pictures("👍🏽"), 1);
        assert_eq!(pictures("👨‍👩‍👧"), 1);
        assert_eq!(pictures("🇷🇺"), 1);
        assert_eq!(pictures("4️⃣"), 1);
        assert_eq!(pictures("4️⃣➕"), 2);
    }
}
