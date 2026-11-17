//! What SDK a bundle carries, when it is none that was learnt.
//!
//! The functions the rewrite looks for are found here without a table, by words a minifier
//! leaves alone (property names and messages), and each is given a number for its print.
//! Bundles of one SDK have the same numbers, so a pile of bundles sorts into its SDKs.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::seams::Script;

/// A function of the SDK, and words its print has that no smaller function has all of.
const SOUGHT: &[(&str, &[&str])] = &[
    ("Engine", &["_id:Date.now()", "removeEntityWithChildren"]),
    ("preEngine", &["Engine is already sealed", "getSystems"]),
    (
        "createEntityContainer",
        &["updateUsedEntity", "getExistingEntities", "generateEntity"],
    ),
    (
        "createComponentDefinitionFromSchema",
        &["getOrCreateMutable", "updateFromCrdt", "getCrdtUpdates"],
    ),
    (
        "crdtSceneSystem",
        &[
            "sendMessages",
            "receiveMessages",
            "addTransport",
            "getCrdtUpdates",
        ],
    ),
    (
        "Engine.update",
        &["receiveMessages", "sendMessages", "releaseRemovedEntities"],
    ),
];

fn number(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// One line for a bundle: for each function sought, its print's number and length. With a
/// directory, the prints are written there to be read.
pub fn census(bundle: &str, prints: Option<&str>) -> Result<(), String> {
    let script = Script::open(bundle)?;
    let mut line = Vec::new();
    for (name, words) in SOUGHT {
        let smallest = script
            .prints
            .iter()
            .filter(|print| words.iter().all(|word| print.text.contains(word)))
            .min_by_key(|print| print.text.len());
        if let (Some(directory), Some(print)) = (prints, smallest) {
            let path = std::path::Path::new(directory).join(name);
            std::fs::write(&path, &print.text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
        }
        line.push(match smallest {
            // an entity container has the scene's own number in it: digits are left out
            Some(print) => format!(
                "{name}={:016x}/{}",
                number(&print.text.replace(|c: char| c.is_ascii_digit(), "")),
                print.text.len()
            ),
            None => format!("{name}=none"),
        });
    }
    println!("{}", line.join("\t"));
    Ok(())
}

/// The functions of a reference build's `@dcl/ecs` that a bundle has no equal of, for a bundle
/// of an SDK there is no build of: each line is a module, a function and its print's length.
/// Of a function and the ones inside it, only the innermost that are missing are listed, which
/// is where the bundle's code is another. A function the bundler dropped from the bundle is
/// missing too, so the same check on a bundle known to be of the reference's SDK says which
/// lines mean nothing. Digits are left out, as above.
pub fn missing(bundle: &str, reference: &str) -> Result<(), String> {
    const ECS: &str = "@dcl/ecs/dist/";
    let bundle = Script::open(bundle)?;
    let reference = Script::open(reference)?;
    let plain = |text: &str| text.replace(|c: char| c.is_ascii_digit(), "");
    let has: std::collections::HashSet<String> = bundle
        .prints
        .iter()
        .map(|print| plain(&print.text))
        .collect();
    let of_the_engine = |index: usize| {
        reference.modules[index]
            .as_deref()
            .is_some_and(|module| module.starts_with(ECS))
            && !reference.read.functions[index].wraps_a_module()
    };
    let absent: Vec<usize> = (0..reference.prints.len())
        .filter(|&index| {
            of_the_engine(index) && !has.contains(&plain(&reference.prints[index].text))
        })
        .collect();
    let all = (0..reference.prints.len())
        .filter(|&index| of_the_engine(index))
        .count();
    let mut lines = Vec::new();
    for &index in &absent {
        let outer = &reference.read.functions[index];
        let innermost = !absent.iter().any(|&other| {
            let inner = &reference.read.functions[other];
            other != index && inner.start >= outer.start && inner.end <= outer.end
        });
        if innermost {
            lines.push(format!(
                "{}\t{}\t{}",
                reference.modules[index].as_deref().unwrap_or("?"),
                outer.path,
                reference.prints[index].text.len()
            ));
        }
    }
    lines.sort();
    for line in &lines {
        println!("{line}");
    }
    println!(
        "{} of the reference's {all} functions of {ECS} are not in the bundle, {} of them innermost",
        absent.len(),
        lines.len()
    );
    Ok(())
}
