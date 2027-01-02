//! Sticker metadata lives only for this account session. Pictures load in the web view.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use leptos::{prelude::*, task::spawn_local};
use mostik_core::{
    Snapshot, Sticker, Timestamp,
    stickers::{BATCH, StickerPack},
};

use super::{now_mcs, session::session};
use crate::{
    app::{Ctx, drafts::DraftKey},
    bridge, storage,
};

const HOUR: Timestamp = 3_600_000_000;
const RECENT: &str = "mostik.recent_stickers";
pub const ACTIVE: &str = "mostik.sticker_tab";

pub fn allowed(s: &Snapshot, key: &DraftKey) -> bool {
    !s.stickers.disabled
        && !matches!(key, DraftKey::Edit(..))
        && s.chat(key.chat())
            .is_some_and(|chat| chat.can_send_stickers(matches!(key, DraftKey::Thread(..))))
}

pub fn recent(c: Ctx) -> Vec<Sticker> {
    if c.snap.with_untracked(|s| s.stickers.hide_recent) {
        return vec![];
    }
    storage::load::<Vec<Sticker>>(RECENT)
        .unwrap_or_default()
        .into_iter()
        .filter(Sticker::sendable)
        .take(20)
        .collect()
}

/// Only a confirmation (command answer, echo or history) counts as a use.
pub fn remember(c: Ctx, item: Sticker) {
    if c.snap.with_untracked(|s| s.stickers.hide_recent) {
        return;
    }
    let mut items = recent(c);
    items.retain(|s| s.id != item.id);
    items.insert(0, item);
    items.truncate(20);
    storage::save(RECENT, &items);
}

#[derive(Default)]
pub struct Catalog {
    packs: HashMap<String, CachedPack>,
    pending: HashSet<String>,
    reading_list: bool,
}

struct CachedPack {
    loaded: Timestamp,
    /// A successful catalogue response can omit a pack, e.g. after its author deletes it.
    pack: Option<Arc<StickerPack>>,
}

impl Catalog {
    pub fn get(&self, id: &str) -> Option<&Arc<StickerPack>> {
        self.packs.get(id)?.pack.as_ref()
    }

    pub fn suggestions(&self, ids: &[String], glyph: &str) -> Vec<Sticker> {
        ids.iter()
            .filter_map(|id| self.get(id))
            .flat_map(|p| p.stickers.iter().filter(|s| s.text == glyph).map(|s| p.sticker(&s.id)))
            .take(12)
            .collect()
    }

    pub fn loading(&self, ids: Option<&[String]>) -> bool {
        ids.map_or(self.reading_list, |ids| ids.iter().any(|id| self.pending.contains(id)))
    }

    pub fn pending_pack(&self, id: &str) -> bool {
        self.pending.contains(id)
    }

    pub fn needs_retry(&self, ids: &[String]) -> bool {
        ids.iter()
            .any(|id| !self.packs.contains_key(id) && !self.pending.contains(id))
    }

    fn claim(&mut self, ids: &[String], now: Timestamp) -> Vec<String> {
        self.packs.retain(|_, item| now.saturating_sub(item.loaded) < HOUR);
        ids.iter()
            .filter(|id| !self.packs.contains_key(*id) && self.pending.insert((*id).clone()))
            .cloned()
            .collect()
    }

    pub(crate) fn finish(&mut self, batch: &[String], result: Result<Vec<StickerPack>, String>, now: Timestamp) {
        for id in batch {
            self.pending.remove(id);
            if result.is_ok() {
                self.packs.insert(
                    id.clone(),
                    CachedPack {
                        loaded: now,
                        pack: None,
                    },
                );
            }
        }
        if let Ok(packs) = result {
            for pack in packs {
                if let Some(item) = self.packs.get_mut(&pack.id) {
                    item.pack = Some(Arc::new(pack));
                }
            }
        }
    }
}

