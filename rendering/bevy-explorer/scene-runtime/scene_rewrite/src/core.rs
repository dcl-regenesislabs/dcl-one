//! A bundle that carries a stock SDK, rewritten to run on the cooperative `Engine`, and so on
//! a host's native core when the host has one.
//!
//! One function of the bundle changes: the SDK's `Engine` factory
//! (`@dcl/ecs/dist/engine/index.js`). Its body becomes a call of the same factory in a
//! library that is put ahead of the bundle, given the function's own argument, a way to ask
//! the host for its core, and a config: what the library is to know of this bundle. The rest
//! of the bundle's SDK is still there, and what the engine used of it is no longer called.
//!
//! The config has the last entity the scene's composites use, after which the scene's own are
//! numbered. The SDK's build writes that number into the bundle's `createEntityContainer`;
//! the library is built once for every scene and has none, so the number is read out of the
//! bundle. That function is found as `preEngine` names it, and known by its print with the
//! number's place left open.
//!
//! The functions are found by their prints (`print.rs`), which are learnt for each version
//! of the SDK from a build of that version with its names kept (`learn`). A bundle that is
//! not, in all of them, a version that was learnt is left as it is.

use std::path::Path;

use crate::{
    print::{CLOSE, OPEN},
    read::Form,
    seams::{is, Script},
};

const LIBRARY: &str = "__dclCoreRetrofit";
const MODULE: &str = "@dcl/ecs/dist/engine/index.js";
const STRICT: &str = "\"use strict\";";
const HOST: &str = "require(\"~system/EngineApi\")";
/// The components a bundle's React adapter writes, by the names every SDK 7 has them under.
/// The core keeps them and the bundle's own encoders still write them, unless asked otherwise.
const WRITTEN_BY_THE_BUNDLE: &str = r#"["core::UiTransform","core::UiText","core::UiBackground","core::UiInput","core::UiDropdown"]"#;

const FACTORY: &str = "Engine";
const UPDATE: &str = "Engine.update";
/// The function that makes the entity container when it is given none, and so names it.
const BEFORE: &str = "preEngine";
const CONTAINER: &str = "createEntityContainer";
/// The file that says which of `preEngine`'s names from the script around it is the container.
const CONTAINER_AT: &str = "preEngine.createEntityContainer";
const CONTAINER_MODULE: &str = "@dcl/ecs/dist/engine/entity.js";
/// What the container calls the last entity of the composites, in a build with names kept.
const LAST_OF_THE_COMPOSITES: &str = "maxCompositeEntity";
/// What is around that number in a build that is not minified.
const DEFINED: &str = "true?";
const OR_NONE: &str = ":0";
/// In the container's print as it is learnt, where that number is.
const NUMBER: char = '\u{3}';
/// The function that makes a component, where what an SDK sends of one is decided.
const COMPONENT: &str = "createComponentDefinitionFromSchema";
const COMPONENT_MODULE: &str = "@dcl/ecs/dist/engine/lww-element-set-component-definition.js";
/// What it keeps to tell that a component taken to be changed was not changed (SDK 7.22.3):
/// an SDK without it sent every component so taken.
const LAST_SENT: &str = "lastSentData";
/// The function that reads what an engine and peers send and writes what each is sent.
const SYSTEM: &str = "crdtSceneSystem";
const SYSTEM_MODULE: &str = "@dcl/ecs/dist/systems/crdt/index.js";
/// What it reads an authoritative put with (the SDK for scenes with an authoritative server):
/// an SDK whose system names it takes such a put whatever its timestamp, and with that leaves
/// the messages that name an entity as peers do, and the entities they name, to the bundle's
/// own code.
const AUTHORITATIVE_PUT: &str = "AuthoritativePutComponentOperation";
/// The file of what the library is to be told of every bundle of a version.
const CONFIG: &str = "config";
/// The entries of that file, each read off the reference's own code.
const SENDS_TOUCHED: &str = "sendTouched:true";
const AUTHORITATIVE_PUTS: &str = "authoritativePuts:true";
/// The function that makes the SDK's tween system, which the library has one of too: every
/// bundle's is given the library's, whose differences from an older SDK's are taken as fixes.
const TWEEN: &str = "createTweenSystem";
const TWEEN_MODULE: &str = "@dcl/ecs/dist/systems/tween.js";
/// The functions that make the SDK's input system and its pointer-event system, likewise.
const INPUT: &str = "createInputSystem";
const INPUT_MODULE: &str = "@dcl/ecs/dist/engine/input.js";
const POINTER: &str = "createPointerEventsSystem";
const POINTER_MODULE: &str = "@dcl/ecs/dist/systems/events.js";

