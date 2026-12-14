//! `localStorage` for a scene whose runtime has none of its own (a scene in the interpreter
//! guest). What the scene stores is kept here, in the scene's state and out of the scene's
//! reach, by the player it is stored for; the host says where it is read from and saved to,
//! and the `LocalStorage` service's methods go through it.

use std::collections::BTreeMap;

/// The most a scene's store holds: the bytes of every key and value in it, whoever's.
pub const QUOTA: usize = 10 * 1024 * 1024;

/// A scene's store. A key is kept as `<player address>:<key>`, so one player's entries are not
/// another's, and the whole of it is one JSON object, which is what a host is handed to save
/// after each change.
pub struct LocalStorage {
    entries: BTreeMap<String, String>,
    size: usize,
    save: Box<dyn FnMut(&str)>,
}

impl LocalStorage {
    /// `stored` is what `save` was last handed, where it was handed anything. Text that is not
    /// a store is taken for none.
    pub fn new(stored: Option<&str>, save: impl FnMut(&str) + 'static) -> Self {
        let entries: BTreeMap<String, String> = stored
            .and_then(|stored| serde_json::from_str(stored).ok())
            .unwrap_or_default();
        let size = entries
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum();
        Self {
            entries,
            size,
            save: Box::new(save),
        }
    }

    /// The player's keys, in the order `key` counts them in.
    pub fn keys<'a>(&'a self, address: &str) -> impl Iterator<Item = &'a str> + 'a {
        let prefix = format!("{address}:");
        let from = prefix.len();
        self.entries
            .range(prefix.clone()..)
            .take_while(move |(key, _)| key.starts_with(&prefix))
            .map(move |(key, _)| &key[from..])
    }

    pub fn get(&self, address: &str, key: &str) -> Option<&str> {
        self.entries
            .get(&format!("{address}:{key}"))
            .map(String::as_str)
    }

    /// False, with nothing stored, where the store would hold more than `QUOTA`.
    pub fn set(&mut self, address: &str, key: &str, value: &str) -> bool {
        let key = format!("{address}:{key}");
        let held = self
            .entries
            .get(&key)
            .map_or(0, |held| key.len() + held.len());
        let size = self.size - held + key.len() + value.len();
        if size > QUOTA {
            return false;
        }
        self.size = size;
        self.entries.insert(key, value.to_owned());
        self.saved();
        true
    }

    pub fn remove(&mut self, address: &str, key: &str) {
        let key = format!("{address}:{key}");
        if let Some(held) = self.entries.remove(&key) {
            self.size -= key.len() + held.len();
            self.saved();
        }
    }

    /// Removes the player's entries, and no one else's.
    pub fn clear(&mut self, address: &str) {
        let keys: Vec<String> = self.keys(address).map(str::to_owned).collect();
        for key in &keys {
            let key = format!("{address}:{key}");
            if let Some(held) = self.entries.remove(&key) {
                self.size -= key.len() + held.len();
            }
        }
        if !keys.is_empty() {
            self.saved();
        }
    }

    fn saved(&mut self) {
        // (a map of strings by strings has nothing that fails to be written)
        if let Ok(text) = serde_json::to_string(&self.entries) {
            (self.save)(&text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    fn store(stored: Option<&str>) -> (LocalStorage, Rc<RefCell<Vec<String>>>) {
        let saves = Rc::new(RefCell::new(Vec::new()));
        let kept = saves.clone();
        let store = LocalStorage::new(stored, move |text| kept.borrow_mut().push(text.to_owned()));
        (store, saves)
    }

    #[test]
    fn a_player_has_their_own_entries() {
        let (mut store, saves) = store(None);
        assert!(store.set("0xa", "name", "one"));
        assert!(store.set("0xb", "name", "two"));
        assert!(store.set("0xa", "other", "three"));
        assert_eq!(store.get("0xa", "name"), Some("one"));
        assert_eq!(store.get("0xb", "name"), Some("two"));
        assert_eq!(store.get("0xc", "name"), None);
        assert_eq!(store.keys("0xa").collect::<Vec<_>>(), ["name", "other"]);

        store.clear("0xa");
        assert_eq!(store.keys("0xa").count(), 0);
        assert_eq!(store.get("0xb", "name"), Some("two"));

        // what was saved last is the store a later scene starts with
        let last = saves.borrow().last().cloned().unwrap();
        let (again, _) = self::store(Some(&last));
        assert_eq!(again.get("0xb", "name"), Some("two"));
        assert_eq!(again.get("0xa", "name"), None);
    }

    #[test]
    fn a_change_is_saved_and_nothing_else_is() {
        let (mut store, saves) = store(None);
        store.remove("0xa", "absent");
        store.clear("0xa");
        assert!(saves.borrow().is_empty());
        store.set("0xa", "key", "value");
        store.remove("0xa", "key");
        assert_eq!(saves.borrow().len(), 2);
    }

    #[test]
    fn the_store_holds_no_more_than_its_quota() {
        let (mut store, saves) = store(None);
        let most = "v".repeat(QUOTA - "0xa:key".len());
        assert!(store.set("0xa", "key", &most));
        assert!(!store.set("0xb", "k", ""));
        assert_eq!(store.get("0xb", "k"), None);
        // a value that takes the place of a longer one fits
        assert!(store.set("0xa", "key", "short"));
        assert!(store.set("0xb", "k", ""));
        assert_eq!(saves.borrow().len(), 3);
    }

    #[test]
    fn text_that_is_no_store_is_an_empty_one() {
        let (store, _) = store(Some("not json"));
        assert_eq!(store.keys("0xa").count(), 0);
    }
}
