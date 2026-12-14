//! Downloads that failed, by url: a repeat request is answered with the failure instead of
//! going out again. A failed download reads as a [`DownloadFailed`], which says whether asking
//! again may pass ([`may_pass_on_retry`]).

use std::{collections::HashMap, fmt};

use bevy::asset::{io::AssetReaderError, AssetLoadError};
use reqwest::StatusCode;
use web_time::{Duration, Instant};

/// The error a failed download reads as: its message, and whether asking again may pass.
#[derive(Debug)]
pub struct DownloadFailed {
    message: String,
    may_pass: bool,
}

impl DownloadFailed {
    /// The reader error of a download that failed with `message`.
    pub fn reader_error(message: String, may_pass: bool) -> AssetReaderError {
        AssetReaderError::Io(std::sync::Arc::new(std::io::Error::other(Self {
            message,
            may_pass,
        })))
    }
}

impl fmt::Display for DownloadFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for DownloadFailed {}

/// Whether a load that failed with `error` may pass when asked again: its file could not be
/// downloaded for a reason that may pass (a connection error, a timeout or stall, a body that
/// could not be read, a status [`is_definitive`] does not cover). Every other failure is not
/// one: a definitive status, a body read to its end that does not hash to its name, a file that
/// downloaded and does not parse, a file that is not there. Neither is a file a loader reads for
/// itself, such as a glTF's external buffer: the loader's error does not let the download's be
/// read.
pub fn may_pass_on_retry(error: &AssetLoadError) -> bool {
    let AssetLoadError::AssetReaderError(AssetReaderError::Io(error)) = error else {
        return false;
    };
    error
        .get_ref()
        .and_then(|error| error.downcast_ref::<DownloadFailed>())
        .is_some_and(|failed| failed.may_pass)
}

/// How long any failure is answered from memory before its url is asked for again.
pub const RETRY_AFTER: Duration = Duration::from_secs(10);

/// Most urls held at once.
pub(crate) const LIMIT: usize = 4096;

/// A client error about the url itself, which asking again does not change. Every other status
/// keeps the retry window: 401, 403 and 407 come from a CDN, firewall or proxy; 408, 421, 425 and
/// 429 ask to come back later or on another connection; 409, 413, 423 and 431 are about the
/// request or the server's state.
pub(crate) fn is_definitive(status: StatusCode) -> bool {
    matches!(status.as_u16(), 400 | 404 | 405 | 410 | 414 | 451)
}

/// Why a request is answered from memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Repeat {
    /// It failed less than [`RETRY_AFTER`] ago.
    Recent,
    /// Its server answered this definitive status for a content hash earlier this session.
    Session(StatusCode),
}

struct Failed {
    at: Instant,
    session: Option<StatusCode>,
    /// whether asking again may pass, as the failure's [`DownloadFailed`] says
    may_pass: bool,
}

pub(crate) struct FailedRemotes {
    entries: HashMap<String, Failed>,
    limit: usize,
}

impl Default for FailedRemotes {
    fn default() -> Self {
        Self::with_limit(LIMIT)
    }
}

impl FailedRemotes {
    fn with_limit(limit: usize) -> Self {
        Self {
            entries: HashMap::new(),
            limit,
        }
    }

    /// Remember that `remote` failed at `now`; `session` is the definitive status that keeps it
    /// for the session. Asking again may pass unless `session` says otherwise.
    #[cfg(test)]
    pub(crate) fn record(&mut self, remote: String, session: Option<StatusCode>, now: Instant) {
        self.record_failure(remote, session, session.is_none(), now);
    }

