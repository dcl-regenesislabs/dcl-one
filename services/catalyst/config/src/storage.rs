//! Where the blob store's trees and upload scratch live: one argument group that `serve` and
//! every operator command opening the store flatten, so maintenance opens the tree `serve` does.

use std::path::PathBuf;

use clap::Args;

/// `STORAGE_ROOT_FOLDER` and the directories that override its layout one by one.
///
/// Unset, every directory sits where it always has: `<root>/contents`, `<root>/item-files` and
/// the upload scratch root `<root>/tmp`. Each `_DIR` setting names one of them elsewhere and
/// leaves the others under the root. Nothing is moved, probed or migrated: pointing a setting at
/// a new directory opens that directory as it is.
#[derive(Args, Clone, Debug)]
pub struct StorageConfig {
    #[arg(
        long,
        env = "STORAGE_ROOT_FOLDER",
        default_value = "/var/lib/catalyst/content"
    )]
    pub storage_root_folder: String,

    /// The content tree (`<shard>/<cid>`) in place of `<STORAGE_ROOT_FOLDER>/contents`;
    /// absolute. A gateway serving `/contents` must alias the same directory.
    #[arg(long, env = "STORAGE_CONTENT_DIR", value_parser = absolute_dir)]
    pub storage_content_dir: Option<PathBuf>,

    /// The private item-files tree in place of `<STORAGE_ROOT_FOLDER>/item-files`; absolute,
    /// apart from the content tree.
    #[arg(long, env = "STORAGE_ITEM_FILES_DIR", value_parser = absolute_dir)]
    pub storage_item_files_dir: Option<PathBuf>,

    /// The restricted player-report evidence tree (`<shard>/<cid>`); absolute, apart from every
    /// other tree, and never aliased by a gateway. Unset, new evidence goes to the content tree
    /// as before while the content tree is `<STORAGE_ROOT_FOLDER>/contents`, and is refused once
    /// `STORAGE_CONTENT_DIR` moves it. Evidence already stored keeps the tree its row names.
    #[arg(long, env = "STORAGE_REPORT_EVIDENCE_DIR", value_parser = absolute_dir)]
    pub storage_report_evidence_dir: Option<PathBuf>,

    /// The upload scratch root in place of `<STORAGE_ROOT_FOLDER>/tmp`; absolute. Its spools
    /// keep their names (`content-uploads`, `worlds-uploads`, `item-videos`). On another
    /// filesystem than a blob tree, storing a spooled part copies it instead of linking.
    #[arg(long, env = "STORAGE_SCRATCH_DIR", value_parser = absolute_dir)]
    pub storage_scratch_dir: Option<PathBuf>,
}

impl StorageConfig {
    /// The settings that chose the store's directories, for an error that names them.
    pub fn describe(&self) -> String {
        let mut out = format!("STORAGE_ROOT_FOLDER={}", self.storage_root_folder);
        for (name, dir) in [
            ("STORAGE_CONTENT_DIR", &self.storage_content_dir),
            ("STORAGE_ITEM_FILES_DIR", &self.storage_item_files_dir),
            (
                "STORAGE_REPORT_EVIDENCE_DIR",
                &self.storage_report_evidence_dir,
            ),
            ("STORAGE_SCRATCH_DIR", &self.storage_scratch_dir),
        ] {
            if let Some(dir) = dir {
                out.push_str(&format!(" {name}={}", dir.display()));
            }
        }
        out
    }
}

/// A directory override must be absolute: a relative one would follow the working directory
/// of whichever command opened the store.
fn absolute_dir(value: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!("{value:?} is not an absolute path"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::config::Config;

    fn parse(args: &[&str]) -> Result<Config, clap::Error> {
        let mut argv = vec!["x", "--database-url", "postgres:///catalyst"];
        argv.extend(args);
        Config::parse_for_tests(&argv)
    }

    #[test]
    fn no_directory_override_by_default() {
        let storage = parse(&[]).unwrap().node.storage;
        assert_eq!(storage.storage_root_folder, "/var/lib/catalyst/content");
        assert!(storage.storage_content_dir.is_none());
        assert!(storage.storage_item_files_dir.is_none());
        assert!(storage.storage_report_evidence_dir.is_none());
        assert!(storage.storage_scratch_dir.is_none());
        assert_eq!(
            storage.describe(),
            "STORAGE_ROOT_FOLDER=/var/lib/catalyst/content"
        );
    }

    #[test]
    fn directory_overrides_are_absolute_paths() {
        let storage = parse(&[
            "--storage-content-dir",
            "/shared/content",
            "--storage-item-files-dir",
            "/shared/item-files",
            "--storage-report-evidence-dir",
            "/shared/report-evidence",
            "--storage-scratch-dir",
            "/local/scratch",
        ])
        .unwrap()
        .node
        .storage;
        assert_eq!(
            storage.storage_content_dir.as_deref(),
            Some(Path::new("/shared/content"))
        );
        assert_eq!(
            storage.storage_item_files_dir.as_deref(),
            Some(Path::new("/shared/item-files"))
        );
        assert_eq!(
            storage.storage_scratch_dir.as_deref(),
            Some(Path::new("/local/scratch"))
        );
        assert_eq!(
            storage.describe(),
            "STORAGE_ROOT_FOLDER=/var/lib/catalyst/content \
             STORAGE_CONTENT_DIR=/shared/content \
             STORAGE_ITEM_FILES_DIR=/shared/item-files \
             STORAGE_REPORT_EVIDENCE_DIR=/shared/report-evidence \
             STORAGE_SCRATCH_DIR=/local/scratch"
        );
        assert_eq!(
            storage.storage_report_evidence_dir.as_deref(),
            Some(Path::new("/shared/report-evidence"))
        );
        for flag in [
            "--storage-content-dir",
            "--storage-item-files-dir",
            "--storage-report-evidence-dir",
            "--storage-scratch-dir",
        ] {
            for value in ["contents", "./scratch", ""] {
                assert!(parse(&[flag, value]).is_err(), "{flag} {value:?}");
            }
        }
    }

    /// The variables reach the same settings as the flags.
    #[test]
    fn directory_overrides_read_their_variables() {
        let storage = Config::parse_env_for_tests([
            ("DATABASE_URL", "postgres:///catalyst"),
            ("STORAGE_ROOT_FOLDER", "/srv/node"),
            ("STORAGE_CONTENT_DIR", "/shared/content"),
            ("STORAGE_ITEM_FILES_DIR", "/shared/item-files"),
            ("STORAGE_REPORT_EVIDENCE_DIR", "/shared/report-evidence"),
            ("STORAGE_SCRATCH_DIR", "/local/scratch"),
        ])
        .unwrap()
        .node
        .storage;
        assert_eq!(storage.storage_root_folder, "/srv/node");
        assert_eq!(
            storage.storage_content_dir.as_deref(),
            Some(Path::new("/shared/content"))
        );
        assert_eq!(
            storage.storage_item_files_dir.as_deref(),
            Some(Path::new("/shared/item-files"))
        );
        assert_eq!(
            storage.storage_scratch_dir.as_deref(),
            Some(Path::new("/local/scratch"))
        );
    }
}
