//! Private remotes: URL prefixes whose files belong to one account (a builder collection's
//! unpublished items, read through a grant in the path). Their bytes stay out of every cache and
//! shared download, a failure is not remembered, and their URLs are redacted wherever printed.

use std::borrow::Cow;

use common::sync::{MutexExt, RwLockExt};

/// The most denied bases kept until the self-preview session takes them.
const MAX_DENIED: usize = 64;

#[derive(Default)]
pub(crate) struct PrivateRemotes {
    prefixes: std::sync::RwLock<Vec<String>>,
    state: std::sync::Mutex<State>,
}

#[derive(Default)]
struct State {
    denied: Vec<String>,
    ok: u64,
    refused: u64,
}

/// Reads of private remotes since launch, for diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrivateReads {
    pub ok: u64,
    pub denied: u64,
}

fn normalised(url: &str) -> Option<String> {
    url::Url::parse(url).ok().map(|url| url.to_string())
}

impl PrivateRemotes {
    pub(crate) fn add_prefix(&self, prefix: &str) {
        let Some(prefix) = normalised(prefix) else {
            return;
        };
        let mut prefixes = self.prefixes.write_ignore_poison();
        if !prefixes.contains(&prefix) {
            prefixes.push(prefix);
        }
    }

    /// The registered prefix `remote` (a normalised URL) sits under.
    fn prefix_of(&self, remote: &str) -> Option<String> {
        self.prefixes
            .read_ignore_poison()
            .iter()
            .find(|prefix| remote.starts_with(prefix.as_str()))
            .cloned()
    }

    pub(crate) fn is_private(&self, remote: &str) -> bool {
        self.prefix_of(remote).is_some()
    }

    /// `remote` for logs and error strings: a private one keeps its prefix and last segment.
    pub(crate) fn display<'a>(&self, remote: &'a str) -> Cow<'a, str> {
        match self.prefix_of(remote) {
            Some(prefix) => {
                let last = remote.rsplit('/').next().unwrap_or_default();
                Cow::Owned(format!("{prefix}…/{last}"))
            }
            None => Cow::Borrowed(remote),
        }
    }

    /// `text` with every copy of `remote` redacted, when `remote` is private: a client error's
    /// own message names the URL too.
    pub(crate) fn redact(&self, remote: &str, text: String) -> String {
        match self.display(remote) {
            Cow::Owned(shown) => text.replace(remote, &shown),
            Cow::Borrowed(_) => text,
        }
    }

    pub(crate) fn record(&self, remote: &str, status: Option<u16>) {
        if !self.is_private(remote) {
            return;
        }
        let mut state = self.state.lock_ignore_poison();
        match status {
            None => state.ok += 1,
            Some(401) => {
                state.refused += 1;
                // the files' base: the remote without its hash
                let base = match remote.rfind('/') {
                    Some(at) => remote[..=at].to_owned(),
                    None => return,
                };
                if !state.denied.contains(&base) && state.denied.len() < MAX_DENIED {
                    state.denied.push(base);
                }
            }
            Some(_) => (),
        }
    }

    pub(crate) fn take_denied(&self) -> Vec<String> {
        std::mem::take(&mut self.state.lock_ignore_poison().denied)
    }

    pub(crate) fn reads(&self) -> PrivateReads {
        let state = self.state.lock_ignore_poison();
        PrivateReads {
            ok: state.ok,
            denied: state.refused,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "https://builder-api.example.test/v1/storage/";
    const GRANTED: &str =
        "https://builder-api.example.test/v1/storage/preview/v1.payload.mac/contents/bafyfile";

    fn remotes() -> PrivateRemotes {
        let remotes = PrivateRemotes::default();
        remotes.add_prefix(PREFIX);
        remotes
    }

    #[test]
    fn only_urls_under_a_registered_prefix_are_private() {
        let remotes = remotes();
        assert!(remotes.is_private(GRANTED));
        assert!(!remotes.is_private("https://builder-api.example.test/v1/collections/x/items"));
        assert!(!remotes.is_private("https://other.example.test/v1/storage/contents/bafyfile"));
        assert!(!PrivateRemotes::default().is_private(GRANTED));
    }

    #[test]
    fn a_private_url_is_redacted_and_a_public_one_kept() {
        let remotes = remotes();
        let shown = remotes.display(GRANTED);
        assert!(!shown.contains("v1.payload.mac"), "{shown}");
        assert!(
            shown.starts_with(PREFIX) && shown.ends_with("/bafyfile"),
            "{shown}"
        );
        let public = "https://peer.example.test/content/contents/bafyfile";
        assert_eq!(remotes.display(public), public);

        let message = remotes.redact(
            GRANTED,
            format!("failed to retrieve `{GRANTED}`: error sending request for url ({GRANTED})"),
        );
        assert!(!message.contains("v1.payload.mac"), "{message}");
        assert_eq!(message.matches("/bafyfile").count(), 2, "{message}");
        let kept = format!("failed to retrieve `{public}`");
        assert_eq!(remotes.redact(public, kept.clone()), kept);
    }

    #[test]
    fn a_401_reports_its_base_once_and_other_answers_none() {
        let remotes = remotes();
        remotes.record(GRANTED, Some(401));
        remotes.record(
            "https://builder-api.example.test/v1/storage/preview/v1.payload.mac/contents/other",
            Some(401),
        );
        remotes.record(GRANTED, Some(404));
        remotes.record(GRANTED, None);
        remotes.record("https://peer.example.test/contents/x", Some(401));
        assert_eq!(
            remotes.take_denied(),
            ["https://builder-api.example.test/v1/storage/preview/v1.payload.mac/contents/"]
        );
        assert!(remotes.take_denied().is_empty());
        assert_eq!(remotes.reads(), PrivateReads { ok: 1, denied: 2 });
    }
}
