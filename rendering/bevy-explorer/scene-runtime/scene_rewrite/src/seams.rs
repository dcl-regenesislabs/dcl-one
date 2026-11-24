//! The SDK functions a rewrite would replace, and whether each can be found in a bundle.
//!
//! A reference is a build of the whole SDK with its names kept and the comments the bundler
//! writes above each module (`// node_modules/@dcl/ecs/dist/engine/index.js`). Those say
//! which function is which; the print (`print.rs`) says where it is in a minified bundle.

use std::collections::HashMap;

use crate::{
    print::{print, Print},
    read::{read, Found, Read},
};

const ECS: &str = "@dcl/ecs/dist/";
const ECS_CJS: &str = "@dcl/ecs/dist-cjs/";
const REACT: &str = "@dcl/react-ecs/dist/";
const SDK: &str = "@dcl/sdk/";

/// A module, and a function in it by the names around it and its own.
pub const SEAMS: &[(&str, &str, &str)] = &[
    (
        ECS,
        "engine/lww-element-set-component-definition.js",
        "createComponentDefinitionFromSchema",
    ),
    (
        ECS,
        "engine/lww-element-set-component-definition.js",
        "createUpdateLwwFromCrdt",
    ),
    (
        ECS,
        "engine/lww-element-set-component-definition.js",
        "createGetCrdtMessagesForLww",
    ),
    (
        ECS,
        "engine/lww-element-set-component-definition.js",
        "createDumpLwwFunctionFromCrdt",
    ),
    (ECS, "systems/crdt/index.js", "crdtSceneSystem"),
    (ECS, "systems/crdt/index.js", "crdtSceneSystem.sendMessages"),
    (
        ECS,
        "systems/crdt/index.js",
        "crdtSceneSystem.receiveMessages",
    ),
    (ECS, "engine/index.js", "Engine"),
    (ECS, "engine/index.js", "Engine.update"),
    (ECS, "engine/index.js", "preEngine"),
    (ECS, "engine/index.js", "preEngine.getEntitiesWith"),
    (ECS, "engine/index.js", "preEngine.getComponentDefGroup"),
    (ECS, "systems/tween.js", "createTweenSystem"),
    (ECS, "systems/events.js", "createPointerEventsSystem"),
    (ECS, "engine/input.js", "createInputSystem"),
    (REACT, "reconciler/index.js", "createReconciler"),
    (REACT, "reconciler/utils.js", "propsChanged"),
    (REACT, "reconciler/utils.js", "isEqual"),
    (REACT, "system.js", "createReactBasedUiSystem"),
    (REACT, "components/index.js", "UiEntity"),
    (REACT, "components/Label/index.js", "Label"),
    (REACT, "components/Button/index.js", "Button"),
    (REACT, "components/Input/index.js", "Input"),
    (REACT, "components/Dropdown/index.js", "Dropdown"),
    (REACT, "components/utils.js", "parseProps"),
    (REACT, "components/uiTransform/index.js", "parseUiTransform"),
    (
        REACT,
        "components/uiBackground/index.js",
        "parseUiBackground",
    ),
    (
        SDK,
        "internal/transports/rendererTransport.js",
        "createRendererTransport",
    ),
    (SDK, "index.js", "onUpdate"),
    (SDK, "index.js", "onStart"),
];

/// A script read both as it is written and as printed again in one style.
pub struct Script {
    pub text: String,
    pub read: Read,
    pub prints: Vec<Print>,
    /// the module each function is in, by the bundler's comments
    pub modules: Vec<Option<String>>,
}

impl Script {
    pub fn open(path: &str) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
        Self::of(text, path)
    }

    /// A script that is not a file's: `path` is what it is called in an error.
    pub fn of(text: String, path: &str) -> Result<Self, String> {
        let (written, reprinted) = read(&text, true).map_err(|error| format!("{path}: {error}"))?;
        let reprinted = reprinted.expect("asked for");
        let (plain, _) =
            read(&reprinted, false).map_err(|error| format!("{path}, printed again: {error}"))?;
        if plain.functions.len() != written.functions.len() {
            return Err(format!(
                "{path}: {} functions as written and {} printed again",
                written.functions.len(),
                plain.functions.len()
            ));
        }
        let prints = plain
            .functions
            .iter()
            .map(|function| print(&plain, &reprinted, function))
            .collect();
        let marks = marks(&written.comments);
        let modules = written
            .functions
            .iter()
            .map(|function| {
                let after = marks.partition_point(|(at, _)| *at <= function.start);
                after.checked_sub(1).map(|index| marks[index].1.clone())
            })
            .collect();
        Ok(Self {
            text,
            read: written,
            prints,
            modules,
        })
    }

    fn functions(&self) -> impl Iterator<Item = (usize, &Found)> {
        self.read.functions.iter().enumerate()
    }
}

const ENDINGS: &[&str] = &[
    ".js",
    ".jsx",
    ".ts",
    ".tsx",
    ".mjs",
    ".cjs",
    ".json",
    ".composite",
];

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether a comment's text, past its first space, is a file's path.
fn a_path(path: &str) -> bool {
    ENDINGS.iter().any(|ending| path.ends_with(ending))
        && path.chars().all(|c| word(c) || "@.~/ -".contains(c))
}