    /// [`Self::record`], saying whether asking again may pass: a definitive status that does not
    /// keep the url for the session (a read not keyed by a content hash) says it does not.
    pub(crate) fn record_failure(
        &mut self,
        remote: String,
        session: Option<StatusCode>,
        may_pass: bool,
        now: Instant,
    ) {
        let session =
            session.or_else(|| self.entries.get(&remote).and_then(|failed| failed.session));
        let may_pass = may_pass && session.is_none();
        if !self.entries.contains_key(&remote) && self.entries.len() >= self.limit {
            self.entries
                .retain(|_, failed| failed.session.is_some() || !expired(failed.at, now));
            if self.entries.len() >= self.limit {
                // a short-lived entry goes first: a session entry is the costlier one to lose
                let oldest = self
                    .entries
                    .iter()
                    .min_by_key(|(_, failed)| (failed.session.is_some(), failed.at))
                    .map(|(url, _)| url.clone());
                if let Some(oldest) = oldest {
                    self.entries.remove(&oldest);
                }
            }
        }
        self.entries.insert(
            remote,
            Failed {
                at: now,
                session,
                may_pass,
            },
        );
    }

    /// Whether asking again for `remote`, which failed, may pass; false for a url not held.
    pub(crate) fn may_pass(&self, remote: &str) -> bool {
        self.entries
            .get(remote)
            .is_some_and(|failed| failed.may_pass)
    }

    /// Whether `remote` is answered from memory at `now`. A session entry answers only a
    /// `content` read (one keyed by hash); any other read of the url treats it as a short-lived
    /// one and leaves it in place. An expired short-lived entry is dropped.
    pub(crate) fn repeat(&mut self, remote: &str, now: Instant, content: bool) -> Option<Repeat> {
        let failed = self.entries.get(remote)?;
        if let Some(status) = failed.session {
            if content {
                return Some(Repeat::Session(status));
            }
            return (!expired(failed.at, now)).then_some(Repeat::Recent);
        }
        if !expired(failed.at, now) {
            return Some(Repeat::Recent);
        }
        self.entries.remove(remote);
        None
    }

    pub(crate) fn forget(&mut self, remote: &str) {
        self.entries.remove(remote);
    }

    /// Urls answered as missing for the rest of the session.
    pub(crate) fn session_len(&self) -> usize {
        self.entries
            .values()
            .filter(|failed| failed.session.is_some())
            .count()
    }
}