/// What the checks of the rewrite itself ask for; a bundle to be run is rewritten with neither.
#[derive(Clone, Copy, Default)]
pub struct Odd {
    /// the core writes the user interface's components too
    pub core_writes_ui: bool,
    /// the library is not told where the composites' entities end
    pub no_composite_number: bool,
    /// the library is not told that the bundle's SDK sent whatever was touched
    pub takes_the_fix: bool,
    /// the library is not told that the bundle's SDK is one with authoritative puts
    pub no_authoritative_puts: bool,
}

/// The one function of a name in a module of the reference.
fn only(reference: &Script, module: &str, path: &str) -> Result<usize, String> {
    let mut found =
        (0..reference.read.functions.len()).filter(|&index| is(reference, index, module, path));
    match (found.next(), found.next()) {
        (Some(index), None) => Ok(index),
        _ => Err(format!(
            "the reference does not have one function called {path} in {module}"
        )),
    }
}

/// An entity's number as a printer writes it (`517`, or `1e3`).
fn entity_number(text: &str) -> Option<u32> {
    let number: f64 = text.parse().ok()?;
    (number.fract() == 0.0 && (0.0..=65535.0).contains(&number)).then_some(number as u32)
}

/// Write what the rewrite looks for, of one version of the SDK.
pub fn learn(reference: &str, version: &str, tables: &str) -> Result<(), String> {
    let reference = Script::open(reference)?;
    let factory = only(&reference, MODULE, FACTORY)?;
    let whole = &reference.read.functions[factory];
    // its `update` inside it: a second thing to know the function by
    let update = (0..reference.read.functions.len())
        .find(|&index| {
            let inner = &reference.read.functions[index];
            inner.start > whole.start
                && inner.end < whole.end
                && is(&reference, index, MODULE, UPDATE)
        })
        .ok_or("the reference's Engine has no update function")?;
    let before = only(&reference, MODULE, BEFORE)?;
    let container = reference.prints[before]
        .free
        .iter()
        .position(|name| name == CONTAINER)
        .ok_or_else(|| format!("the reference's {BEFORE} does not use {CONTAINER}"))?;

    // The container's print, with the place of the composites' last entity left open. An SDK
    // from before there was such a number has no such place, and its container is known whole.
    let made = &reference.prints[only(&reference, CONTAINER_MODULE, CONTAINER)?];
    let mut open = made.text.clone();
    let has_number = match made
        .inside
        .iter()
        .position(|name| name == LAST_OF_THE_COMPOSITES)
    {
        None => false,
        Some(local) => {
            let declared = format!("{OPEN}L{local}{CLOSE}=");
            let from = open
                .find(&declared)
                .map(|at| at + declared.len())
                .ok_or_else(|| {
                    format!("the reference's {CONTAINER} gives {LAST_OF_THE_COMPOSITES} no value")
                })?;
            let to = open[from..]
                .find([',', ';'])
                .map(|length| from + length)
                .ok_or_else(|| {
                    format!(
                        "the reference's {CONTAINER} does not end {LAST_OF_THE_COMPOSITES}'s value"
                    )
                })?;
            // A build that is not minified has the number as the build wrote it, inside the
            // test the SDK's source makes of whether there is one: `true?517:0`.
            let (from, to) = match open[from..to]
                .strip_prefix(DEFINED)
                .and_then(|rest| rest.strip_suffix(OR_NONE))
            {
                Some(number) => (from + DEFINED.len(), from + DEFINED.len() + number.len()),
                None => (from, to),
            };
            if entity_number(&open[from..to]).is_none() {
                return Err(format!(
                    "the reference's {CONTAINER} gives {LAST_OF_THE_COMPOSITES} `{}`, which is not a number",
                    &open[from..to]
                ));
            }
            open.replace_range(from..to, &NUMBER.to_string());
            true
        }
    };

    // What the version is, that the library has to be told: read off the reference's own code
    // and not off the version's number, which does not say what a build between releases has.
    let component = &reference.prints[only(&reference, COMPONENT_MODULE, COMPONENT)?];
    let sends_touched = !component.inside.iter().any(|name| name == LAST_SENT);
    let system = &reference.prints[only(&reference, SYSTEM_MODULE, SYSTEM)?];
    let authoritative_puts = system.free.iter().any(|name| name == AUTHORITATIVE_PUT);
    let config = [
        (sends_touched, SENDS_TOUCHED),
        (authoritative_puts, AUTHORITATIVE_PUTS),
    ]
    .into_iter()
    .filter_map(|(is, entry)| is.then_some(entry))
    .collect::<Vec<_>>()
    .join(",");

    // The tween system's print, and nothing for an SDK from before there was one (7.3.21).
    let tween = only(&reference, TWEEN_MODULE, TWEEN)
        .map(|tween| reference.prints[tween].text.clone())
        .unwrap_or_default();
    let learnt = |module: &str, name: &str| {
        only(&reference, module, name).map(|index| reference.prints[index].text.clone())
    };
    let input = learnt(INPUT_MODULE, INPUT)?;
    let pointer = learnt(POINTER_MODULE, POINTER)?;

    let directory = Path::new(tables).join(version);
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("{}: {error}", directory.display()))?;
    let files = [
        (FACTORY, reference.prints[factory].text.clone()),
        (UPDATE, reference.prints[update].text.clone()),
        (BEFORE, reference.prints[before].text.clone()),
        (CONTAINER_AT, container.to_string()),
        (CONTAINER, open),
        (COMPONENT, component.text.clone()),
        (SYSTEM, system.text.clone()),
        (CONFIG, config.clone()),
        (TWEEN, tween.clone()),
        (INPUT, input),
        (POINTER, pointer),
    ];
    for (name, text) in files {
        let path = directory.join(name);
        std::fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    println!(
        "sdk {version}: learnt; {CONTAINER} is {BEFORE}'s name {container} and has {}; config `{config}`; {}",
        if has_number {
            "a place for the composites' last entity"
        } else {
            "no number for composites"
        },
        if tween.is_empty() {
            "it has no tween system"
        } else {
            "its tween system is learnt"
        }
    );
    Ok(())
}

