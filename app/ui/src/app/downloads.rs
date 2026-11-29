//! Downloads, as in Slack: "Download" on an attachment puts a card at the bottom right with a
//! progress bar; once the file is saved, the card shows its kind and "Show in folder". Nothing
//! opens by itself. A file already downloading is not downloaded a second time: closing its card
//! only hides it until the download ends, and another click shows it again.

use leptos::prelude::*;
use leptos::task::spawn_local;
use mostik_core::Attachment;

use crate::i18n::tr;
use crate::icons::{I, Icon};
use crate::{bridge, ops};

use super::file_kind::FileIcon;
use super::state::{Ctx, ctx};

/// The most cards at once: a new one pushes the oldest finished one out.
const MAX_CARDS: usize = 3;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// How many bytes have come.
    Downloading(u64),
    Saved,
    Failed(String),
}

/// A download and its card: the attachment being downloaded or saved, and how it went. A download
/// keeps its entry until it ends, its card closed or not, so it is never started twice and its end
/// never lands on another card.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub file_id: String,
    pub name: String,
    /// The size the message gave; 0 when unknown (the bar then only moves).
    pub size: u64,
    pub state: State,
    /// The card was closed while the file was downloading.
    pub hidden: bool,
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

/// Downloads attachment `file` to "Downloads" with a card for it.
pub(super) fn save(c: Ctx, file: &Attachment) {
    let mut new = false;
    c.downloads.update(|all| new = start(all, file));
    if !new {
        return;
    }
    let (id, name) = (file.file_id.clone(), file.name.clone());
    spawn_local(async move {
        let state = match bridge::save_file(&id, &name).await {
            Ok(_) => State::Saved,
            Err(e) => State::Failed(ops::in_own_words(&e)),
        };
        c.downloads.update(|all| finish(all, &id, &name, state));
    });
}

/// A card for `file` in `all`; true when its download is to start. One already downloading only
/// shows its card again.
fn start(all: &mut Vec<Download>, file: &Attachment) -> bool {
    if let Some(d) = all.iter_mut().find(|d| d.is(&file.file_id, &file.name) && d.running()) {
        d.hidden = false;
        return false;
    }
    all.retain(|d| !d.is(&file.file_id, &file.name));
    all.push(Download {
        file_id: file.file_id.clone(),
        name: file.name.clone(),
        size: file.size,
        state: State::Downloading(0),
        hidden: false,
    });
    trim(all);
    true
}

/// The download of `id` named `name` has ended in `state`: a closed card goes, an open one shows how
/// it went.
fn finish(all: &mut Vec<Download>, id: &str, name: &str, state: State) {
    let Some(i) = all.iter().position(|d| d.is(id, name) && d.running()) else {
        return;
    };
    if all[i].hidden {
        all.remove(i);
    } else {
        all[i].state = state;
    }
    trim(all);
}

/// × on the card of `id` named `name`: a finished one goes, a running one hides until its download
/// ends.
fn dismiss(all: &mut Vec<Download>, id: &str, name: &str) {
    if let Some(i) = all.iter().position(|d| d.is(id, name)) {
        if all[i].running() {
            all[i].hidden = true;
        } else {
            all.remove(i);
        }
    }
}

/// `mostik://download`: how far a download has got.
pub fn progress(c: Ctx, p: bridge::DownloadProgress) {
    c.downloads.update(|all| {
        if let Some(d) = all.iter_mut().find(|d| d.is(&p.file_id, &p.name))
            && d.running()
        {
            d.state = State::Downloading(p.got);
        }
    });
}

/// Leaves at most [`MAX_CARDS`] cards shown, dropping the oldest finished ones first; a download in
/// progress keeps its card, so there may be more for a while, until downloads end.
fn trim(all: &mut Vec<Download>) {
    while all.iter().filter(|d| !d.hidden).count() > MAX_CARDS {
        let Some(i) = all.iter().position(|d| !d.running()) else {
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
                .filter(|d| !d.hidden)
                .map(|d| (d.file_id.clone(), d.name.clone()))
                .collect::<Vec<_>>()
        })
    };
    view! {
        <div class="downloads">
            <For each=keys key=|k| k.clone() let:k>
                <Card id=k.0 name=k.1/>
            </For>
        </div>
    }
}

