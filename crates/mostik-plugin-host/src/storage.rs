//! A plugin's private storage: string keys and values with fixed quotas, kept by the app as JSON.

use std::collections::BTreeMap;

use mostik_plugin_api::limits::{MAX_STORAGE_BYTES, MAX_STORAGE_KEY, MAX_STORAGE_KEYS, MAX_STORAGE_VALUE};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStorage {
    values: BTreeMap<String, String>,
}

impl PluginStorage {
    /// The storage from its file; none from an unreadable one, or one over the quotas (written by hand): what
    /// is in it would be lost with the next write.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let storage: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        let fits = storage.values.len() <= MAX_STORAGE_KEYS
            && storage.to_bytes().len() <= MAX_STORAGE_BYTES
            && storage
                .values
                .iter()
                .all(|(k, v)| !k.is_empty() && k.len() <= MAX_STORAGE_KEY && v.len() <= MAX_STORAGE_VALUE);
        fits.then_some(storage)
            .ok_or_else(|| "the storage is over its quotas".into())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }

    /// Sets (`Some`) or removes (`None`) a value, within the quotas: a key of 1 to
    /// [`MAX_STORAGE_KEY`] bytes, a value of at most [`MAX_STORAGE_VALUE`], at most
    /// [`MAX_STORAGE_KEYS`] keys and [`MAX_STORAGE_BYTES`] in all as the file has them (JSON, where
    /// a control character takes six bytes). A refused change changes nothing. Returns whether anything changed.
    pub fn set(&mut self, key: &str, value: Option<&str>) -> Result<bool, String> {
        if key.is_empty() || key.len() > MAX_STORAGE_KEY {
            return Err("bad key".into());
        }
        let Some(value) = value else {
            return Ok(self.values.remove(key).is_some());
        };
        if value.len() > MAX_STORAGE_VALUE {
            return Err(format!("a value is over {MAX_STORAGE_VALUE} bytes"));
        }
        if self.get(key) == Some(value) {
            return Ok(false);
        }
        let mut next = self.values.clone();
        next.insert(key.to_owned(), value.to_owned());
        if next.len() > MAX_STORAGE_KEYS {
            return Err(format!("more than {MAX_STORAGE_KEYS} keys"));
        }
        let next = Self { values: next };
        // The whole file, as `from_bytes` will count it.
        if next.to_bytes().len() > MAX_STORAGE_BYTES {
            return Err(format!("the storage is over {MAX_STORAGE_BYTES} bytes"));
        }
        *self = next;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_stay_within_the_quotas() {
        let mut s = PluginStorage::default();
        assert_eq!(s.set("a", Some("1")), Ok(true));
        assert_eq!(s.set("a", Some("1")), Ok(false));
        assert_eq!(s.set("none", None), Ok(false));
        assert_eq!(s.get("a"), Some("1"));
        assert!(s.set("", Some("1")).is_err());
        assert!(s.set(&"k".repeat(MAX_STORAGE_KEY + 1), Some("1")).is_err());
        assert!(s.set("big", Some(&"v".repeat(MAX_STORAGE_VALUE + 1))).is_err());
        for i in 0..MAX_STORAGE_KEYS - 1 {
            s.set(&format!("k{i}"), Some("")).unwrap();
        }
        assert!(s.set("one-too-many", Some("")).is_err());
        assert_eq!(s.keys().len(), MAX_STORAGE_KEYS);
        s.set("a", None).unwrap();
        assert_eq!(s.get("a"), None);
        let back = PluginStorage::from_bytes(&s.to_bytes());
        assert_eq!(back, Ok(s));
        assert!(PluginStorage::from_bytes(b"junk").is_err());
        let values = BTreeMap::from([("k".to_owned(), "v".repeat(MAX_STORAGE_VALUE + 1))]);
        assert!(PluginStorage::from_bytes(&PluginStorage { values }.to_bytes()).is_err());
    }

    #[test]
    fn the_total_is_bounded() {
        let mut s = PluginStorage::default();
        let value = "v".repeat(MAX_STORAGE_VALUE);
        let fits = MAX_STORAGE_BYTES / (MAX_STORAGE_VALUE + 16);
        for i in 0..fits {
            s.set(&format!("k{i:03}"), Some(&value)).unwrap();
        }
        assert!(s.set("over", Some(&value)).is_err());
        assert!(s.get("over").is_none());
        // Counted as the file has it: a control character takes six bytes there.
        let mut s = PluginStorage::default();
        let zeros = "\0".repeat(MAX_STORAGE_VALUE);
        let mut n = 0;
        while s.set(&format!("z{n}"), Some(&zeros)).is_ok() {
            n += 1;
        }
        assert!(s.to_bytes().len() <= MAX_STORAGE_BYTES);
        assert_eq!(PluginStorage::from_bytes(&s.to_bytes()), Ok(s.clone()));
        // Filled to the last byte the quota allows, it reads back whole.
        let mut s = PluginStorage::default();
        let mut i = 0;
        while s.set(&format!("k{i:03}"), Some(&"v".repeat(MAX_STORAGE_VALUE))).is_ok() {
            i += 1;
        }
        let room = MAX_STORAGE_BYTES - s.to_bytes().len();
        let last = (0..MAX_STORAGE_VALUE)
            .rev()
            .find(|&n| s.clone().set("zz", Some(&"v".repeat(n))).is_ok())
            .unwrap();
        s.set("zz", Some(&"v".repeat(last))).unwrap();
        assert!(room > 0 && s.to_bytes().len() <= MAX_STORAGE_BYTES);
        assert_eq!(PluginStorage::from_bytes(&s.to_bytes()), Ok(s.clone()));
    }
}
