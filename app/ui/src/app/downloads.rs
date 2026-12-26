//! Downloads, as in Slack: "Download" on an attachment puts a card at the bottom right with a
//! progress bar; once the file is saved, the card shows its kind and "Show in folder". Nothing
//! opens by itself. A file already downloading is not downloaded a second time: another click
//! shows its card. × on a card going on stops its download (#78); a failed one stays with the
//! reason until closed.

use std::cell::Cell;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::Attachment;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{bridge, ops};

use super::file_kind::FileIcon;
use super::state::{Ctx, ctx};

/// The most cards at once: a new one pushes the oldest saved one out. Cards going on or failed
/// stay, so there may be more for a while.
const MAX_CARDS: usize = 3;

thread_local! {
    /// The number of the last download started.
    static LAST: Cell<u64> = const { Cell::new(0) };
}

/// The number of a new download: from the time, so that after the page reloads (signing out and
/// in again) the numbers do not start over while the backend still knows the earlier ones.
fn next_number() -> u64 {
    LAST.get().saturating_add(1).max(crate::ops::now_mcs())
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// How many bytes have come.
    Downloading(u64),
    Saved,
    /// Why, as the backend says: put in words as it is shown, in the language of then.
    Failed(String),
}

/// A download and its card: the attachment being downloaded or saved, and how it went. Its number
/// tells its end from that of an earlier download of the same file, stopped meanwhile.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub number: u64,
    pub file_id: String,
    pub name: String,
    /// The size the message gave; 0 when unknown (the bar then only moves).
    pub size: u64,
    pub state: State,
}

impl Download {
    fn running(&self) -> bool {
        matches!(self.state, State::Downloading(_))
    }

    /// Whether this is attachment `id` named `name`: one file may come under several names, and each
    /// is saved on its own (see `KnownFiles` in the backend).
    fn is(&self, id: &str, name: &str) -> bool {
        self.file_id == id && self.name == name
    }
}

/// Downloads attachment `file` to "Downloads" with a card for it. With as many going on as the
/// backend takes at once, the card goes and a toast says to wait, rather than a failed card (#77).
pub(super) fn save(c: Ctx, file: &Attachment) {
    let number = next_number();
    let mut new = false;
    c.downloads.update(|all| new = start(all, file, number));
    if !new {
        return;
    }
    LAST.set(number);
    let (id, name) = (file.file_id.clone(), file.name.clone());
    spawn_local(async move {
        let state = match bridge::save_file(&id, &name, number).await {
            Ok(_) => State::Saved,
            Err(e) if e == mostik_ipc::cmd::DOWNLOADS_BUSY => {
                c.downloads.update(|all| {
                    dismiss(all, number);
                });
                return ops::failed(c, tr().err_download, e);
            }
            Err(e) => State::Failed(e),
        };
        c.downloads.update(|all| finish(all, number, state));
    });
}

/// A card for `file` in `all`, download `number`; true when its download is to start. One already
/// downloading keeps its card.
fn start(all: &mut Vec<Download>, file: &Attachment, number: u64) -> bool {
    if all.iter().any(|d| d.is(&file.file_id, &file.name) && d.running()) {
        return false;
    }
    all.retain(|d| !d.is(&file.file_id, &file.name));
    all.push(Download {
        number,
        file_id: file.file_id.clone(),
        name: file.name.clone(),
        size: file.size,
        state: State::Downloading(0),
    });
    trim(all, number);
    true
}

/// Download `number` has ended in `state`: its card shows how it went, if it is still there.
fn finish(all: &mut Vec<Download>, number: u64, state: State) {
    let Some(d) = all.iter_mut().find(|d| d.number == number && d.running()) else {
        return;
    };
    d.state = state;
    trim(all, number);
}

/// × on the card of download `number`: it goes. Returns the download going on it stopped, which
/// the backend is to stop too.
fn dismiss(all: &mut Vec<Download>, number: u64) -> Option<Download> {
    let i = all.iter().position(|d| d.number == number)?;
    let d = all.remove(i);
    d.running().then_some(d)
}