struct Known {
    version: String,
    factory: String,
    update: String,
    before: String,
    container: usize,
    /// the container's print, with `NUMBER` where the composites' last entity is
    made: String,
    component: String,
    system: String,
    /// what the library is to be told of every bundle of this version
    config: String,
    /// its tween system's print: empty for an SDK with none
    tween: String,
    /// its input system's print, and its pointer-event system's
    input: String,
    pointer: String,
}

fn tween_of(known: &Known) -> &str {
    &known.tween
}

fn input_of(known: &Known) -> &str {
    &known.input
}

fn pointer_of(known: &Known) -> &str {
    &known.pointer
}

impl Known {
    /// The last entity of the composites in a bundle's container, if the print is this SDK's
    /// container: 0 for an SDK from before there was such a number.
    fn composites_end(&self, print: &str) -> Option<u32> {
        let Some((before, after)) = self.made.split_once(NUMBER) else {
            return (self.made == print).then_some(0);
        };
        entity_number(print.strip_prefix(before)?.strip_suffix(after)?)
    }
}

/// What is known of every SDK there is a table for.
pub struct Tables(Vec<Known>);

impl Tables {
    pub fn open(tables: &str) -> Result<Self, String> {
        known(tables).map(Self)
    }

    /// The tables of a folder as one text, for where there are no folders to read: each file
    /// as a line of the SDK's version, the file's name and its length in bytes, tabs between,
    /// and then the file and a line's end.
    pub fn packed(tables: &str) -> Result<String, String> {
        let mut packed = String::new();
        for known in known(tables)? {
            let directory = Path::new(tables).join(&known.version);
            for name in FILES {
                let path = directory.join(name);
                let text = std::fs::read_to_string(&path)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                packed.push_str(&format!(
                    "{}\t{name}\t{}\n{text}\n",
                    known.version,
                    text.len()
                ));
            }
        }
        Ok(packed)
    }

