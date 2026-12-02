//! Text a desktop crash report may carry: the credentials `perf_output::scrub` knows replaced, and
//! the user's home folder, which names them, written `~`.

use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
    sync::OnceLock,
};

use perf_output::scrub::credentials;

/// `text` with its credentials replaced and the home folder written `~`.
pub(crate) fn private(text: &str) -> String {
    let text = credentials(text);
    match home_dir() {
        Some(home) => without_home(&text, home),
        None => text.into_owned(),
    }
}

/// The user's home folder, when it is long enough to name only itself.
pub(crate) fn home_dir() -> Option<&'static str> {
    static HOME: OnceLock<Option<String>> = OnceLock::new();
    HOME.get_or_init(|| {
        std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .ok()
            .map(|home| home.trim_end_matches(['/', '\\']).to_owned())
            .filter(|home| home.len() >= 4)
    })
    .as_deref()
}

/// `text` with `home` written `~`, as written and as `Debug` escapes a Windows path, in any case
/// on Windows.
pub(crate) fn without_home(text: &str, home: &str) -> String {
    let home = home.trim_end_matches(['/', '\\']);
    let mut text = text.to_owned();
    for form in [home.to_owned(), home.replace('\\', "\\\\")] {
        text = replace_path(&text, &form, cfg!(windows));
    }
    text
}

fn replace_path(text: &str, path: &str, any_case: bool) -> String {
    if !any_case {
        return text.replace(path, "~");
    }
    // ASCII lowering keeps every byte offset of `text`
    let lowered = text.to_ascii_lowercase();
    let path = path.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (at, _) in lowered.match_indices(&path) {
        if at < copied {
            continue;
        }
        out.push_str(&text[copied..at]);
        out.push('~');
        copied = at + path.len();
    }
    out.push_str(&text[copied..]);
    out
}

/// The whole lines in the last `bytes` of a log, each made [`private`]: a line cut at the start
/// could hide a credential's name from the scrubber.
pub(crate) fn log_tail(log: &Path, bytes: u64) -> Option<String> {
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer).ok()?;
    if start > 0 {
        let first_line_end = buffer
            .iter()
            .position(|&b| b == b'\n')
            .map_or(buffer.len(), |at| at + 1);
        buffer.drain(..first_line_end);
    }
    let mut text = String::with_capacity(buffer.len());
    for line in String::from_utf8_lossy(&buffer).lines() {
        text.push_str(&private(line));
        text.push('\n');
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The home folder is written `~` as written, as `Debug` escapes a Windows path, and in any
    // case where paths ignore it.
    #[test]
    fn the_home_folder_is_written_as_a_tilde() {
        assert_eq!(
            without_home(
                "config file loaded from \"/home/ada/.config/x\"",
                "/home/ada/"
            ),
            "config file loaded from \"~/.config/x\""
        );
        assert_eq!(
            replace_path(
                r#"loaded from "C:\\Users\\Ada\\x""#,
                r"C:\\Users\\Ada",
                false
            ),
            r#"loaded from "~\\x""#
        );
        assert_eq!(
            replace_path("C:\\USERS\\ADA\\x", "c:\\users\\ada", true),
            "~\\x"
        );
    }

    // The tail starts at a whole line, and every line loses its credentials.
    #[test]
    fn a_log_tail_starts_at_a_whole_line() {
        let dir = std::env::temp_dir().join(format!("private_text_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("run.log");
        std::fs::write(
            &log,
            "first {\"privateKey\":\"0xkey\"}\nsecond signature=\"0xsig\"\nthird\n",
        )
        .unwrap();
        let tail = log_tail(&log, 40).unwrap();
        assert!(!tail.contains("first"));
        assert!(tail.starts_with("second signature=\"REDACTED\"\n"));
        assert!(tail.ends_with("third\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
