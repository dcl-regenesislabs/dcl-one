//! The desktop [`SceneFiles`]: a project directory, walked the way the
//! composite walker always was (dot-entries, `node_modules`, `bin` and `dist`
//! pruned; oversize composites refused with a warning).

use dcl_scene_authoring::{
    COMPOSITE_FILE_MAX_BYTES, ContainmentError, SceneFiles, check_within_root, is_pruned_dir,
    is_within_root,
};
use std::path::Path;

pub struct SceneDir<'a> {
    root: &'a Path,
    listed: Option<Vec<String>>,
}

impl<'a> SceneDir<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root, listed: None }
    }

    /// Walks the directory tree once and reuses the listing across multiple
    /// authoring passes (`write_all_composites`, `scripts`, `scan_max_composite_entity`).
    pub fn walk(root: &'a Path) -> Self {
        let mut out = Vec::new();
        walk(root, root, &mut out);
        Self {
            root,
            listed: Some(out),
        }
    }
}

impl SceneFiles for SceneDir<'_> {
    fn list(&self) -> Vec<String> {
        if let Some(files) = &self.listed {
            return files.clone();
        }
        let mut out = Vec::new();
        walk(self.root, self.root, &mut out);
        out
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.root.join(rel)).ok()
    }

    fn is_contained(&self, rel: &str) -> bool {
        is_within_root(self.root, rel)
    }

    fn check_contained(&self, rel: &str) -> Result<(), ContainmentError> {
        check_within_root(self.root, rel).map(|_| ())
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            if !is_pruned_dir(&name) {
                walk(root, &path, out);
            }
            continue;
        }
        if ft.is_symlink() && path.is_dir() {
            continue;
        }
        if name.ends_with(".composite")
            && !name.starts_with('.')
            && path.metadata().map(|m| m.len()).unwrap_or(0) > COMPOSITE_FILE_MAX_BYTES
        {
            tracing::warn!(
                "composite '{}' exceeds the {COMPOSITE_FILE_MAX_BYTES}-byte cap; refusing to parse",
                path.display()
            );
            continue;
        }
        let rel = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        out.push(rel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crdt_gen::TestDir;

    #[test]
    fn walks_like_the_composite_walker_did() {
        let tmp = TestDir::new("scene-files-walk");
        tmp.write("main.composite", "{}");
        tmp.write("assets/scene/main.composite", "{}");
        tmp.write("assets/scene/.hidden.composite", "{}");
        tmp.write("node_modules/pkg/x.composite", "{}");
        tmp.write("bin/x.composite", "{}");
        tmp.write("dist/x.composite", "{}");
        tmp.write(".dcl-one/x.composite", "{}");
        tmp.write("assets/other.json", "{}");
        let dir = SceneDir::new(&tmp.0);
        let mut listed = dir.list();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                "assets/other.json",
                "assets/scene/.hidden.composite",
                "assets/scene/main.composite",
                "main.composite"
            ]
        );
        assert_eq!(
            dcl_scene_authoring::find_composites(&dir),
            vec!["assets/scene/main.composite", "main.composite"]
        );
        assert_eq!(dir.read("assets/other.json").as_deref(), Some(&b"{}"[..]));
        assert_eq!(dir.read("missing.json"), None);
    }

    #[cfg(unix)]
    #[test]
    fn script_containment_rejects_symlinks_escaping_scene_root() {
        use std::os::unix::fs::symlink;

        let outside = TestDir::new("scene-files-outside");
        outside.write("secret.ts", "export class Secret {}");

        let tmp = TestDir::new("scene-files-symlink");
        tmp.write("assets/scene/Scripts/Counter.ts", "export class Counter {}");
        tmp.write("assets/scene/Scripts/Counter#1.ts", "export class Hash {}");

        // Direct file symlink escaping the scene root.
        symlink(
            outside.0.join("secret.ts"),
            tmp.0.join("assets/scene/Scripts/escape.ts"),
        )
        .unwrap();
        // Directory symlink escaping the scene root.
        symlink(&outside.0, tmp.0.join("assets/scene/link")).unwrap();
        // Dangling symlink pointing outside.
        symlink(
            outside.0.join("missing.ts"),
            tmp.0.join("assets/scene/Scripts/dangling.ts"),
        )
        .unwrap();
        // Symlink staying inside the scene root.
        symlink(
            tmp.0.join("assets/scene/Scripts/Counter.ts"),
            tmp.0.join("assets/scene/Scripts/local_link.ts"),
        )
        .unwrap();

        let dir = SceneDir::new(&tmp.0);
        assert!(dir.is_contained("assets/scene/Scripts/Counter.ts"));
        assert!(dir.is_contained("assets/scene/Scripts/Counter#1.ts"));
        assert!(dir.is_contained("assets/scene/Scripts/local_link.ts"));
        assert!(!dir.is_contained("assets/scene/Scripts/escape.ts"));
        assert!(!dir.is_contained("assets/scene/link/secret.ts"));
        assert!(!dir.is_contained("assets/scene/link/nonexistent.ts"));
        assert!(!dir.is_contained("assets/scene/Scripts/dangling.ts"));
        assert_eq!(
            dir.check_contained("assets/scene/Scripts/Counter.ts?v=1"),
            Err(ContainmentError::QueryString)
        );
        assert_eq!(
            dir.check_contained("../outside.ts"),
            Err(ContainmentError::EscapesRoot)
        );
    }

    #[cfg(unix)]
    #[test]
    fn walk_does_not_follow_directory_symlinks_into_cycles() {
        use std::os::unix::fs::symlink;

        let tmp = TestDir::new("scene-files-cycle");
        tmp.write("assets/scene/main.composite", "{}");
        symlink(&tmp.0, tmp.0.join("assets/loop")).unwrap();
        let listed = SceneDir::new(&tmp.0).list();
        assert_eq!(listed, vec!["assets/scene/main.composite"]);
    }
}