/// A path below its last `node_modules/`.
fn below(path: &str) -> &str {
    let path = path.trim();
    path.rfind("node_modules/")
        .map_or(path, |at| &path[at + 13..])
}

/// The comments that are a file's path and nothing else, each by its path below the last
/// `node_modules/`: where each file of a build that keeps its comments starts. A library's
/// own comments are kept by such a build too, and one with a colon in it is a module to
/// `marks`, so what is in a library's file is told by these.
pub(crate) fn files(comments: &[(u32, String)]) -> Vec<(u32, String)> {
    comments
        .iter()
        .filter_map(|(at, text)| {
            let path = text.strip_prefix(' ')?;
            a_path(path).then(|| (*at, below(path).to_owned()))
        })
        .collect()
}

/// The comments that name a module, each by its path below the last `node_modules/`.
fn marks(comments: &[(u32, String)]) -> Vec<(u32, String)> {
    comments
        .iter()
        .filter_map(|(at, text)| {
            let path = text.strip_prefix(' ')?;
            let a_path = a_path(path);
            let scheme = path.split_once(':').is_some_and(|(scheme, _)| {
                !scheme.is_empty() && scheme.chars().all(|c| word(c) || c == '-')
            });
            if !(a_path || scheme || path.starts_with("<stdin>") || path.starts_with("~sdk/")) {
                return None;
            }
            Some((*at, below(path).to_owned()))
        })
        .collect()
}

/// A path with the numbers the bundler adds to a name it has met before taken off.
pub(crate) fn unnumbered(path: &str) -> String {
    path.split('.')
        .map(|name| name.trim_end_matches(|c: char| c.is_ascii_digit()))
        .collect::<Vec<_>>()
        .join(".")
}

pub fn is(script: &Script, index: usize, module: &str, path: &str) -> bool {
    let function = &script.read.functions[index];
    script.modules[index].as_deref() == Some(module)
        && unnumbered(&function.path) == path
        && !function.wraps_a_module()
}

/// The function of a name in a module. Several can carry the name, a getter the bundler
/// writes for an export among them; the function itself is the longest.
pub fn find(script: &Script, module: &str, path: &str) -> Option<usize> {
    script
        .functions()
        .filter(|(index, _)| is(script, *index, module, path))
        .max_by_key(|(index, function)| (function.end - function.start, std::cmp::Reverse(*index)))
        .map(|(index, _)| index)
}

pub fn report(bundle: &str, labels: &str, reference: &str) -> Result<(), String> {
    let bundle = Script::open(bundle)?;
    let labels = Script::open(labels)?;
    let reference = Script::open(reference)?;
    if labels.read.functions.len() != bundle.read.functions.len() {
        return Err(format!(
            "the bundle has {} functions and the one with its names kept {}",
            bundle.read.functions.len(),
            labels.read.functions.len()
        ));
    }
    let wrapper = |index: usize| labels.read.functions[index].wraps_a_module();
    let apart = (0..bundle.prints.len())
        .filter(|&index| !wrapper(index) && bundle.prints[index].text != labels.prints[index].text)
        .count();
    if std::env::var_os("APART").is_some() {
        for index in 0..bundle.prints.len() {
            let (a, b) = (&bundle.prints[index].text, &labels.prints[index].text);
            if wrapper(index) || a == b {
                continue;
            }
            let same = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
            let from = (0..=same.saturating_sub(60))
                .rev()
                .find(|&at| a.is_char_boundary(at))
                .unwrap_or(0);
            let show = |text: &str| text[from..].chars().take(160).collect::<String>();
            println!(
                "apart: {}\n  bundle {:?}\n  kept   {:?}",
                labels.read.functions[index].path,
                show(a),
                show(b)
            );
        }
    }
    println!(
        "functions {}; printing differently from the same function with its names kept {apart}",
        bundle.prints.len()
    );

    let mut in_bundle: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, print) in bundle.prints.iter().enumerate() {
        if !wrapper(index) {
            in_bundle.entry(&print.text).or_default().push(index);
        }
    }
    let mut in_reference: HashMap<&str, usize> = HashMap::new();
    for (index, print) in reference.prints.iter().enumerate() {
        if !reference.read.functions[index].wraps_a_module() {
            *in_reference.entry(&print.text).or_default() += 1;
        }
    }

    let builds = [(false, ""), (true, "cjs:")];
    for (cjs, prefix) in builds {
        for (package, file, path) in SEAMS {
            if cjs && *package != ECS {
                continue;
            }
            let module = format!("{}{file}", if cjs { ECS_CJS } else { package });
            let present =
                (0..labels.read.functions.len()).any(|index| is(&labels, index, &module, path));
            let status = match find(&reference, &module, path) {
                None => "no-ref".to_owned(),
                Some(index) => {
                    let text = reference.prints[index].text.as_str();
                    let hits = in_bundle.get(text).map_or(0, Vec::len);
                    let twice = in_reference[text];
                    match (hits, twice) {
                        (1, 1) => "Y".to_owned(),
                        (0, _) if present => "DIFF".to_owned(),
                        (0, _) => "-".to_owned(),
                        _ => format!("amb({hits}x{twice})"),
                    }
                }
            };
            println!("{prefix}{path} {status}");
        }
    }
    Ok(())
}