    /// The tables of `packed`.
    pub fn parse(packed: &str) -> Result<Self, String> {
        let broken = || "the packed tables are not whole".to_owned();
        let mut files: Vec<(&str, &str, &str)> = Vec::new();
        let mut rest = packed;
        while !rest.is_empty() {
            let (header, after) = rest.split_once('\n').ok_or_else(broken)?;
            let [version, name, length] = header.split('\t').collect::<Vec<_>>()[..] else {
                return Err(broken());
            };
            let length: usize = length.parse().map_err(|_| broken())?;
            let text = after.get(..length).ok_or_else(broken)?;
            rest = after[length..].strip_prefix('\n').ok_or_else(broken)?;
            files.push((version, name, text));
        }
        let mut versions: Vec<&str> = files.iter().map(|(version, ..)| *version).collect();
        versions.dedup();
        let mut all = Vec::new();
        for version in versions {
            all.push(one(version.to_owned(), |name| {
                files
                    .iter()
                    .find(|(of, file, _)| *of == version && *file == name)
                    .map(|(.., text)| (*text).to_owned())
                    .ok_or_else(|| format!("the packed tables have no {name} for sdk {version}"))
            })?);
        }
        all.sort_by(|a, b| a.version.cmp(&b.version));
        Ok(Self(all))
    }
}

/// The files of an SDK's table.
const FILES: [&str; 11] = [
    FACTORY,
    UPDATE,
    BEFORE,
    CONTAINER_AT,
    CONTAINER,
    COMPONENT,
    SYSTEM,
    CONFIG,
    TWEEN,
    INPUT,
    POINTER,
];

/// What is known of one SDK, from its table's files.
fn one(version: String, file: impl Fn(&str) -> Result<String, String>) -> Result<Known, String> {
    Ok(Known {
        factory: file(FACTORY)?,
        update: file(UPDATE)?,
        before: file(BEFORE)?,
        container: file(CONTAINER_AT)?
            .trim()
            .parse()
            .map_err(|_| format!("sdk {version}: {CONTAINER_AT} is not a number"))?,
        made: file(CONTAINER)?,
        component: file(COMPONENT)?,
        system: file(SYSTEM)?,
        config: file(CONFIG)?.trim().to_owned(),
        tween: file(TWEEN)?,
        input: file(INPUT)?,
        pointer: file(POINTER)?,
        version,
    })
}

/// A bundle rewritten, and what was done to it.
pub struct Rewritten {
    pub text: String,
    /// the SDKs the bundle is found to be of
    pub versions: Vec<String>,
    /// where its `Engine` was, and what is there now
    pub said: String,
    /// its tween system is now the library's
    pub tween: bool,
    /// its input system and its pointer-event system are now the library's
    pub pointer: bool,
}

fn known(tables: &str) -> Result<Vec<Known>, String> {
    let failed = |error: std::io::Error| format!("{tables}: {error}");
    let mut all = Vec::new();
    for entry in std::fs::read_dir(tables).map_err(failed)? {
        let directory = entry.map_err(failed)?.path();
        if !directory.is_dir() {
            continue;
        }
        let file = |name: &str| {
            let path = directory.join(name);
            std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))
        };
        let version = directory
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        all.push(one(version, file)?);
    }
    all.sort_by(|a, b| a.version.cmp(&b.version));
    Ok(all)
}

fn refused(why: impl AsRef<str>) -> String {
    format!("not rewritten: {}", why.as_ref())
}

/// What a bundle is found to be, as one version of the SDK has it.
#[derive(PartialEq)]
struct Found {
    /// which of the bundle's functions is `Engine`
    factory: usize,
    /// the last entity its composites use
    composites_end: u32,
    /// what the library is to be told of a bundle of its version
    config: String,
}