/// Opening a picker, a received pack or emoji suggestions can race. Each id has one request.
pub fn load(c: Ctx, ids: Option<Vec<String>>) {
    let era = session();
    let cache = c.sticker_catalog;
    let Some(ids) = ids else {
        if !c.live || cache.with_untracked(|cat| cat.reading_list) {
            return;
        }
        cache.update(|cat| cat.reading_list = true);
        spawn_local(async move {
            let result = bridge::get_sticker_list().await;
            if session() != era {
                return;
            }
            if let Ok(list) = result {
                c.snap.maybe_update(|s| s.stickers.accept_read(list));
            }
            cache.update(|cat| cat.reading_list = false);
        });
        return;
    };
    let wanted = cache.try_update(|cat| cat.claim(&ids, now_mcs())).unwrap_or_default();
    if wanted.is_empty() {
        return;
    }
    spawn_local(async move {
        for batch in wanted.chunks(BATCH) {
            if session() != era {
                return;
            }
            let result = if c.live {
                bridge::sticker_packs(batch.to_vec()).await
            } else {
                Ok(batch.iter().filter_map(|id| demo_pack(id)).collect())
            };
            if session() != era {
                return;
            }
            cache.update(|cat| cat.finish(batch, result, now_mcs()));
        }
    });
}

pub fn membership(c: Ctx, id: String, add: bool, busy: RwSignal<bool>, failed: RwSignal<bool>) {
    if busy.get_untracked() {
        return;
    }
    busy.set(true);
    failed.set(false);
    let era = session();
    spawn_local(async move {
        let result = if c.live {
            bridge::set_sticker_pack(id, add).await
        } else {
            c.snap
                .with_untracked(|s| s.stickers.list.clone())
                .ok_or_else(String::new)
                .map(|mut list| {
                    list.version += 1;
                    list.ids.retain(|x| *x != id);
                    if add {
                        list.ids.push(id);
                    }
                    list
                })
        };
        if session() != era {
            return;
        }
        match result {
            Ok(list) => {
                c.snap.maybe_update(|s| s.stickers.accept(list));
            }
            Err(_) => {
                failed.try_set(true);
            }
        }
        busy.try_set(false);
    });
}

#[cfg(not(feature = "demo"))]
pub fn demo_pack(_: &str) -> Option<StickerPack> {
    None
}