/// `mostik://download`: how far a download has got. One stopped is gone with its card: a late
/// event of it finds nothing, even with the same file downloading again since.
pub fn progress(c: Ctx, p: bridge::DownloadProgress) {
    c.downloads.update(|all| {
        if let Some(d) = all.iter_mut().find(|d| d.number == p.download)
            && d.running()
        {
            d.state = State::Downloading(p.got);
        }
    });
}

/// Leaves at most [`MAX_CARDS`] cards, dropping the oldest saved ones first, but not download
/// `keep`, which has just begun or ended: the card of a download that just ended used to go before
/// it was seen (#77). Downloads going on and failed ones keep their cards until closed.
fn trim(all: &mut Vec<Download>, keep: u64) {
    while all.len() > MAX_CARDS {
        let Some(i) = all.iter().position(|d| d.state == State::Saved && d.number != keep) else {
            break;
        };
        all.remove(i);
    }
}

/// The kind of a file as the card names it: its extension in capitals, "PNG", "PDF".
fn kind_label(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 => ext.to_uppercase(),
        _ => tr().file.to_owned(),
    }
}

/// The share of `size` that `got` is, for the bar; `None` when the size is unknown.
fn share(got: u64, size: u64) -> Option<f64> {
    (size > 0).then(|| (got as f64 / size as f64).clamp(0.0, 1.0))
}