/// The card of attachment `id` named `name`.
#[component]
fn Card(id: String, name: String) -> impl IntoView {
    let c = ctx();
    let card = {
        let (id, name) = (id.clone(), name.clone());
        Memo::new(move |_| c.downloads.with(|all| all.iter().find(|d| d.is(&id, &name)).cloned()))
    };
    let state = move || card.with(|d| d.as_ref().map(|d| d.state.clone()));
    let close = {
        let (id, name) = (id.clone(), name.clone());
        move |_| c.downloads.update(|all| dismiss(all, &id, &name))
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
                Some(k) => ("dl-fill", format!("width:{:.1}%", k * 100.0)),
                None => ("dl-fill moving", String::new()),
            };
            view! {
                <div class="dl-bar" role="progressbar" aria-label=tr().downloading>
                    <div class=class style=width></div>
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
        Some(State::Failed(why)) => view! {
            <div class="dl-failed" title=why>{tr().err_download}</div>
        }
        .into_any(),
        None => ().into_any(),
    };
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
            <button class="icon-btn dl-close" title=tr().close aria-label=tr().close on:click=close>
                <Icon icon=I::X size=16/>
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, state: State) -> Download {
        Download {
            file_id: id.to_owned(),
            name: format!("{id}.png"),
            size: 10,
            state,
            hidden: false,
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
        }
    }

    fn shown(all: &[Download]) -> Vec<&str> {
        all.iter().filter(|d| !d.hidden).map(|d| d.file_id.as_str()).collect()
    }

    #[test]
    fn a_closed_running_download_is_not_started_again_and_its_end_drops_it() {
        let mut all = vec![];
        assert!(start(&mut all, &file("a")));
        dismiss(&mut all, "a", "a.png");
        assert!(shown(&all).is_empty());
        // Another click shows the card of the running download instead of a second one.
        assert!(!start(&mut all, &file("a")));
        assert_eq!(shown(&all), ["a"]);
        dismiss(&mut all, "a", "a.png");
        finish(&mut all, "a", "a.png", State::Saved);
        assert!(all.is_empty());
    }

    #[test]
    fn a_finished_card_goes_and_a_new_click_downloads_again() {
        let mut all = vec![];
        assert!(start(&mut all, &file("a")));
        finish(&mut all, "a", "a.png", State::Saved);
        assert_eq!(all[0].state, State::Saved);
        assert!(start(&mut all, &file("a")));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].state, State::Downloading(0));
        // The end of the earlier download was already in; a late one finds nothing running to end.
        dismiss(&mut all, "a", "a.png");
        assert!(all[0].hidden);
    }

    #[test]
    fn one_file_under_two_names_is_two_downloads() {
        let mut all = vec![];
        let other = Attachment {
            name: "copy.png".into(),
            ..file("a")
        };
        assert!(start(&mut all, &file("a")));
        assert!(start(&mut all, &other));
        assert_eq!(all.len(), 2);
        finish(&mut all, "a", "copy.png", State::Saved);
        assert_eq!(all[0].state, State::Downloading(0));
        assert_eq!(all[1].state, State::Saved);
    }

    #[test]
    fn cards_over_the_limit_go_once_their_downloads_end() {
        let mut all = vec![];
        for id in ["a", "b", "c", "d"] {
            assert!(start(&mut all, &file(id)));
        }
        assert_eq!(shown(&all).len(), 4);
        for id in ["a", "b", "c", "d"] {
            finish(&mut all, id, &format!("{id}.png"), State::Saved);
        }
        assert_eq!(shown(&all), ["b", "c", "d"]);
    }

    #[test]
    fn the_kind_is_the_extension_in_capitals() {
        assert_eq!(kind_label("555.png"), "PNG");
        assert_eq!(kind_label("Отчёт.final.pdf"), "PDF");
    }

    #[test]
    fn trimming_drops_the_oldest_finished_cards_and_keeps_downloads() {
        let mut all = vec![
            card("a", State::Downloading(1)),
            card("b", State::Saved),
            card("c", State::Failed("x".into())),
            card("d", State::Downloading(0)),
        ];
        trim(&mut all);
        let ids: Vec<_> = all.iter().map(|d| d.file_id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "d"]);
    }

    #[test]
    fn share_is_held_between_none_and_whole() {
        assert_eq!(share(5, 10), Some(0.5));
        assert_eq!(share(20, 10), Some(1.0));
        assert_eq!(share(5, 0), None);
    }
}