/// The bundle as one version of the SDK: `None` when it is not that version's in every
/// function looked at, and an error when it is but not in a form the rewrite can take.
fn found(bundle: &Script, version: &Known) -> Result<Option<Found>, String> {
    let functions = &bundle.read.functions;
    let places = |print: &str| {
        (0..bundle.prints.len())
            .filter(|&index| bundle.prints[index].text == print)
            .collect::<Vec<_>>()
    };
    let [factory] = places(&version.factory)[..] else {
        return Ok(None);
    };
    let whole = &functions[factory];
    let has_update = places(&version.update).into_iter().any(|index| {
        let inner = &functions[index];
        inner.start > whole.start && inner.end < whole.end
    });
    let [before] = places(&version.before)[..] else {
        return Ok(None);
    };
    if places(&version.component).len() != 1 || places(&version.system).len() != 1 {
        return Ok(None);
    }
    if !has_update {
        return Ok(None);
    }

    // the bundle's own createEntityContainer, as its preEngine names it
    let print = &bundle.prints[before];
    // (the same print is the same names from the script around in the same order)
    let (Some(name), Some(top)) = (
        print.free.get(version.container),
        print.free_at_the_top.get(version.container),
    ) else {
        return Ok(None);
    };
    // It has to be one thing: declared at the bundle's top level, where `preEngine` is.
    if !top || functions[before].depth != 0 {
        return Err(refused(format!(
            "{name}, the bundle's {CONTAINER}, is not declared at the bundle's top level"
        )));
    }
    let declared = (0..functions.len())
        .filter(|&index| {
            let other = &functions[index];
            other.depth == 0
                && other.form == Form::Declaration
                && other.name.as_deref() == Some(name.as_str())
        })
        .collect::<Vec<_>>();
    let [container] = declared[..] else {
        return Err(refused(format!(
            "{} top-level functions of the bundle are called {name}",
            declared.len()
        )));
    };
    Ok(version
        .composites_end(&bundle.prints[container].text)
        .map(|composites_end| Found {
            factory,
            composites_end,
            config: version.config.clone(),
        }))
}

pub fn rewrite(
    bundle: &str,
    tables: &str,
    library: &str,
    out: &str,
    odd: Odd,
) -> Result<(), String> {
    let known = Tables::open(tables)?;
    let library_text =
        std::fs::read_to_string(library).map_err(|error| format!("{library}: {error}"))?;
    let bundle = Script::open(bundle)?;
    let done = rewritten(&bundle, &known, &library_text, odd)?;
    std::fs::write(out, &done.text).map_err(|error| format!("{out}: {error}"))?;
    println!("{}", done.said);
    Ok(())
}