#[component]
pub(super) fn DownloadCards() -> impl IntoView {
    let c = ctx();
    let keys = move || {
        c.downloads.with(|all| {
            all.iter()
                .map(|d| (d.number, d.file_id.clone(), d.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    // Over a message field the cards stand above it, clear of its send button (#80): how far the
    // highest field under them reaches up from the bottom of the window.
    let lift = RwSignal::new(0.0_f64);
    let root = NodeRef::<html::Div>::new();
    let measure = move || {
        let Some(el) = root.try_get_untracked().flatten() else {
            return;
        };
        let cards = el.get_bounding_client_rect();
        let height = window().inner_height().ok().and_then(|h| h.as_f64()).unwrap_or(0.0);
        let top = fields()
            .into_iter()
            .map(|f| f.get_bounding_client_rect())
            .filter(|r| r.height() > 0.0 && r.right() > cards.left() && r.left() < cards.right())
            .map(|r| r.top())
            .fold(height, f64::min);
        lift.try_set((height - top).max(0.0));
    };
    // Watched while there are cards: a field grows with its text, and another one shows with
    // another chat or thread.
    let observer = StoredValue::new_local(None::<web_sys::ResizeObserver>);
    let on_resize = StoredValue::new_local(None::<wasm_bindgen::closure::Closure<dyn Fn()>>);
    let unwatch = move || {
        if let Some(o) = observer.try_update_value(Option::take).flatten() {
            o.disconnect();
        }
    };
    Effect::new(move |_| {
        c.fields.track();
        c.current.track();
        c.thread.track();
        c.view.track();
        // The views back to the window's size after a video full screen: the fields may stand elsewhere.
        c.screen_held.track();
        let any = c.downloads.with(|all| !all.is_empty());
        unwatch();
        if !any {
            return;
        }
        request_animation_frame(move || {
            // Another change may have asked for a frame before this one: one observer at a time.
            unwatch();
            measure();
            let callback = wasm_bindgen::closure::Closure::<dyn Fn()>::new(measure);
            if let Ok(o) = web_sys::ResizeObserver::new(wasm_bindgen::JsCast::unchecked_ref(callback.as_ref())) {
                for f in fields() {
                    o.observe(&f);
                }
                // And the window: the cards stand at its bottom, which full screen moves while the
                // fields keep their place (see `screen_hold`).
                if let Some(root) = document().document_element() {
                    o.observe(&root);
                }
                observer.try_set_value(Some(o));
            }
            on_resize.try_set_value(Some(callback));
        });
    });
    on_cleanup(unwatch);
    view! {
        <div class="downloads" node_ref=root style=("--dl-lift", move || format!("{:.0}px", lift.get()))>
            <For each=keys key=|k| k.0 let:k>
                <Card number=k.0 id=k.1 name=k.2/>
            </For>
        </div>
    }
}

/// The message fields on screen, the chat's and the thread pane's.
fn fields() -> Vec<web_sys::Element> {
    let Ok(list) = document().query_selector_all(".composer") else {
        return vec![];
    };
    (0..list.length())
        .filter_map(|i| list.item(i))
        .filter_map(|n| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(n).ok())
        .collect()
}

/// The card of download `number`, of attachment `id` named `name`.
#[component]
fn Card(number: u64, id: String, name: String) -> impl IntoView {
    let c = ctx();
    let card = Memo::new(move |_| c.downloads.with(|all| all.iter().find(|d| d.number == number).cloned()));
    // The words of the card follow the language, those of a card made before the change too.
    let lang = Memo::new(move |_| c.settings.with(|s| s.lang));
    let state = move || {
        crate::i18n::set_current(lang.get());
        card.with(|d| d.as_ref().map(|d| d.state.clone()))
    };
    let running = move || matches!(state(), Some(State::Downloading(_)));
    let close = move |_| {
        let mut stopped = None;
        c.downloads.update(|all| stopped = dismiss(all, number));
        if stopped.is_some() {
            spawn_local(async move {
                if let Err(e) = bridge::cancel_download(number).await {
                    leptos::logging::warn!("cancel_download: {e}");
                }
            });
        }
    };
    let show = {
        let (id, name) = (id.clone(), name.clone());
        move |_| {
            let (id, name) = (id.clone(), name.clone());
            spawn_local(async move {
                if let Err(e) = bridge::show_saved_file(&id, &name).await {
                    ops::failed(c, tr().err_show_file, e);
                }
            });
        }
    };
    let name_for_kind = name.clone();
    let line = move || match state() {
        Some(State::Downloading(got)) => {
            let size = card.with(|d| d.as_ref().map_or(0, |d| d.size));
            let (class, width) = match share(got, size) {
                Some(k) => ("dl-fill", Some(format!("{:.1}%", k * 100.0))),
                None => ("dl-fill moving", None),
            };
            view! {
                <div class="dl-bar" role="progressbar" aria-label=tr().downloading>
                    <div class=class style:width=width></div>
                </div>
            }
            .into_any()
        }
        Some(State::Saved) => {
            let show = show.clone();
            view! {
                <div class="dl-kind">{kind_label(&name_for_kind)}</div>
                <button class="link dl-show" on:click=show>{tr().show_in_folder}</button>
            }
            .into_any()
        }
        // The reason too, not only in a tooltip (#78).
        Some(State::Failed(why)) => view! {
            <div class="dl-failed">{tr().err_download}</div>
            <div class="dl-why">{ops::in_own_words(&why)}</div>
        }
        .into_any(),
        None => ().into_any(),
    };
    // × on a download going on stops it.
    let close_label = move || if running() { tr().cancel } else { tr().close };
    view! {
        <div class="dl-card">
            <span class="dl-icon">
                <FileIcon name=name.clone()/>
                <Show when=move || matches!(state(), Some(State::Saved))>
                    <span class="dl-done"><Icon icon=I::Check size=10/></span>
                </Show>
            </span>
            <div class="dl-body">
                <div class="dl-name" title=name.clone()>{name.clone()}</div>
                {line}
            </div>
            <button class="icon-btn dl-close" title=close_label aria-label=close_label on:click=close>
                <Icon icon=I::X size=16/>
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, number: u64, state: State) -> Download {
        Download {
            number,
            file_id: id.to_owned(),
            name: format!("{id}.png"),
            size: 10,
            state,
        }
    }

    fn file(id: &str) -> Attachment {
        Attachment {
            kind: mostik_core::AttachmentKind::File,
            file_id: id.to_owned(),
            name: format!("{id}.png"),
            size: 10,
            width: 0,
            height: 0,
            video: None,
        }
    }

    fn ids(all: &[Download]) -> Vec<&str> {
        all.iter().map(|d| d.file_id.as_str()).collect()
    }

    #[test]
    fn a_running_download_is_not_started_again() {
        let mut all = vec![];
        assert!(start(&mut all, &file("a"), 1));
        assert!(!start(&mut all, &file("a"), 2));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].number, 1);
    }

    /// × on a download going on stops it and its card goes; its late end changes nothing, even
    /// with the same file downloading again since (#78).
    #[test]
    fn closing_a_running_card_stops_it_and_its_end_finds_nothing() {
        let mut all = vec![];
        assert!(start(&mut all, &file("a"), 1));
        let stopped = dismiss(&mut all, 1);
        assert_eq!(stopped.map(|d| d.number), Some(1));
        assert!(all.is_empty());
        assert!(start(&mut all, &file("a"), 2));
        finish(&mut all, 1, State::Failed("cancelled".into()));
        assert_eq!(all[0].state, State::Downloading(0));
        // A finished card goes with nothing to stop.
        finish(&mut all, 2, State::Saved);
        assert_eq!(dismiss(&mut all, 2), None);
        assert!(all.is_empty());
    }

    #[test]
    fn a_finished_card_goes_and_a_new_click_downloads_again() {
        let mut all = vec![];
        assert!(start(&mut all, &file("a"), 1));
        finish(&mut all, 1, State::Saved);
        assert_eq!(all[0].state, State::Saved);
        assert!(start(&mut all, &file("a"), 2));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].state, State::Downloading(0));
    }

    #[test]
    fn one_file_under_two_names_is_two_downloads() {
        let mut all = vec![];
        let other = Attachment {
            name: "copy.png".into(),
            ..file("a")
        };
        assert!(start(&mut all, &file("a"), 1));
        assert!(start(&mut all, &other, 2));
        assert_eq!(all.len(), 2);
        finish(&mut all, 2, State::Saved);
        assert_eq!(all[0].state, State::Downloading(0));
        assert_eq!(all[1].state, State::Saved);
    }

    /// Four going on: the one that ends keeps its card, failed or saved, and so do failed ones
    /// later; a saved one goes when a newer card needs the room (#77).
    #[test]
    fn a_card_that_just_ended_and_failed_ones_stay() {
        let mut all = vec![];
        for (n, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
            assert!(start(&mut all, &file(id), n as u64 + 1));
        }
        finish(&mut all, 2, State::Failed("x".into()));
        assert_eq!(ids(&all), ["a", "b", "c", "d"]);
        finish(&mut all, 1, State::Saved);
        assert_eq!(ids(&all), ["a", "b", "c", "d"]);
        finish(&mut all, 3, State::Saved);
        // The oldest saved one goes, not the one that has just ended nor the failed one.
        assert_eq!(ids(&all), ["b", "c", "d"]);
        finish(&mut all, 4, State::Saved);
        assert_eq!(ids(&all), ["b", "c", "d"]);
    }

    #[test]
    fn the_kind_is_the_extension_in_capitals() {
        assert_eq!(kind_label("555.png"), "PNG");
        assert_eq!(kind_label("Отчёт.final.pdf"), "PDF");
    }

    #[test]
    fn trimming_drops_the_oldest_saved_cards_only() {
        let mut all = vec![
            card("a", 1, State::Downloading(1)),
            card("b", 2, State::Saved),
            card("c", 3, State::Failed("x".into())),
            card("d", 4, State::Saved),
            card("e", 5, State::Saved),
        ];
        trim(&mut all, 5);
        assert_eq!(ids(&all), ["a", "c", "e"]);
    }

    #[test]
    fn share_is_held_between_none_and_whole() {
        assert_eq!(share(5, 10), Some(0.5));
        assert_eq!(share(20, 10), Some(1.0));
        assert_eq!(share(5, 0), None);
    }
}
