//! Benchmark of `generate` and of the order-keeping JSON parser it uses for
//! a composite that defines a component of its own. A normal test run skips
//! it. Run it with:
//!
//! ```text
//! cargo test --release --manifest-path services/catalyst/Cargo.toml -p dcl-scene-authoring --lib -- --ignored --nocapture crdt_gen::bench
//! ```

use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use super::{generate, scene};
use crate::jsjson;

/// Prints the median, the minimum and the maximum of `runs` timed calls,
/// after one call that is not timed.
fn report(case: &str, runs: usize, mut call: impl FnMut()) {
    call();
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            call();
            start.elapsed()
        })
        .collect();
    times.sort_unstable();
    println!(
        "bench {case}: median_ns={} min_ns={} max_ns={} runs={runs}",
        times[runs / 2].as_nanos(),
        times[0].as_nanos(),
        times[runs - 1].as_nanos(),
    );
}

/// A composite of two core components on 700 entities each.
fn core_composite() -> String {
    let (mut transforms, mut visibilities) = (String::new(), String::new());
    for entity in 512..1212 {
        let comma = if entity == 512 { "" } else { "," };
        write!(
            transforms,
            r#"{comma}"{entity}":{{"json":{{"position":{{"x":{entity}.5,"y":0,"z":8}},"scale":{{"x":1,"y":1,"z":1}},"rotation":{{"x":0,"y":0,"z":0,"w":1}},"parent":0}}}}"#
        )
        .unwrap();
        write!(
            visibilities,
            r#"{comma}"{entity}":{{"json":{{"visible":{}}}}}"#,
            entity % 2 == 0
        )
        .unwrap();
    }
    format!(
        r#"{{"version":1,"components":[{{"name":"core::Transform","data":{{{transforms}}}}},{{"name":"core::VisibilityComponent","data":{{{visibilities}}}}}]}}"#
    )
}

/// `"<prefix>0":<value 0>, ...` for `unique` keys, then the first `repeated`
/// of them again.
fn members(unique: usize, repeated: usize, value: impl Fn(usize) -> String) -> String {
    (0..unique)
        .chain(0..repeated)
        .map(|i| format!(r#""p{i}":{}"#, value(i)))
        .collect::<Vec<_>>()
        .join(",")
}

/// A composite with one component of its own: a map of 1,024 properties, of
/// which the schema names the first 512 a second time.
fn custom_composite() -> String {
    let properties = members(1024, 512, |_| {
        r#"{"type":"integer","serializationType":"int32"}"#.to_string()
    });
    let values = members(1024, 0, |i| i.to_string());
    format!(
        r#"{{"version":1,"components":[{{"name":"custom::Wide","jsonSchema":{{"type":"object","serializationType":"map","properties":{{{properties}}}}},"data":{{"512":{{"json":{{{values}}}}}}}}}]}}"#
    )
}

#[test]
#[ignore = "benchmark"]
fn composites_to_crdt() {
    let core = scene(&[("main.composite", &core_composite())]);
    report("generate, 1,400 values of core components", 15, || {
        let generated = generate(black_box(&core)).unwrap().unwrap();
        black_box(generated.bytes);
    });

    let fixtures = [
        include_str!("../../testdata/opera-main.composite"),
        include_str!("../../testdata/gather-main.composite"),
        include_str!("../../testdata/gather2-main.composite"),
        include_str!("../../testdata/museum-main.composite"),
    ]
    .map(|composite| scene(&[("assets/scene/main.composite", composite)]));
    report("generate, the four scene fixtures", 15, || {
        for files in &fixtures {
            let generated = generate(black_box(files)).unwrap().unwrap();
            black_box(generated.bytes);
        }
    });

    let custom = scene(&[("main.composite", &custom_composite())]);
    report(
        "generate, own component of 1,024 properties, 512 named twice",
        15,
        || {
            let generated = generate(black_box(&custom)).unwrap().unwrap();
            black_box(generated.bytes);
        },
    );
}

#[test]
#[ignore = "benchmark"]
fn objects_with_repeated_keys() {
    // 48 keys: a size between two powers of two, near the count from which
    // the parser stops comparing a key with each key before it.
    for unique in [8, 16, 32, 48, 64, 128, 256, 512, 1024] {
        for repeated in [0, unique / 2] {
            let text = format!("{{{}}}", members(unique, repeated, |i| i.to_string()));
            // About the same number of keys in each timed call.
            let times = 16_384 / unique;
            report(
                &format!("jsjson::parse, {unique} keys, {repeated} of them twice, {times} times"),
                15,
                || {
                    for _ in 0..times {
                        black_box(jsjson::parse(black_box(&text)).unwrap());
                    }
                },
            );
        }
    }
}
