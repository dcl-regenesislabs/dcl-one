//! A function written with one build's names, fitted into a bundle that calls everything
//! something else.
//!
//! The function and the bundle's own copy of it print the same (`print.rs`), so what the one
//! uses of the script around it and what the other uses are the same things in the same
//! order: each name of the first becomes the name in the same place of the second. A name
//! the function declares for itself stays, unless the bundle already means something by it.

use std::collections::HashMap;

use crate::{
    read::Bound,
    seams::{find, is, Script},
};

struct Edit {
    start: u32,
    end: u32,
    text: String,
}

pub struct Fitted {
    pub text: String,
    pub free: usize,
    pub renamed: usize,
}

/// The text of the reference's function `from` for the place of the bundle's function `to`,
/// with `inserts` added at places in the reference's text.
pub fn fit(
    reference: &Script,
    from: usize,
    bundle: &Script,
    to: usize,
    inserts: &[(u32, String)],
) -> Result<Fitted, String> {
    let function = &reference.read.functions[from];
    let (theirs, ours) = (&reference.prints[from], &bundle.prints[to]);
    let names: HashMap<&str, &str> = theirs
        .free
        .iter()
        .zip(&ours.free)
        .map(|(theirs, ours)| (theirs.as_str(), ours.as_str()))
        .collect();
    let taken = |name: &str| {
        ours.free
            .iter()
            .chain(&ours.unbound)
            .any(|taken| taken == name)
    };

    let mut edits = Vec::new();
    let mut renamed = 0;
    for name in reference.read.names_in(function) {
        let written = &reference.text[name.start as usize..name.end as usize];
        let own = function.id.is_some_and(|(start, _)| start == name.start);
        let fitted = if own {
            let (start, end) = bundle.read.functions[to]
                .id
                .ok_or("the bundle's function has no name of its own")?;
            bundle.text[start as usize..end as usize].to_owned()
        } else {
            match name.bound {
                Bound::Label => continue,
                Bound::Nothing => {
                    if taken(written) && !ours.unbound.iter().any(|name| name == written) {
                        return Err(format!(
                            "the bundle declares {written}, which the function uses as given"
                        ));
                    }
                    continue;
                }
                Bound::To(symbol) if reference.read.inside(symbol, function) => {
                    if !taken(written) {
                        continue;
                    }
                    renamed += 1;
                    format!("{written}$L")
                }
                Bound::To(_) => (*names
                    .get(written)
                    .ok_or_else(|| format!("nothing in the bundle for {written}"))?)
                .to_owned(),
            }
        };
        if fitted == written {
            continue;
        }
        let text = if name.shorthand {
            format!("{written}: {fitted}")
        } else {
            fitted
        };
        edits.push(Edit {
            start: name.start,
            end: name.end,
            text,
        });
    }
    edits.extend(inserts.iter().map(|(at, text)| Edit {
        start: *at,
        end: *at,
        text: text.clone(),
    }));
    // from the end backwards, so that an edit does not move the place of the next
    edits.sort_by(|a, b| b.start.cmp(&a.start).then(b.end.cmp(&a.end)));
    let mut text = reference.text[function.start as usize..function.end as usize].to_owned();
    for edit in edits {
        let (start, end) = (
            (edit.start - function.start) as usize,
            (edit.end - function.start) as usize,
        );
        text.replace_range(start..end, &edit.text);
    }
    Ok(Fitted {
        text,
        free: theirs.free.len(),
        renamed,
    })
}

/// The bundle's one function that prints as the reference's function `from` does.
pub fn place(reference: &Script, from: usize, bundle: &Script) -> Result<usize, String> {
    let print = &reference.prints[from].text;
    let mut places = (0..bundle.prints.len()).filter(|&index| &bundle.prints[index].text == print);
    match (places.next(), places.next()) {
        (Some(place), None) => Ok(place),
        (None, _) => Err("not in the bundle".to_owned()),
        _ => Err("in the bundle more than once".to_owned()),
    }
}

const ECS: &str = "@dcl/ecs/dist/";

/// A module, a function to replace, and the functions inside it that get a counter.
const COUNTED: &[(&str, &str, &[&str])] = &[
    (
        "engine/lww-element-set-component-definition.js",
        "createComponentDefinitionFromSchema",
        &[
            "createComponentDefinitionFromSchema",
            "createComponentDefinitionFromSchema.getMutable",
        ],
    ),
    (
        "systems/crdt/index.js",
        "crdtSceneSystem",
        &["crdtSceneSystem", "crdtSceneSystem.sendMessages"],
    ),
    ("engine/index.js", "Engine", &["Engine", "Engine.update"]),
];

/// A check of the fitting, with nothing new in what is fitted: three of the bundle's SDK
/// functions replaced by the same functions from the reference, names kept, each counting
/// its calls on `globalThis`. The bundle then has to behave as it did, and count.
pub fn counted(bundle: &str, reference: &str, out: &str) -> Result<(), String> {
    let bundle = Script::open(bundle)?;
    let reference = Script::open(reference)?;
    let mut splices = Vec::new();
    for (file, path, counters) in COUNTED {
        let module = format!("{ECS}{file}");
        let from = find(&reference, &module, path)
            .ok_or_else(|| format!("{path}: not in the reference"))?;
        let to = place(&reference, from, &bundle).map_err(|error| format!("{path}: {error}"))?;
        let (whole, theirs) = (&reference.read.functions[from], &bundle.read.functions[to]);
        let mut inserts = Vec::new();
        for counter in *counters {
            let (block, _) = (0..reference.read.functions.len())
                .find(|&index| {
                    let inner = &reference.read.functions[index];
                    inner.start >= whole.start
                        && inner.end <= whole.end
                        && is(&reference, index, &module, counter)
                })
                .and_then(|index| reference.read.functions[index].block)
                .ok_or_else(|| format!("{counter}: nowhere to count"))?;
            let name = format!(
                "__seam_{}",
                counter.replace(|c: char| !(c.is_ascii_alphanumeric() || c == '_'), "_")
            );
            inserts.push((
                block + 1,
                format!("globalThis.{name} = (globalThis.{name} | 0) + 1;"),
            ));
        }
        let fitted = fit(&reference, from, &bundle, to, &inserts)
            .map_err(|error| format!("{path}: {error}"))?;
        println!(
            "{path}: bundle {}..{} ({} bytes) replaced by {} bytes; {} free variables remapped; {} local references renamed to avoid capture; counters: {}",
            theirs.start,
            theirs.end,
            theirs.end - theirs.start,
            fitted.text.len(),
            fitted.free,
            fitted.renamed,
            counters.join(", ")
        );
        splices.push((theirs.start as usize, theirs.end as usize, fitted.text));
    }
    splices.sort_by_key(|splice| std::cmp::Reverse(splice.0));
    let mut text = bundle.text.clone();
    for (start, end, fitted) in splices {
        text.replace_range(start..end, &fitted);
    }
    std::fs::write(out, &text).map_err(|error| format!("{out}: {error}"))?;
    println!("{} bytes -> {} bytes", bundle.text.len(), text.len());
    Ok(())
}
