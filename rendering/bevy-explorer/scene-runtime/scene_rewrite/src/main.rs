use std::process::ExitCode;

use scene_rewrite::{carried, census, core, fit, seams};

const USAGE: &str = "usage:
  scene_rewrite learn <the sdk, names kept> <sdk version> <tables>
  scene_rewrite learn-carried <a library, names kept> <its file> <name@version> <tables>
  scene_rewrite rewrite <bundle> <tables> <library> <out> [--core-writes-ui] [--no-composite-number] [--takes-the-fix] [--no-authoritative-puts]
  scene_rewrite pack <tables> <out>
checks:
  scene_rewrite seams <bundle> <the bundle, names kept> <the sdk, names kept>
  scene_rewrite counted <bundle> <the sdk, names kept> <out>
  scene_rewrite census <bundle> [<prints>]
  scene_rewrite missing <bundle> <the sdk, names kept>
  scene_rewrite carried <bundle> <a library, names kept> <its file>";

fn main() -> ExitCode {
    let arguments = std::env::args().skip(1).collect::<Vec<_>>();
    let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    let odd = core::Odd {
        core_writes_ui: arguments.contains(&"--core-writes-ui"),
        no_composite_number: arguments.contains(&"--no-composite-number"),
        takes_the_fix: arguments.contains(&"--takes-the-fix"),
        no_authoritative_puts: arguments.contains(&"--no-authoritative-puts"),
    };
    let plain = arguments
        .iter()
        .copied()
        .filter(|argument| !argument.starts_with("--"))
        .collect::<Vec<_>>();
    let done = match plain.as_slice() {
        ["learn", reference, version, tables] => core::learn(reference, version, tables),
        ["learn-carried", reference, file, release, tables] => {
            carried::learn(reference, file, release, tables)
        }
        ["rewrite", bundle, tables, library, out] => {
            core::rewrite(bundle, tables, library, out, odd)
        }
        ["pack", tables, out] => core::Tables::packed(tables).and_then(|packed| {
            std::fs::write(out, packed).map_err(|error| format!("{out}: {error}"))
        }),
        ["seams", bundle, labels, reference] => seams::report(bundle, labels, reference),
        ["counted", bundle, reference, out] => fit::counted(bundle, reference, out),
        ["census", bundle] => census::census(bundle, None),
        ["census", bundle, prints] => census::census(bundle, Some(prints)),
        ["missing", bundle, reference] => census::missing(bundle, reference),
        ["carried", bundle, reference, file] => carried::report(bundle, reference, file),
        _ => Err(USAGE.to_owned()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            // a bundle left as it is, and not a failure of the tool
            if error.starts_with("not rewritten") {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
