//! The desktop [`SceneFiles`]: a project directory, walked the way the
//! composite walker always was (dot-entries, `node_modules`, `bin` and `dist`
//! pruned; oversize composites refused with a warning).

use dcl_scene_authoring::{COMPOSITE_FILE_MAX_BYTES, SceneFiles, is_pruned_dir, is_within_root};
use std::path::Path;

pub struct SceneDir<'a> {
    root: &'a Path,
}

impl<'a> SceneDir<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root }
    }
}

impl SceneFiles for SceneDir<'_> {
    fn list(&self) -> Vec<String> {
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
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if !is_pruned_dir(&name) {
                walk(root, &path, out);
            }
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
        std::fs::create_dir_all(tmp.0.join("assets/scene/Scripts/dir")).unwrap();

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
        // Extensionless import whose .ts resolution escapes.
        symlink(
            outside.0.join("secret.ts"),
            tmp.0.join("assets/scene/Scripts/extless.ts"),
        )
        .unwrap();
        // Directory whose index.ts escapes.
        symlink(
            outside.0.join("secret.ts"),
            tmp.0.join("assets/scene/Scripts/dir/index.ts"),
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
        assert!(dir.is_contained("assets/scene/Scripts/local_link.ts"));
        assert!(!dir.is_contained("assets/scene/Scripts/escape.ts"));
        assert!(!dir.is_contained("assets/scene/link/secret.ts"));
        assert!(!dir.is_contained("assets/scene/link/nonexistent.ts"));
        assert!(!dir.is_contained("assets/scene/Scripts/dangling.ts"));
        assert!(!dir.is_contained("assets/scene/Scripts/extless"));
        assert!(!dir.is_contained("assets/scene/Scripts/extless.js"));
        assert!(!dir.is_contained("assets/scene/Scripts/dir"));
    }

    #[cfg(unix)]
    #[test]
    fn script_containment_rejects_sibling_symlinks_beside_dirs_and_escaping_package_json() {
        use std::os::unix::fs::symlink;

        let outside = TestDir::new("scene-files-pkg-outside");
        outside.write("secret.ts", "export class Secret {}");
        outside.write("secret.js", "module.exports = {};");

        let tmp = TestDir::new("scene-files-pkg");
        // Empty directory `src/foo/` paired with an escaping sibling `src/foo.ts`.
        std::fs::create_dir_all(tmp.0.join("src/foo")).unwrap();
        symlink(outside.0.join("secret.ts"), tmp.0.join("src/foo.ts")).unwrap();

        // Directory with package.json `main` escaping via `..`.
        tmp.write(
            "src/pkg-main-escape/package.json",
            r#"{"main":"../../../outside.js"}"#,
        );
        // Directory with package.json `exports` escaping via `..`.
        tmp.write(
            "src/pkg-exports-escape/package.json",
            r#"{"exports":{".":{"import":"../../../outside.js"}}}"#,
        );
        // Directory with package.json `main` pointing to a symlink escaping root.
        tmp.write(
            "src/pkg-main-symlink/package.json",
            r#"{"main":"./entry.js"}"#,
        );
        symlink(
            outside.0.join("secret.js"),
            tmp.0.join("src/pkg-main-symlink/entry.js"),
        )
        .unwrap();
        // Directory with invalid package.json (fail closed).
        tmp.write("src/pkg-invalid/package.json", "{not json");
        // Directory with safe in-root package.json.
        tmp.write(
            "src/pkg-safe/package.json",
            r#"{"main":"./dist/index.js","exports":{".":{"import":"./dist/index.js"}}}"#,
        );
        tmp.write("src/pkg-safe/dist/index.js", "export class Safe {}");

        let dir = SceneDir::new(&tmp.0);
        assert!(!dir.is_contained("src/foo"));
        assert!(!dir.is_contained("src/pkg-main-escape"));
        assert!(!dir.is_contained("src/pkg-exports-escape"));
        assert!(!dir.is_contained("src/pkg-main-symlink"));
        assert!(!dir.is_contained("src/pkg-invalid"));
        assert!(dir.is_contained("src/pkg-safe"));
    }

    #[cfg(unix)]
    #[test]
    fn script_containment_rejects_enclosing_browser_escape_and_symlinked_pkg_parent_escape() {
        use std::os::unix::fs::symlink;

        let outside = TestDir::new("scene-files-outside-escape");
        outside.write("outside.ts", "export class Outside {}");
        outside.write("outside.js", "module.exports = {};");

        // (a) Enclosing package.json `browser` alias escaping scene root.
        let t_browser = TestDir::new("scene-files-enclosing-browser");
        t_browser.write("src/sub/script.ts", "export class Script {}");
        t_browser.write(
            "src/package.json",
            r#"{"browser":{"./sub/script.ts":"../../outside.ts"}}"#,
        );
        assert!(!SceneDir::new(&t_browser.0).is_contained("src/sub/script.ts"));

        // Enclosing root package.json `browser` alias escaping scene root.
        let t_root_browser = TestDir::new("scene-files-root-browser");
        t_root_browser.write("src/sub/script.ts", "export class Script {}");
        t_root_browser.write(
            "package.json",
            r#"{"browser":{"./src/sub/script.ts":"../outside.ts"}}"#,
        );
        assert!(!SceneDir::new(&t_root_browser.0).is_contained("src/sub/script.ts"));

        // Safe in-root enclosing `browser` alias is accepted (and does not loop).
        let t_safe_browser = TestDir::new("scene-files-safe-browser");
        t_safe_browser.write("src/sub/script.ts", "export class Script {}");
        t_safe_browser.write("src/sub/alt.ts", "export class Alt {}");
        t_safe_browser.write(
            "src/package.json",
            r#"{"browser":{"./sub/script.ts":"./sub/alt.ts"}}"#,
        );
        assert!(SceneDir::new(&t_safe_browser.0).is_contained("src/sub/script.ts"));

        // (b) Symlinked package directory where `../../outside.js` stays inside
        // root from the canonical dir (`src/deep/pkg`), but escapes root from
        // the uncanonicalized lexical dir (`link`).
        let t_sym_pkg = TestDir::new("scene-files-sym-pkg");
        t_sym_pkg.write("src/outside.js", "export class InRoot {}");
        t_sym_pkg.write(
            "src/deep/pkg/package.json",
            r#"{"main":"../../outside.js"}"#,
        );
        symlink(t_sym_pkg.0.join("src/deep/pkg"), t_sym_pkg.0.join("link")).unwrap();
        // Reverse: `src/deep/link -> pkg` where `../../outside.js` stays inside
        // root lexically (`src/outside.js`), but escapes root canonically from `pkg`.
        t_sym_pkg.write("pkg/package.json", r#"{"main":"../../outside.js"}"#);
        std::fs::create_dir_all(t_sym_pkg.0.join("src/deep")).unwrap();
        symlink(t_sym_pkg.0.join("pkg"), t_sym_pkg.0.join("src/deep/link")).unwrap();

        let dir = SceneDir::new(&t_sym_pkg.0);
        assert!(dir.is_contained("src/deep/pkg"));
        assert!(!dir.is_contained("link"));
        assert!(!dir.is_contained("src/deep/link"));
        assert!(!dir.is_contained("src/outside.js?v=1"));
        assert!(!dir.is_contained("src/outside.js#frag"));

        // Query/fragment suffixes in package.json targets are also rejected.
        let t_query_pkg = TestDir::new("scene-files-query-pkg");
        t_query_pkg.write("src/pkg/package.json", r#"{"main":"./entry.js?v=1"}"#);
        t_query_pkg.write("src/sub/script.ts", "export class S {}");
        t_query_pkg.write(
            "src/sub/package.json",
            r#"{"browser":{"./script.ts":"./script.ts#frag"}}"#,
        );
        let qdir = SceneDir::new(&t_query_pkg.0);
        assert!(!qdir.is_contained("src/pkg"));
        assert!(!qdir.is_contained("src/sub/script.ts"));
    }

    #[cfg(unix)]
    #[test]
    fn script_containment_checks_parent_package_json_above_root_and_ignores_unrelated_browser_entries()
     {
        // Scene with NO package.json of its own nested inside a parent directory
        // whose package.json aliases `./scene/src/script.ts` outside the scene.
        let parent = TestDir::new("scene-files-above-root");
        parent.write("outside.ts", "export class Outside {}");
        parent.write(
            "package.json",
            r#"{"browser":{"./scene/src/script.ts":"./outside.ts","./scene/src/other.ts":"./outside.ts?raw"}}"#,
        );
        parent.write("scene/src/script.ts", "export class Script {}");
        parent.write("scene/src/valid.ts", "export class Valid {}");
        let scene_root = parent.0.join("scene");
        let scene_dir = SceneDir::new(&scene_root);
        assert!(!scene_dir.is_contained("src/script.ts"));
        // Unrelated browser mapping (`./scene/src/other.ts`) must not drop valid scripts.
        assert!(scene_dir.is_contained("src/valid.ts"));

        // In-scene package.json with an unrelated escaping/query browser entry
        // must not reject unrelated valid scripts.
        let t_unrelated = TestDir::new("scene-files-unrelated-browser");
        t_unrelated.write("src/script.ts", "export class Valid {}");
        t_unrelated.write(
            "package.json",
            r#"{"browser":{"./src/other.ts":"../outside.ts","./src/raw.ts":"./src/raw.ts?raw","fs":false}}"#,
        );
        assert!(SceneDir::new(&t_unrelated.0).is_contained("src/script.ts"));
    }

    #[cfg(unix)]
    #[test]
    fn script_containment_handles_sibling_dir_package_unprefixed_keys_and_js_vs_ts_browser_keys() {
        let parent = TestDir::new("scene-files-browser-keys");
        parent.write("outside.ts", "export class Outside {}");
        parent.write(
            "package.json",
            r#"{
  "browser": {
    "./scene/src/folder.ts": "./outside.ts",
    "scene/src/unprefixed.ts": "./outside.ts",
    "./scene/src/valid.js": "./other.js?raw",
    "scene/src/valid": "./other.js?raw"
  }
}"#,
        );
        // 1. Directory `src/folder/` with its own empty package.json, paired with
        // sibling `src/folder.ts` aliased outside by the parent package.json.
        parent.write("scene/src/folder/package.json", "{}");
        parent.write("scene/src/folder/index.ts", "export class Dir {}");
        parent.write("scene/src/folder.ts", "export class Sibling {}");
        // 2. Unprefixed browser key `"scene/src/unprefixed.ts"`.
        parent.write("scene/src/unprefixed.ts", "export class Unprefixed {}");
        // 3. Explicit `.ts` import with unrelated `.js` browser key.
        parent.write("scene/src/valid.ts", "export class Valid {}");

        let scene_root = parent.0.join("scene");
        let dir = SceneDir::new(&scene_root);
        assert!(!dir.is_contained("src/folder"));
        assert!(!dir.is_contained("src/unprefixed.ts"));
        assert!(dir.is_contained("src/valid.ts"));
    }
}
