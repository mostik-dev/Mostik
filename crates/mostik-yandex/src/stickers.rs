//! Telemost web 3.12.6 reads the ordered ids from a synced setting and resolves
//! them on the public file host. Never write back a partially parsed setting.

use mostik_core::{
    Sticker,
    stickers::{StickerItem, StickerList, StickerPack, valid_pack_id},
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use crate::convert::MAX_SAFE_INTEGER;

pub const BUCKET: &str = "sticker_packs";

pub(crate) fn ids<'a>(input: impl IntoIterator<Item = &'a str>) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    input
        .into_iter()
        .filter(|id| seen.insert(*id))
        .map(|id| valid_pack_id(id).then(|| id.to_owned()))
        .collect()
}

fn pack_ids(value: &Value) -> Option<Vec<String>> {
    let raw = value["sticker_packs"].as_array()?;
    ids(raw.iter().map(|v| v.as_str().unwrap_or_default()))
}

/// Write only a real membership change to a complete, versioned setting.
pub fn edit_sticker_list(value: &mut Value, version: Option<u64>, id: &str, add: bool) -> bool {
    if version.is_none_or(|v| v > MAX_SAFE_INTEGER) || !valid_pack_id(id) {
        return false;
    }
    let Some(mut ids) = pack_ids(value) else {
        return false;
    };
    if ids.iter().any(|x| x == id) == add {
        return false;
    }
    if add {
        ids.push(id.into());
    } else {
        ids.retain(|x| x != id);
    }
    value["sticker_packs"] = json!(ids);
    true
}

/// Web 3.12.6 uses no packs when the setting is absent and requires it to add a pack.
/// A malformed response tells us nothing about the account.
pub fn from_buckets(buckets: &Value) -> Result<Option<StickerList>, &'static str> {
    if buckets.get("status").is_some_and(|s| s != "ok") {
        return Err("failed bucket request");
    }
    if let Some(bucket) = crate::convert::bucket(buckets, BUCKET) {
        return list(bucket).map(Some).ok_or("invalid sticker list");
    }
    if buckets["status"] == "ok"
        && buckets["data"]["buckets"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["bucket_name"].is_string()))
    {
        return Ok(None);
    }
    Err("invalid bucket response")
}

pub(crate) fn list(bucket: &Value) -> Option<StickerList> {
    Some(StickerList {
        ids: pack_ids(&bucket["bucket_value"])?,
        version: bucket["version"].as_u64().filter(|v| *v <= MAX_SAFE_INTEGER)?,
    })
}

pub(crate) fn catalogue(data: &Value, requested: &[String]) -> Option<Vec<StickerPack>> {
    if data.get("status").is_some_and(|s| s != "ok") {
        return None;
    }
    let mut found = HashMap::new();
    let packs = data["data"].as_array()?;
    for pack in packs {
        let Some(id) = pack["id"].as_str().filter(|id| requested.iter().any(|p| p == id)) else {
            continue;
        };
        let image = |v: &Value| {
            let item = Sticker {
                id: v.as_str()?.into(),
                set_id: id.into(),
            };
            item.sendable().then_some(item.id)
        };
        let mut seen = HashSet::new();
        let stickers: Vec<_> = pack["stickers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let id = image(&s["id"])?;
                seen.insert(id.clone()).then(|| StickerItem {
                    id,
                    text: s["text"].as_str().unwrap_or_default().into(),
                })
            })
            .collect();
        if stickers.is_empty() {
            continue;
        }
        found.entry(id).or_insert_with(|| StickerPack {
            id: id.into(),
            title: pack["title"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(id)
                .into(),
            description: pack["description"].as_str().unwrap_or_default().into(),
            cover: image(&pack["cover"]),
            stickers,
        });
    }
    // An empty array can mean a deleted pack. A wholly unreadable reply should be retried.
    if !packs.is_empty() && found.is_empty() {
        return None;
    }
    Some(requested.iter().filter_map(|id| found.remove(id.as_str())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_malformed_or_empty() {
        for value in [
            json!({}),
            json!({"sticker_packs":["a",null]}),
            json!({"sticker_packs":[" "]}),
        ] {
            assert!(pack_ids(&value).is_none());
        }
        assert!(pack_ids(&json!({"sticker_packs":[]})).unwrap().is_empty());
        assert_eq!(pack_ids(&json!({"sticker_packs":["b","a","b"]})).unwrap(), ["b", "a"]);
        assert!(list(&json!({"bucket_value":{"sticker_packs":[]}})).is_none());
    }

    #[test]
    fn only_a_complete_response_can_confirm_that_the_setting_is_absent() {
        let mut reply = json!({"status":"ok","data":{"buckets":[{"bucket_name":"folders"}]}});
        assert_eq!(from_buckets(&reply), Ok(None));
        reply["status"] = json!("error");
        assert!(from_buckets(&reply).is_err());
        reply["data"]["buckets"] =
            json!([{"bucket_name":"sticker_packs","version":4,"bucket_value":{"sticker_packs":[]}}]);
        assert!(from_buckets(&reply).is_err());
        reply["status"] = json!("ok");
        assert_eq!(from_buckets(&reply).unwrap().unwrap().version, 4);
        assert!(from_buckets(&json!({"status":"ok"})).is_err());
        for bad in [
            json!({}),
            json!({"bucket_name":"sticker_packs","version":4,"bucket_value":{}}),
        ] {
            assert!(from_buckets(&json!({"status":"ok","data":{"buckets":[bad]}})).is_err());
        }
    }

    #[test]
    fn sticker_membership_preserves_unrelated_changes_and_requires_a_complete_base() {
        let mut value = json!({"other":42,"sticker_packs":["a","b"]});
        assert!(!edit_sticker_list(&mut value, None, "b", false));
        assert!(edit_sticker_list(&mut value, Some(8), "c", true));
        assert!(!edit_sticker_list(&mut value, Some(9), "c", true));
        assert!(edit_sticker_list(&mut value, Some(9), "b", false));
        assert_eq!(value, json!({"other":42,"sticker_packs":["a","c"]}));
        for mut bad in [json!({}), json!({"sticker_packs":["a",3]})] {
            let before = bad.clone();
            assert!(!edit_sticker_list(&mut bad, Some(1), "b", true));
            assert_eq!(bad, before);
        }
    }

    #[test]
    fn valid_items_survive_a_partial_catalogue_in_account_order() {
        let reply = json!({"status":"ok","data":[
            {"id":"a","cover":"../x","stickers":[{"id":"bad?"},{"id":"a/1","text":"🐾"},{"id":"a/1"}]},
            {"id":"b","stickers":null},
            {"id":"c","title":"C","cover":"c/icon","stickers":[{"id":"c/2"}]},
            {"id":"other","stickers":[{"id":"ok"}]}
        ]});
        let got = catalogue(&reply, &["c".into(), "a".into(), "b".into()]).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].thumbnail().unwrap().id, "c/icon");
        assert_eq!(got[1].thumbnail().unwrap().id, "a/1");
        assert_eq!(got[1].stickers.len(), 1);
        assert_eq!(got[1].stickers[0].text, "🐾");
        assert!(catalogue(&json!({"status":"error","data":[]}), &[]).is_none());
        let ids = ["gone".into()];
        assert_eq!(catalogue(&json!({"status":"ok","data":[]}), &ids), Some(vec![]));
        assert!(catalogue(&json!({"status":"ok","data":[{"id":"gone","stickers":null}]}), &ids).is_none());
    }
}