/// The bundle with the library in the place of its SDK's `Engine`.
pub fn rewritten(
    bundle: &Script,
    known: &Tables,
    library_text: &str,
    odd: Odd,
) -> Result<Rewritten, String> {
    let known = &known.0;
    let text = &bundle.text;

    // The library is strict code, and is put in the bundle's own scope: that is only the same
    // program when the bundle is strict code too, which every bundle made as CommonJS is.
    if !text.starts_with(STRICT) {
        return Err(refused("the bundle does not begin with \"use strict\""));
    }
    if ![
        format!("{STRICT}var {LIBRARY}="),
        format!("{STRICT}\nvar {LIBRARY} ="),
    ]
    .iter()
    .any(|start| library_text.starts_with(start))
    {
        return Err(refused(format!(
            "the library does not begin by defining {LIBRARY}"
        )));
    }
    if text.contains(LIBRARY) {
        return Err(refused(format!(
            "the bundle already has the name {LIBRARY} in it"
        )));
    }

    // the versions the bundle is, which have to agree on what it is
    let mut versions = Vec::new();
    let mut is: Option<Found> = None;
    for version in known {
        let Some(found) = found(bundle, version)? else {
            continue;
        };
        if is.as_ref().is_some_and(|other| *other != found) {
            return Err(refused("the sdks the bundle could be of disagree on it"));
        }
        is = Some(found);
        versions.push(version.version.as_str());
    }
    let Some(is) = is else {
        return Err(refused(format!(
            "the bundle is not of a known sdk ({})",
            known
                .iter()
                .map(|known| known.version.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )));
    };

    let function = &bundle.read.functions[is.factory];
    let plain = function.form == Form::Declaration && !function.is_async && !function.generator;
    let (true, Some((start, end))) = (plain, function.block) else {
        return Err(refused(
            "Engine is not a plain function declaration in the bundle",
        ));
    };
    let Some(argument) = function.argument else {
        return Err(refused(
            "Engine does not take one plain argument in the bundle",
        ));
    };
    let argument = &text[argument.0 as usize..argument.1 as usize];
    // the replacement refers to two names that are not the function's own: neither may be
    // something else where the function is
    if argument == "require" || argument == LIBRARY {
        return Err(refused(format!("Engine's argument is called {argument}")));
    }
    let asks = text.match_indices(HOST).any(|(at, _)| {
        !text[..at]
            .chars()
            .next_back()
            .is_some_and(|before| before.is_ascii_alphanumeric() || before == '_')
    });
    if !asks {
        return Err(refused(
            "the bundle never asks for ~system/EngineApi with a plain require",
        ));
    }

    let mut config = Vec::new();
    if !odd.no_composite_number {
        config.push(format!("maxCompositeEntity:{}", is.composites_end));
    }
    let left_out = |entry: &str| {
        (odd.takes_the_fix && entry == SENDS_TOUCHED)
            || (odd.no_authoritative_puts && entry == AUTHORITATIVE_PUTS)
    };
    config.extend(
        is.config
            .split(',')
            .filter(|entry| !entry.is_empty() && !left_out(entry))
            .map(str::to_owned),
    );
    config.push(format!(
        "writtenByTheBundle:{}",
        if odd.core_writes_ui {
            "[]"
        } else {
            WRITTEN_BY_THE_BUNDLE
        }
    ));
    let body = format!(
        "{{return {LIBRARY}.Engine({argument},()=>{HOST}.ecs,{{{}}})}}",
        config.join(",")
    );

    // The SDK's systems the library has too: a bundle's one function that is any learnt SDK's
    // function of that name, whichever SDK its engine is (they changed at other releases than
    // the engine did). Each is a plain function, and is given what it was given; a bundle with
    // none of one, with more than one, or with one that is anything else keeps its own.
    let system = |print_of: fn(&Known) -> &str, name: &str, takes: usize| {
        let places = (0..bundle.prints.len())
            .filter(|&index| {
                let print = bundle.prints[index].text.as_str();
                known
                    .iter()
                    .any(|version| !print_of(version).is_empty() && print_of(version) == print)
            })
            .collect::<Vec<_>>();
        let [only] = places[..] else {
            return None;
        };
        let function = &bundle.read.functions[only];
        let plain = function.form == Form::Declaration && !function.is_async && !function.generator;
        let (true, Some((start, end))) = (plain, function.block) else {
            return None;
        };
        let given = (0..takes)
            .map(|at| format!("arguments[{at}]"))
            .collect::<Vec<_>>()
            .join(",");
        Some((start, end, format!("{{return {LIBRARY}.{name}({given})}}")))
    };
    let tween = system(tween_of, TWEEN, 1);
    // The input system and the pointer-event system go together or not at all: the library's
    // pointer-event system asks its input system what a bundle's own does not answer.
    let pointer = match (system(input_of, INPUT, 1), system(pointer_of, POINTER, 2)) {
        (Some(input), Some(pointer)) => vec![input, pointer],
        _ => Vec::new(),
    };

    // what is put in the bundle, last first, so that no place moves before it is written to
    let mut puts = vec![(start, end, body.clone())];
    puts.extend(tween.clone());
    puts.extend(pointer.iter().cloned());
    puts.sort_by_key(|(start, ..)| std::cmp::Reverse(*start));
    let mut changed = text.clone();
    for (start, end, with) in &puts {
        changed.replace_range(*start as usize..*end as usize, with);
    }
    let mut rewritten = String::with_capacity(library_text.len() + changed.len() + 1);
    rewritten.push_str(library_text);
    if !library_text.ends_with('\n') {
        rewritten.push('\n');
    }
    rewritten.push_str(&changed);
    let said = format!(
        "Engine of sdk {} at {}..{} as `{}`\nbody {} bytes -> {} bytes: {body}\ntween system: {}\ninput and pointer-event systems: {}\n{} bytes -> {} bytes",
        versions.join(", "),
        function.start,
        function.end,
        &text[function.start as usize..start as usize],
        end - start,
        body.len(),
        match &tween {
            Some((start, end, with)) => format!("body {} bytes -> {} bytes: {with}", end - start, with.len()),
            None => "left as it is".to_owned(),
        },
        if pointer.is_empty() {
            "left as they are".to_owned()
        } else {
            pointer
                .iter()
                .map(|(start, end, with)| format!("body {} bytes -> {} bytes: {with}", end - start, with.len()))
                .collect::<Vec<_>>()
                .join("; ")
        },
        text.len(),
        rewritten.len()
    );
    Ok(Rewritten {
        versions: versions.into_iter().map(str::to_owned).collect(),
        text: rewritten,
        said,
        tween: tween.is_some(),
        pointer: !pointer.is_empty(),
    })
}
