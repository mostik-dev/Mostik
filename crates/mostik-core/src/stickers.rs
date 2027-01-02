//! Sticker identifiers and account settings. The pictures stay on the public file host.

use crate::Sticker;
use serde::{Deserialize, Serialize};

pub const BATCH: usize = 16;

pub fn valid_pack_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256 && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl Sticker {
    /// An older message can display without a pack, but cannot be sent that way.
    pub fn sendable(&self) -> bool {
        valid_pack_id(&self.set_id) && self.url("small").is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerItem {
    pub id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerPack {
    pub id: String,
    pub title: String,
    pub description: String,
    pub cover: Option<String>,
    pub stickers: Vec<StickerItem>,
}

impl StickerPack {
    pub fn sticker(&self, id: &str) -> Sticker {
        Sticker {
            id: id.into(),
            set_id: self.id.clone(),
        }
    }

    pub fn thumbnail(&self) -> Option<Sticker> {
        self.cover
            .as_deref()
            .or_else(|| self.stickers.first().map(|s| s.id.as_str()))
            .map(|id| self.sticker(id))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerList {
    pub ids: Vec<String>,
    pub version: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerSettings {
    /// Only a versioned list can be edited, including an explicitly empty one.
    pub list: Option<StickerList>,
    /// A successful read confirmed the account has no such setting.
    #[serde(default)]
    pub list_absent: bool,
    pub override_ids: Option<Vec<String>>,
    pub disabled: bool,
    pub hide_recent: bool,
}

impl StickerSettings {
    pub fn ids(&self) -> Option<&[String]> {
        self.override_ids
            .as_deref()
            .or_else(|| self.list.as_ref().map(|l| l.ids.as_slice()))
            .or_else(|| self.list_absent.then_some(&[]))
    }

    /// A read without the setting cannot supersede a versioned update.
    pub fn accept_read(&mut self, list: Option<StickerList>) -> bool {
        if let Some(list) = list {
            return self.accept(list);
        }
        if self.list.is_some() || self.list_absent {
            return false;
        }
        self.list_absent = true;
        true
    }

    /// The initial snapshot, a refresh and StateSync can arrive in any order.
    pub fn accept(&mut self, list: StickerList) -> bool {
        if self.list.as_ref().is_some_and(|old| old.version >= list.version) {
            return false;
        }
        self.list_absent = false;
        self.list = Some(list);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_setting_has_no_editable_list_and_never_replaces_a_push() {
        let mut settings = StickerSettings::default();
        assert!(settings.accept_read(None));
        assert!(settings.list.is_none());
        assert_eq!(settings.ids(), Some([].as_slice()));
        assert!(settings.accept(StickerList {
            version: 0,
            ids: vec!["a".into()]
        }));
        assert!(!settings.accept_read(None));
        assert!(!settings.list_absent);
        assert_eq!(settings.ids().unwrap(), ["a"]);
    }

    #[test]
    fn empty_is_known_and_old_lists_cannot_resurrect_a_removed_pack() {
        let mut settings = StickerSettings::default();
        assert_eq!(settings.ids(), None);
        assert!(settings.accept(StickerList {
            ids: vec![],
            version: 7
        }));
        assert!(!settings.accept(StickerList {
            ids: vec!["old".into()],
            version: 6
        }));
        assert_eq!(settings.ids(), Some([].as_slice()));
        settings.override_ids = Some(vec!["forced".into()]);
        assert_eq!(settings.ids().unwrap(), ["forced"]);
    }
}