fn expired(at: Instant, now: Instant) -> bool {
    now.checked_duration_since(at).unwrap_or_default() > RETRY_AFTER
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://a/contents/x";

    fn code(n: u16) -> StatusCode {
        StatusCode::from_u16(n).unwrap()
    }

    #[test]
    fn only_client_errors_about_the_url_are_definitive() {
        for n in [400, 404, 405, 410, 414, 451] {
            assert!(is_definitive(code(n)), "{n}");
        }
        for n in [
            401, 403, 407, 408, 409, 413, 421, 423, 425, 429, 431, 500, 502, 503, 504,
        ] {
            assert!(!is_definitive(code(n)), "{n}");
        }
    }

    #[test]
    fn a_later_short_lived_failure_keeps_a_session_entry() {
        let t0 = Instant::now();
        let mut failed = FailedRemotes::default();
        failed.record(URL.into(), Some(StatusCode::NOT_FOUND), t0);
        failed.record(URL.into(), None, t0 + Duration::from_secs(1));
        assert_eq!(
            failed.repeat(URL, t0 + Duration::from_secs(3600), true),
            Some(Repeat::Session(StatusCode::NOT_FOUND))
        );
        assert_eq!(failed.session_len(), 1);
    }

    #[test]
    fn a_definitive_failure_is_answered_for_the_session() {
        let t0 = Instant::now();
        let mut failed = FailedRemotes::default();
        failed.record(URL.into(), Some(StatusCode::NOT_FOUND), t0);
        let later = t0 + Duration::from_secs(3600);
        assert_eq!(
            failed.repeat(URL, later, true),
            Some(Repeat::Session(StatusCode::NOT_FOUND))
        );
        assert_eq!(
            failed.repeat(URL, later, true),
            Some(Repeat::Session(StatusCode::NOT_FOUND))
        );
        assert_eq!(failed.session_len(), 1);
    }

    #[test]
    fn a_session_failure_answers_other_reads_only_within_the_retry_window() {
        let t0 = Instant::now();
        let mut failed = FailedRemotes::default();
        failed.record(URL.into(), Some(StatusCode::NOT_FOUND), t0);
        assert_eq!(
            failed.repeat(URL, t0 + Duration::from_secs(5), false),
            Some(Repeat::Recent)
        );
        assert_eq!(
            failed.repeat(URL, t0 + Duration::from_secs(11), false),
            None
        );
        assert_eq!(
            failed.repeat(URL, t0 + Duration::from_secs(11), true),
            Some(Repeat::Session(StatusCode::NOT_FOUND))
        );
        assert_eq!(failed.session_len(), 1);
    }

    #[test]
    fn other_failures_are_asked_for_again_after_the_retry_window() {
        let t0 = Instant::now();
        let url = "https://a/x";
        let mut failed = FailedRemotes::default();
        failed.record(url.into(), None, t0);
        assert_eq!(
            failed.repeat(url, t0 + Duration::from_secs(10), true),
            Some(Repeat::Recent)
        );
        assert_eq!(failed.repeat(url, t0 + Duration::from_secs(11), true), None);
        assert_eq!(failed.repeat(url, t0 + Duration::from_secs(1), true), None);
        assert_eq!(failed.session_len(), 0);
    }

    #[test]
    fn forget_drops_a_session_failure() {
        let t0 = Instant::now();
        let mut failed = FailedRemotes::default();
        failed.record(URL.into(), Some(StatusCode::NOT_FOUND), t0);
        failed.forget(URL);
        assert_eq!(failed.repeat(URL, t0, true), None);
    }

    #[test]
    fn the_map_stays_within_its_limit() {
        let t0 = Instant::now();
        let secs = |n| t0 + Duration::from_secs(n);
        let nf = Some(StatusCode::NOT_FOUND);
        let session = Some(Repeat::Session(StatusCode::NOT_FOUND));
        let mut failed = FailedRemotes::with_limit(3);
        failed.record("a".into(), None, t0);
        failed.record("b".into(), None, t0);
        failed.record("c".into(), nf, t0);

        failed.record("d".into(), nf, secs(11));
        assert_eq!(failed.entries.len(), 2);
        assert_eq!(failed.repeat("c", secs(11), true), session);
        assert_eq!(failed.repeat("d", secs(11), true), session);

        failed.record("e".into(), nf, secs(12));
        failed.record("f".into(), nf, secs(13));
        assert_eq!(failed.entries.len(), 3);
        assert_eq!(failed.repeat("c", secs(13), true), None);
        for url in ["d", "e", "f"] {
            assert_eq!(failed.repeat(url, secs(13), true), session, "{url}");
        }

        failed.record("f".into(), nf, secs(14));
        assert_eq!(failed.entries.len(), 3);
        assert_eq!(failed.repeat("d", secs(14), true), session);
    }

    #[test]
    fn a_full_map_drops_a_short_lived_entry_before_a_session_entry() {
        let t0 = Instant::now();
        let secs = |n| t0 + Duration::from_secs(n);
        let nf = Some(StatusCode::NOT_FOUND);
        let session = Some(Repeat::Session(StatusCode::NOT_FOUND));
        let mut failed = FailedRemotes::with_limit(3);
        failed.record("a".into(), nf, t0);
        failed.record("b".into(), nf, secs(1));
        failed.record("c".into(), None, secs(2));

        failed.record("d".into(), nf, secs(3));
        assert_eq!(failed.entries.len(), 3);
        assert_eq!(failed.repeat("a", secs(3), true), session);
        assert_eq!(failed.repeat("b", secs(3), true), session);
        assert_eq!(failed.repeat("c", secs(3), true), None);
    }
}
