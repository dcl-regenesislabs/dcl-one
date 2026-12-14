//! Where a scene's `localStorage` is kept on native: one JSON file, in the folder the scene's
//! storage has in the app's local data (`LocalStorage/<digest of its storage root>`), which
//! is the folder the engine removes when it is asked to clear a scene's storage.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine};
use bevy::log::warn;
use dcl_js::local_storage::LocalStorage;
use multihash_codetable::MultihashDigest;

const FILE: &str = "local_storage.json";

/// The scene's store, read from its file and saved to it at each change. Where the app has
/// nowhere to keep a file, the store lasts as long as the scene does.
pub(crate) fn of_scene(storage_root: &str) -> LocalStorage {
    let Some(directories) = platform::project_directories() else {
        return LocalStorage::new(None, |_| {});
    };
    let digest = multihash_codetable::Code::Sha2_256.digest(storage_root.as_bytes());
    in_folder(
        directories
            .data_local_dir()
            .join("LocalStorage")
            .join(BASE64_URL_SAFE_NO_PAD.encode(digest.digest())),
    )
}

fn in_folder(folder: PathBuf) -> LocalStorage {
    let file = folder.join(FILE);
    let stored = fs::read_to_string(&file).ok();
    LocalStorage::new(stored.as_deref(), move |text| {
        if let Err(error) = write(&file, text) {
            warn!("a scene's localStorage was not saved to {file:?}: {error}");
        }
    })
}

/// Whole or not at all: written beside the file, then put in its place.
fn write(file: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let beside = file.with_extension("json.new");
    fs::write(&beside, text)?;
    fs::rename(beside, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_scene_stored_is_there_for_the_next() {
        let folder = std::env::temp_dir().join(format!("dcl-local-storage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);

        let mut first = in_folder(folder.clone());
        assert_eq!(first.get("0xa", "key"), None);
        assert!(first.set("0xa", "key", "value"));
        assert!(first.set("0xa", "gone", "soon"));
        first.remove("0xa", "gone");

        let second = in_folder(folder.clone());
        assert_eq!(second.get("0xa", "key"), Some("value"));
        assert_eq!(second.keys("0xa").collect::<Vec<_>>(), ["key"]);
        // nothing is left beside the file
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);

        fs::remove_dir_all(&folder).unwrap();
    }
}