#[cfg(feature = "demo")]
pub fn demo_pack(id: &str) -> Option<StickerPack> {
    let (title, glyphs) = match id {
        "demo" => ("Meow", "🐱 😸 😻 😼 😹 😿 🙀 😺 😽 😾 🐈 🐾"),
        "garden" => ("Botanica", "🌻 🌷 🍀 🌺 🌱 🐝 🌿 🦋 🍄 🌵 🍓 🌸 🌲 🌼 🍁 🍋"),
        "space" => ("Cosmos", "🚀 🪐 🌙 🌍 ⭐ 🌞 🌛 🛸 💫 ☄️ 👽 🌠"),
        _ => return None,
    };
    Some(StickerPack {
        id: id.into(),
        title: title.into(),
        cover: None,
        description: String::new(),
        stickers: glyphs
            .split_whitespace()
            .enumerate()
            .map(|(i, text)| mostik_core::stickers::StickerItem {
                id: format!("{id}/sticker{}", i + 1),
                text: text.into(),
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack(id: &str, glyphs: &[&str]) -> StickerPack {
        StickerPack {
            id: id.into(),
            title: id.into(),
            description: String::new(),
            cover: None,
            stickers: glyphs
                .iter()
                .enumerate()
                .map(|(i, text)| mostik_core::stickers::StickerItem {
                    id: format!("{id}/{i}"),
                    text: (*text).into(),
                })
                .collect(),
        }
    }

    #[test]
    fn suggestions_match_exactly_in_account_order_up_to_twelve() {
        let mut cat = Catalog::default();
        let a = pack("a", &["🐱"; 12]);
        let b = pack("b", &["🐱🐱", "🐱", "🐾", "🐱"]);
        let packs = vec![a.clone(), b.clone(), pack("preview", &["🐱"])];
        cat.finish(&["a".into(), "b".into(), "preview".into()], Ok(packs), 1);
        let ids = ["b".into(), "unloaded".into(), "a".into()];
        assert!(cat.suggestions(&ids, "🐶").is_empty());
        assert_eq!(cat.suggestions(&ids, "🐾"), [b.sticker("b/2")]);
        let hits = cat.suggestions(&ids, "🐱");
        assert_eq!(hits.len(), 12);
        assert_eq!(hits[..3], [b.sticker("b/1"), b.sticker("b/3"), a.sticker("a/0")]);
        assert_eq!(hits[11], a.sticker("a/9"));
        assert!(cat.suggestions(&ids[1..2], "🐱").is_empty());
    }

    #[test]
    fn sticker_rights_are_checked_separately_for_chat_and_thread() {
        use mostik_core::{ChatId, MyRole};
        let mut s = mostik_core::mock::demo(0);
        let id = ChatId("dev".into());
        let chat = DraftKey::Chat(id.clone());
        let thread = DraftKey::Thread(id.clone(), 5);
        assert!(allowed(&s, &chat));
        assert!(!allowed(&s, &DraftKey::Edit(id.clone(), 5)));
        let index = s.chats.iter().position(|ch| ch.id == id).unwrap();
        for (rights, chat_ok, thread_ok) in [
            (vec!["write", "write_to_thread"], false, false),
            (vec!["send_stickers", "write_to_thread"], false, true),
            (vec!["send_stickers", "write"], true, false),
        ] {
            s.chats[index].role = Some(MyRole {
                rights: MyRole::rights_of(rights),
                admin: false,
                version: 1,
            });
            assert_eq!(allowed(&s, &chat), chat_ok);
            assert_eq!(allowed(&s, &thread), thread_ok);
        }
        s.stickers.disabled = true;
        assert!(!allowed(&s, &chat));
    }

    #[test]
    fn omitted_packs_expire_with_the_catalogue_but_failed_requests_can_retry_now() {
        let mut cat = Catalog::default();
        let ids = ["a".into(), "gone".into()];
        assert_eq!(cat.claim(&ids, 0), ids);
        cat.finish(&ids, Err("offline".into()), 1);
        assert!(cat.needs_retry(&ids));
        assert_eq!(cat.claim(&ids, 2), ids);
        cat.finish(&ids, Ok(vec![pack("a", &["🐱"])]), 3);
        assert!(cat.get("a").is_some());
        assert!(cat.get("gone").is_none());
        assert!(!cat.needs_retry(&ids));
        assert!(cat.claim(&ids, HOUR).is_empty());
        assert_eq!(cat.claim(&ids, HOUR + 3), ids);
    }

    #[test]
    fn concurrent_pickers_reserve_each_id_once_and_refresh_after_an_hour() {
        let mut cat = Catalog::default();
        let ids = ["a".to_owned(), "a".to_owned(), "b".to_owned()];
        assert_eq!(cat.claim(&ids, 1), ["a", "b"]);
        assert!(cat.claim(&ids, 2).is_empty());
        cat.finish(&ids[..1], Ok(vec![pack("a", &["🐱"])]), 2);
        cat.finish(&ids[2..], Err("offline".into()), 2);
        assert_eq!(cat.claim(&ids, HOUR), ["b"]);
        assert_eq!(cat.claim(&ids, HOUR + 2), ["a"]);
    }
    #[test]
    fn recent_keeps_twenty_original_packs_and_respects_the_account() {
        let c = super::super::test_ctx();
        storage::forget_account();
        for n in 0..22 {
            remember(
                c,
                Sticker {
                    id: n.to_string(),
                    set_id: "a".into(),
                },
            );
        }
        remember(
            c,
            Sticker {
                id: "19".into(),
                set_id: "b".into(),
            },
        );
        let items = recent(c);
        assert_eq!(items.len(), 20);
        assert_eq!(items[0].set_id, "b");
        assert_eq!(items[1].id, "21");
        assert_eq!(items.iter().filter(|s| s.id == "19").count(), 1);
        c.snap.update(|s| s.stickers.hide_recent = true);
        assert!(recent(c).is_empty());
        storage::forget_account();
        c.snap.update(|s| s.stickers.hide_recent = false);
        assert!(recent(c).is_empty());
    }
}
