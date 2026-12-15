#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum DisconnectReason {
    Graceful = 1,

    AuthTimeout = 2,

    AuthFailed = 3,

    DuplicateSession = 4,

    Banned = 5,

    ServerFull = 6,

    PreAuthIpLimitExhausted = 7,

    PreAuthBudgetExhausted = 8,

    InputRateExceeded = 9,

    DiscreteEventRateExceeded = 10,

    InvalidInputField = 11,

    InvalidEmoteField = 12,

    InvalidTeleportField = 13,

    HandshakeReplayRejected = 14,

    InvalidHandshakeField = 15,

    PacketCorrupted = 16,

    IpConnectionLimitExceeded = 17,

    SceneListenerIpLimitExceeded = 18,

    InvalidSceneListenerField = 19,

    /// A presented scene-listener grant was malformed, expired, wrongly signed or bound, or the
    /// handshake AoI fell outside it.
    SceneListenerGrantRejected = 20,
}

impl DisconnectReason {
    /// Every reason, in code order (1 to 20).
    pub const ALL: [DisconnectReason; 20] = [
        DisconnectReason::Graceful,
        DisconnectReason::AuthTimeout,
        DisconnectReason::AuthFailed,
        DisconnectReason::DuplicateSession,
        DisconnectReason::Banned,
        DisconnectReason::ServerFull,
        DisconnectReason::PreAuthIpLimitExhausted,
        DisconnectReason::PreAuthBudgetExhausted,
        DisconnectReason::InputRateExceeded,
        DisconnectReason::DiscreteEventRateExceeded,
        DisconnectReason::InvalidInputField,
        DisconnectReason::InvalidEmoteField,
        DisconnectReason::InvalidTeleportField,
        DisconnectReason::HandshakeReplayRejected,
        DisconnectReason::InvalidHandshakeField,
        DisconnectReason::PacketCorrupted,
        DisconnectReason::IpConnectionLimitExceeded,
        DisconnectReason::SceneListenerIpLimitExceeded,
        DisconnectReason::InvalidSceneListenerField,
        DisconnectReason::SceneListenerGrantRejected,
    ];

    pub fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Default)]
pub struct BanList {
    banned: std::collections::HashSet<String>,
}

impl BanList {
    pub fn new() -> Self {
        Self::default()
    }

    fn normalize(wallet: &str) -> String {
        let trimmed = wallet.trim();
        let with_prefix = if trimmed
            .get(..2)
            .is_some_and(|p| p.eq_ignore_ascii_case("0x"))
        {
            trimmed.to_string()
        } else {
            format!("0x{trimmed}")
        };
        with_prefix.to_lowercase()
    }

    pub fn is_banned(&self, wallet: &str) -> bool {
        self.banned.contains(&Self::normalize(wallet))
    }

    pub fn replace<I, S>(&mut self, addresses: I) -> Vec<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let next: std::collections::HashSet<String> = addresses
            .into_iter()
            .map(|a| Self::normalize(a.as_ref()))
            .collect();
        let newly_banned: Vec<String> = next
            .iter()
            .filter(|w| !self.banned.contains(*w))
            .cloned()
            .collect();
        self.banned = next;
        newly_banned
    }
}

/// Source IPs of trusted infrastructure: the operator's one statement that a host is trusted,
/// which exempts it from the scene-listener parcel budget. Entries and queries share one canonical
/// form, so a dotted entry matches a peer the transport reported as v4-mapped IPv6, and IPv6
/// spellings differing only in case or zero-run compression are one entry. A peer whose address
/// is empty or unparseable never matches.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct IpWhitelist {
    entries: std::collections::HashSet<std::net::IpAddr>,
}

impl IpWhitelist {
    pub fn new() -> Self {
        Self::default()
    }

    /// Comma-separated exact addresses; blank is the empty list and blank entries are dropped.
    /// An entry that is not an address (a CIDR, a hostname, a typo) is an error naming it, since
    /// it could never match and would silently exempt nobody.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let mut entries = std::collections::HashSet::new();
        for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let ip = entry
                .parse::<std::net::IpAddr>()
                .map_err(|e| format!("`{entry}`: {e}"))?;
            entries.insert(ip.to_canonical());
        }
        Ok(Self { entries })
    }

    pub fn contains(&self, ip: &str) -> bool {
        ip.trim()
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| self.entries.contains(&ip.to_canonical()))
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The entries in the canonical form they match against, sorted for a stable log line.
    pub fn entries(&self) -> Vec<std::net::IpAddr> {
        let mut entries: Vec<_> = self.entries.iter().copied().collect();
        entries.sort_unstable();
        entries
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayRejection {
    Duplicate,
    Forgotten,
    Capacity,
    SourceQuota,
    WhitelistedQuota,
    WalletQuota,
    FutureDated,
    Storage,
}

/// A live `(wallet, timestamp)` pair: its signed time and, when this process admitted it, the
/// sources ([`replay_sources`]) it counts against. Pairs read back from the journal have none.
struct ReplayEntry {
    signed_ms: i64,
    sources: Vec<String>,
}

type ReplayEntries = std::collections::HashMap<(String, String), ReplayEntry>;

/// Live replay entries one source may hold. Each lives at most two freshness windows, so this is
/// far above what the clients behind one address sign, and one source can take only a small part
/// of the table.
pub const DEFAULT_REPLAY_ENTRIES_PER_SOURCE: usize = 256;

/// Live replay entries one wallet may hold. A client signs a new timestamp for every connection
/// attempt; its fastest honest cadence is the reconnect after an accepted connection drops (about
/// 3 s, less a fifth of jitter), about 25 per freshness window, while failed attempts back off from
/// 1 s, doubling. This leaves room above that. The per-source and whitelisted quotas are the
/// primary bounds on the table, since a wallet costs nothing to create; this one is defense in
/// depth that keeps a single wallet to a small part of the table whatever its sources.
pub const DEFAULT_REPLAY_ENTRIES_PER_WALLET: usize = 32;

/// Live replay entries all whitelisted sources may hold together. Every peer is given its source
/// address at connect, and only whitelisted ones reach the table without a counted source, so they
/// share this one bucket. It is about half the production table, generous for trusted
/// infrastructure, and leaves the rest of the table to everyone else.
pub const DEFAULT_REPLAY_ENTRIES_WHITELISTED: usize = 4096;

/// The `entries_by_source` key of the whitelisted bucket; it cannot collide with a
/// [`replay_sources`] key, which is an IP address or an IPv6 prefix.
const WHITELISTED_REPLAY_SOURCE: &str = "whitelisted";

/// Prefix of the IPv6 site a peer is also counted against, so addresses spread over the /64s of
/// one allocation share one quota, as the clients behind one IPv4 address do. A provider that
/// places many subscribers in one /48 therefore shares one quota, like an IPv4 carrier NAT.
pub const IPV6_REPLAY_SITE_PREFIX_BITS: u32 = 48;

/// The sources a peer address counts against: its `client_ip::source_key` (the IPv4 address, or
/// the IPv6 /64) and, for IPv6, its /48 site.
fn replay_sources(ip: &str) -> Vec<String> {
    let mut sources = vec![crate::shared::client_ip::source_key(ip)];
    if let Ok(std::net::IpAddr::V6(v6)) = ip.parse::<std::net::IpAddr>()
        && v6.to_ipv4_mapped().is_none()
    {
        let mask = u128::MAX << (128 - IPV6_REPLAY_SITE_PREFIX_BITS);
        let site = std::net::Ipv6Addr::from(u128::from(v6) & mask);
        sources.push(format!("{site}/{IPV6_REPLAY_SITE_PREFIX_BITS}"));
    }
    sources
}

/// How the journal's absence is treated when it is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayContinuity {
    /// A standalone file: its directory and an empty journal are created on first start.
    Standalone,
    /// A journal on a retained volume: a missing directory, a missing journal or one without a
    /// floor record leaves its continuity unverified, and opening it fails.
    Retained,
    /// As `Retained`, but a missing journal is created with a floor of
    /// [`RETAINED_INITIAL_FLOOR_WINDOWS`] freshness windows past the wall clock.
    InitializeRetained,
}

/// The journal's name inside a retained replay-state directory; its lock and compaction files
/// are siblings.
pub const RETAINED_REPLAY_JOURNAL: &str = "journal.tsv";

/// How many freshness windows past the wall clock the floor of a newly initialized retained
/// journal lies. Once its previous writer has stopped, the previous instance admitted nothing
/// signed later than its own clock plus one window; the second window covers a replacement host
/// whose clock runs behind that instance's by up to one more. Nothing at or below the floor is
/// admitted, so admission stays closed until the wall clock passes it.
pub const RETAINED_INITIAL_FLOOR_WINDOWS: i64 = 2;

/// One write to the replay journal, in the order the event loop issued it.
enum JournalJob {
    /// One record line.
    Append(String),
    /// The whole journal, replacing the file: the floor and every live pair.
    Compact(String),
}

/// How far the journal writer has got: every job up to `durable_through` (counted from 1 in
/// issue order) is on disk, and `failed` is set once a write failed, after which it writes
/// nothing more.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JournalProgress {
    pub durable_through: u64,
    pub failed: bool,
}

/// The journal file, owned by the writer thread once the journal is open.
struct ReplayJournalFile {
    path: std::path::PathBuf,
    file: std::fs::File,
    _lock: std::fs::File,
}

impl ReplayJournalFile {
    #[cfg(unix)]
    fn sync_parent(path: &std::path::Path) -> std::io::Result<()> {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::File::open(parent)?.sync_all()
    }

    #[cfg(not(unix))]
    fn sync_parent(_path: &std::path::Path) -> std::io::Result<()> {
        Ok(())
    }

    /// Opens the journal at `path` under its exclusive lock and reads it back. A standalone
    /// journal is created, with its directory, when absent. A retained one never is: its
    /// directory must already exist, and a missing journal is refused unless `continuity` asks
    /// to initialize it, which writes `initial_floor_ms` as its first record. A retained journal
    /// without a floor record is refused too, because every journal Pulse writes starts with one.
    /// A last line without its newline is a batch a crash interrupted before its sync, so no
    /// handshake waited on it: it is left out, and every complete line must parse. The file is
    /// not edited here; the startup compaction rewrites it without that line.
    fn open(
        path: impl AsRef<std::path::Path>,
        continuity: ReplayContinuity,
        initial_floor_ms: i64,
    ) -> std::io::Result<(Self, ReplayEntries, i64)> {
        use std::io::Read as _;

        let path = path.as_ref().to_path_buf();
        let retained = continuity != ReplayContinuity::Standalone;
        if !retained
            && let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let lock_path = path.with_extension("replay-journal.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)?;
        lock.try_lock()?;
        // Checked under the lock, so two initializers cannot both find the journal missing.
        if retained && !path.try_exists()? {
            if continuity != ReplayContinuity::InitializeRetained {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "the retained replay journal is missing; its continuity is unverified",
                ));
            }
            replace_atomically(&path, &format!("F\t{initial_floor_ms}\n"))?;
            tracing::warn!(
                floor_ms = initial_floor_ms,
                "initialized the retained Pulse replay journal; handshakes signed at or before its floor are refused"
            );
        }
        let mut readable = std::fs::OpenOptions::new()
            .create(!retained)
            .read(true)
            .append(true)
            .open(&path)?;
        Self::sync_parent(&path)?;
        let mut bytes = Vec::new();
        readable.read_to_end(&mut bytes)?;
        let complete = bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |end| end + 1);
        if complete < bytes.len() {
            tracing::warn!(
                torn_bytes = bytes.len() - complete,
                "ignoring an unfinished last replay-journal line"
            );
            bytes.truncate(complete);
        }
        let text = String::from_utf8(bytes).map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the replay journal is not valid UTF-8",
            )
        })?;
        let mut seen = std::collections::HashMap::new();
        let mut forgotten_through_ms = i64::MIN;
        let mut has_floor = false;
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            let fields: Vec<_> = line.split('\t').collect();
            match fields.as_slice() {
                ["F", through] => {
                    let through = through.parse::<i64>().map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "invalid replay-journal floor",
                        )
                    })?;
                    forgotten_through_ms = forgotten_through_ms.max(through);
                    has_floor = true;
                }
                ["S", signed_ms, wallet, timestamp]
                    if !wallet.is_empty()
                        && !wallet.contains(char::is_whitespace)
                        && !timestamp.is_empty()
                        && !timestamp.contains(char::is_whitespace) =>
                {
                    let signed_ms = signed_ms.parse::<i64>().map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "invalid replay-journal timestamp",
                        )
                    })?;
                    if timestamp.parse::<i64>().ok() != Some(signed_ms) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "inconsistent replay-journal timestamp",
                        ));
                    }
                    seen.insert(
                        (wallet.to_string(), timestamp.to_string()),
                        ReplayEntry {
                            signed_ms,
                            sources: Vec::new(),
                        },
                    );
                }
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid replay-journal record",
                    ));
                }
            }
        }
        if retained && !has_floor {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "the retained replay journal has no floor record; its continuity is unverified",
            ));
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        Ok((
            Self {
                path,
                file,
                _lock: lock,
            },
            seen,
            forgotten_through_ms,
        ))
    }

    /// Writes one batch with a single sync. Appends issued before a compaction are already in
    /// the compacted contents, so they are not written separately.
    fn write_batch(&mut self, batch: Vec<JournalJob>) -> std::io::Result<()> {
        use std::io::Write as _;

        let mut appended = String::new();
        for job in batch {
            match job {
                JournalJob::Append(line) => appended.push_str(&line),
                JournalJob::Compact(contents) => {
                    appended.clear();
                    self.compact(&contents)?;
                }
            }
        }
        if !appended.is_empty() {
            self.file.write_all(appended.as_bytes())?;
            self.file.sync_data()?;
        }
        Ok(())
    }

    fn compact(&mut self, contents: &str) -> std::io::Result<()> {
        replace_atomically(&self.path, contents)?;
        self.file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        Ok(())
    }

    /// The writer thread: waits for a job, takes every job queued behind it as one batch, and
    /// writes the batch with one sync, so concurrent handshakes share a sync. `gate`, used by
    /// tests only, must release each batch with a [`WriterStep`]; a closed gate stops the writer
    /// as a crash would, before the batch is written.
    fn write_jobs(
        mut self,
        jobs: std::sync::mpsc::Receiver<JournalJob>,
        progress: tokio::sync::watch::Sender<JournalProgress>,
        gate: Option<std::sync::mpsc::Receiver<WriterStep>>,
    ) {
        let _panic = ReportPanic(&progress);
        let mut durable_through = 0u64;
        while let Ok(first) = jobs.recv() {
            let gated = match gate.as_ref().map(std::sync::mpsc::Receiver::recv) {
                None | Some(Ok(WriterStep::Write)) => Ok(()),
                Some(Ok(WriterStep::Fail)) => {
                    Err(std::io::Error::other("injected journal write failure"))
                }
                Some(Ok(WriterStep::Panic)) => panic!("injected journal writer panic"),
                Some(Err(_)) => return,
            };
            let batch: Vec<_> = std::iter::once(first).chain(jobs.try_iter()).collect();
            let issued = batch.len() as u64;
            match gated.and_then(|()| self.write_batch(batch)) {
                Ok(()) => {
                    durable_through += issued;
                    progress.send_replace(JournalProgress {
                        durable_through,
                        failed: false,
                    });
                }
                Err(error) => {
                    tracing::error!(%error, "Pulse replay journal write failed; admission is closed");
                    progress.send_replace(JournalProgress {
                        durable_through,
                        failed: true,
                    });
                    return;
                }
            }
        }
    }
}

/// Writes `contents` to the journal's temporary sibling, syncs it and renames it over `path`, so
/// a reader finds either the previous journal or the whole new one. An interrupted replacement
/// leaves only the temporary file, which the next replacement truncates.
fn replace_atomically(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write as _;

    let temporary = path.with_extension("replay-journal.tmp");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temporary)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)?;
    ReplayJournalFile::sync_parent(path)
}

/// What a test gate tells the journal writer to do with its next batch.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "only the test gate builds these steps")
)]
#[derive(Debug)]
pub(crate) enum WriterStep {
    Write,
    Fail,
    Panic,
}

/// Reports the journal failed if the writer panics, so the event loop wakes and refuses the
/// handshakes it holds instead of leaving them to the authentication timeout.
struct ReportPanic<'a>(&'a tokio::sync::watch::Sender<JournalProgress>);

impl Drop for ReportPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.send_modify(|progress| progress.failed = true);
        }
    }
}

fn journal_contents(seen: &ReplayEntries, forgotten_through_ms: i64) -> String {
    use std::fmt::Write as _;

    let mut contents = format!("F\t{forgotten_through_ms}\n");
    let mut entries: Vec<_> = seen.iter().collect();
    entries.sort_by(|left, right| left.0.cmp(right.0));
    for ((wallet, timestamp), entry) in entries {
        let _ = writeln!(contents, "S\t{}\t{wallet}\t{timestamp}", entry.signed_ms);
    }
    contents
}

/// The event loop's side of the journal: it issues jobs without waiting, and a dedicated
/// thread writes them. Dropping it writes every job already issued before it returns.
struct ReplayJournal {
    jobs: Option<std::sync::mpsc::Sender<JournalJob>>,
    progress: tokio::sync::watch::Receiver<JournalProgress>,
    writer: Option<std::thread::JoinHandle<()>>,
    issued: u64,
    records: usize,
}

impl ReplayJournal {
    fn start(
        file: ReplayJournalFile,
        records: usize,
        gate: Option<std::sync::mpsc::Receiver<WriterStep>>,
    ) -> std::io::Result<Self> {
        let (jobs, queued) = std::sync::mpsc::channel();
        let (sender, progress) = tokio::sync::watch::channel(JournalProgress::default());
        let writer = std::thread::Builder::new()
            .name("pulse-replay-journal".into())
            .spawn(move || file.write_jobs(queued, sender, gate))?;
        Ok(Self {
            jobs: Some(jobs),
            progress,
            writer: Some(writer),
            issued: 0,
            records,
        })
    }

    fn issue(&mut self, job: JournalJob) {
        // A send fails only once the writer has stopped, which `progress` reports as failed.
        if let Some(jobs) = self.jobs.as_ref() {
            let _ = jobs.send(job);
        }
        self.issued += 1;
    }

    fn append_seen(&mut self, wallet: &str, timestamp: &str, signed_ms: i64) {
        self.issue(JournalJob::Append(format!(
            "S\t{signed_ms}\t{wallet}\t{timestamp}\n"
        )));
        self.records = self.records.saturating_add(1);
    }

    fn append_floor(&mut self, through: i64) {
        self.issue(JournalJob::Append(format!("F\t{through}\n")));
        self.records = self.records.saturating_add(1);
    }

    fn compact(&mut self, seen: &ReplayEntries, forgotten_through_ms: i64) {
        self.issue(JournalJob::Compact(journal_contents(
            seen,
            forgotten_through_ms,
        )));
        self.records = seen.len().saturating_add(1);
    }

    fn progress(&self) -> JournalProgress {
        let mut progress = *self.progress.borrow();
        // The writer stops only on a failed write or when this side is dropped.
        progress.failed |= self.progress.has_changed().is_err();
        progress
    }
}

impl Drop for ReplayJournal {
    fn drop(&mut self) {
        self.jobs = None;
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

/// Admits each `(wallet, signed timestamp)` at most once. The freshness window, `skew_ms`, applies
/// on both sides of the wall clock: a pair signed up to `skew_ms` ahead, by a client whose clock
/// runs ahead of this server's, is admitted. One signed further ahead is refused as
/// [`ReplayRejection::FutureDated`] and still recorded, so its bytes stay used. The server builds
/// the policy with the signature check's own window, which refuses such a handshake before it gets
/// here, so that refusal happens only with a narrower `skew_ms`. The production constructor
/// journals a valid pair before it is answered, so restart cannot turn observed signed bytes into
/// a first use. Journal writes run on a dedicated thread and are group-committed: an
/// admission issues its record and returns, and the caller holds the answer until
/// [`Self::journal_progress`] covers [`Self::journal_issued`] as it was after the admission. A
/// crash before that sync loses only pairs that were never answered. An entry is dropped only
/// after the wall clock has left its freshness window, `skew_ms` after its signed time, so a pair
/// admitted ahead stays used for as long as its signature is accepted. Every dropped timestamp
/// raises `forgotten_through_ms`, at or below which nothing is admitted. A stepped-back wall clock
/// therefore cannot make a dropped timestamp fresh again, and `forget_before` puts everything
/// signed before this process started under the same floor.
///
/// The table is bounded overall by `max_entries`, per source by `max_entries_per_source`, for all
/// whitelisted sources together by `max_entries_whitelisted`, and per wallet by
/// `max_entries_per_wallet`: a source, the whitelisted bucket or a wallet at its quota is refused a
/// new pair, which is then neither recorded nor answered, and no existing entry is dropped early. A
/// `FutureDated` pair stays recorded, and counted, because it was answered. Pairs read back from
/// the journal count per wallet but not per source, so the source and whitelisted counts restart
/// empty.
pub struct HandshakeReplayPolicy {
    enabled: bool,
    skew_ms: i64,
    max_entries: usize,
    max_entries_per_source: usize,
    max_entries_per_wallet: usize,
    max_entries_whitelisted: usize,
    /// At or below every live entry's `signed_ms`, so a sweep can be skipped until it may expire.
    oldest_signed_ms: i64,
    forgotten_through_ms: i64,
    seen: ReplayEntries,
    entries_by_source: std::collections::HashMap<String, usize>,
    entries_by_wallet: std::collections::HashMap<String, usize>,
    journal: Option<ReplayJournal>,
}

impl HandshakeReplayPolicy {
    pub fn new(enabled: bool, skew_ms: i64, max_entries: usize) -> Self {
        Self {
            enabled,
            skew_ms,
            max_entries,
            max_entries_per_source: DEFAULT_REPLAY_ENTRIES_PER_SOURCE,
            max_entries_per_wallet: DEFAULT_REPLAY_ENTRIES_PER_WALLET,
            max_entries_whitelisted: DEFAULT_REPLAY_ENTRIES_WHITELISTED,
            oldest_signed_ms: i64::MAX,
            forgotten_through_ms: i64::MIN,
            seen: std::collections::HashMap::new(),
            entries_by_source: std::collections::HashMap::new(),
            entries_by_wallet: std::collections::HashMap::new(),
            journal: None,
        }
    }

    pub fn durable(
        enabled: bool,
        skew_ms: i64,
        max_entries: usize,
        path: impl AsRef<std::path::Path>,
        now_ms: i64,
    ) -> std::io::Result<Self> {
        Self::durable_with_gate(
            enabled,
            skew_ms,
            max_entries,
            path,
            ReplayContinuity::Standalone,
            now_ms,
            None,
        )
    }

    /// [`Self::durable`] on [`RETAINED_REPLAY_JOURNAL`] in the retained directory `dir`, which
    /// must already exist and is never created here. The journal must exist with a floor record,
    /// unless `initialize` asks to create a missing one (see [`ReplayContinuity`]); otherwise
    /// opening fails and nothing is admitted.
    pub fn retained(
        enabled: bool,
        skew_ms: i64,
        max_entries: usize,
        dir: impl AsRef<std::path::Path>,
        initialize: bool,
        now_ms: i64,
    ) -> std::io::Result<Self> {
        let dir = dir.as_ref();
        let metadata = std::fs::metadata(dir).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "the retained replay-state directory is missing",
                )
            } else {
                error
            }
        })?;
        if !metadata.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotADirectory,
                "the retained replay-state path is not a directory",
            ));
        }
        let continuity = if initialize {
            ReplayContinuity::InitializeRetained
        } else {
            ReplayContinuity::Retained
        };
        Self::durable_with_gate(
            enabled,
            skew_ms,
            max_entries,
            dir.join(RETAINED_REPLAY_JOURNAL),
            continuity,
            now_ms,
            None,
        )
    }

    fn durable_with_gate(
        enabled: bool,
        skew_ms: i64,
        max_entries: usize,
        path: impl AsRef<std::path::Path>,
        continuity: ReplayContinuity,
        now_ms: i64,
        gate: Option<std::sync::mpsc::Receiver<WriterStep>>,
    ) -> std::io::Result<Self> {
        let initial_floor_ms =
            now_ms.saturating_add(skew_ms.saturating_mul(RETAINED_INITIAL_FLOOR_WINDOWS));
        let (mut file, seen, forgotten_through_ms) =
            ReplayJournalFile::open(path, continuity, initial_floor_ms)?;
        let mut policy = Self {
            enabled,
            skew_ms,
            max_entries,
            max_entries_per_source: DEFAULT_REPLAY_ENTRIES_PER_SOURCE,
            max_entries_per_wallet: DEFAULT_REPLAY_ENTRIES_PER_WALLET,
            max_entries_whitelisted: DEFAULT_REPLAY_ENTRIES_WHITELISTED,
            oldest_signed_ms: i64::MAX,
            forgotten_through_ms,
            seen,
            entries_by_source: std::collections::HashMap::new(),
            entries_by_wallet: std::collections::HashMap::new(),
            journal: None,
        };
        policy.sweep_expired_in_memory(now_ms);
        // A journal written under a larger or no per-wallet bound still loads; its wallets are
        // refused new pairs until their entries leave the freshness window.
        for (wallet, _) in policy.seen.keys() {
            *policy.entries_by_wallet.entry(wallet.clone()).or_default() += 1;
        }
        if policy.seen.len() > max_entries {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "replay journal exceeds configured capacity",
            ));
        }
        file.compact(&journal_contents(&policy.seen, policy.forgotten_through_ms))?;
        policy.journal = Some(ReplayJournal::start(
            file,
            policy.seen.len().saturating_add(1),
            gate,
        )?);
        Ok(policy)
    }

    /// [`Self::durable`] whose writer waits for one message from the returned gate before each
    /// batch (see [`WriterStep`]), and dropping the gate stops the writer before the batch
    /// reaches the file, as a crash would.
    #[cfg(test)]
    pub(crate) fn durable_gated(
        skew_ms: i64,
        max_entries: usize,
        path: impl AsRef<std::path::Path>,
        now_ms: i64,
    ) -> (Self, std::sync::mpsc::Sender<WriterStep>) {
        let (gate, released) = std::sync::mpsc::channel();
        let policy = Self::durable_with_gate(
            true,
            skew_ms,
            max_entries,
            path,
            ReplayContinuity::Standalone,
            now_ms,
            Some(released),
        )
        .expect("open the gated replay journal");
        (policy, gate)
    }

    /// [`Self::durable`] as a restart inside one test process: the previous
    /// owner has been dropped, but a sibling test that spawned a child in the
    /// meantime can still hold a copy of its lock descriptor until that child
    /// execs, so `WouldBlock` is retried until that copy is gone.
    #[cfg(test)]
    pub(crate) fn durable_after_restart(
        enabled: bool,
        skew_ms: i64,
        max_entries: usize,
        path: impl AsRef<std::path::Path>,
        now_ms: i64,
    ) -> std::io::Result<Self> {
        let mut outcome = None;
        let _ = crate::shared::test_wait::until_blocking(|| {
            let attempt = Self::durable(enabled, skew_ms, max_entries, path.as_ref(), now_ms);
            let settled = !matches!(&attempt, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
            outcome = Some(attempt);
            settled
        });
        outcome.expect("the journal was opened at least once")
    }

    /// [`Self::retained`] as a restart inside one test process, retrying `WouldBlock` as
    /// [`Self::durable_after_restart`] does.
    #[cfg(test)]
    pub(crate) fn retained_after_restart(
        skew_ms: i64,
        max_entries: usize,
        dir: impl AsRef<std::path::Path>,
        initialize: bool,
        now_ms: i64,
    ) -> std::io::Result<Self> {
        let mut outcome = None;
        let _ = crate::shared::test_wait::until_blocking(|| {
            let attempt =
                Self::retained(true, skew_ms, max_entries, dir.as_ref(), initialize, now_ms);
            let settled = !matches!(&attempt, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock);
            outcome = Some(attempt);
            settled
        });
        outcome.expect("the journal was opened at least once")
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Live entries one source may hold; 0 removes the per-source bound.
    pub fn set_max_entries_per_source(&mut self, max: usize) {
        self.max_entries_per_source = max;
    }

    /// Live entries one wallet may hold; 0 removes the per-wallet bound.
    pub fn set_max_entries_per_wallet(&mut self, max: usize) {
        self.max_entries_per_wallet = max;
    }

    /// Live entries all whitelisted sources may hold together; 0 removes that bound.
    pub fn set_max_entries_whitelisted(&mut self, max: usize) {
        self.max_entries_whitelisted = max;
    }

    pub fn forget_before(&mut self, wall_ms: i64) {
        let next = self.forgotten_through_ms.max(wall_ms.saturating_sub(1));
        if next == self.forgotten_through_ms {
            return;
        }
        self.forgotten_through_ms = next;
        if let Some(journal) = self.journal.as_mut() {
            journal.append_floor(next);
        }
    }

    /// Journal jobs issued so far; 0 without a journal.
    pub fn journal_issued(&self) -> u64 {
        self.journal.as_ref().map_or(0, |journal| journal.issued)
    }

    /// How far the journal writer has got. Without a journal nothing is ever pending.
    pub fn journal_progress(&self) -> JournalProgress {
        self.journal
            .as_ref()
            .map_or_else(JournalProgress::default, ReplayJournal::progress)
    }

    /// Resolves when the journal writer reports progress, including its last report after it
    /// stopped; never once that report has been seen, nor without a journal.
    pub async fn journal_progressed(&mut self) {
        match self.journal.as_mut() {
            // `changed` yields an unseen value before it reports the writer gone.
            Some(journal) => {
                if journal.progress.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            None => std::future::pending().await,
        }
    }

    /// Records a fresh pair from the peer address `ip` (`None`, a whitelisted source, counts
    /// against the one whitelisted bucket instead) and issues its journal record; see the type's
    /// documentation for when it may be answered. The pair, and its source, whitelisted and
    /// wallet counts, enter the table here, before the record is durable, so a pending or failed
    /// write leaves the counts matching the table; a failed write closes admission instead.
    pub fn try_admit(
        &mut self,
        now_ms: i64,
        ip: Option<&str>,
        wallet: &str,
        timestamp: &str,
    ) -> Result<(), ReplayRejection> {
        if !self.enabled {
            return Ok(());
        }
        if self.journal_progress().failed {
            return Err(ReplayRejection::Storage);
        }
        let signed_ms = match timestamp.parse::<i64>() {
            Ok(signed_ms) if signed_ms > self.forgotten_through_ms => signed_ms,
            _ => return Err(ReplayRejection::Forgotten),
        };
        let key = (wallet.to_lowercase(), timestamp.to_string());
        if self.seen.contains_key(&key) {
            return Err(ReplayRejection::Duplicate);
        }

        let (sources, source_limit) = match ip {
            Some(ip) if self.max_entries_per_source > 0 => {
                (replay_sources(ip), self.max_entries_per_source)
            }
            None if self.max_entries_whitelisted > 0 => (
                vec![WHITELISTED_REPLAY_SOURCE.to_string()],
                self.max_entries_whitelisted,
            ),
            _ => (Vec::new(), 0),
        };
        let source_full = |policy: &Self| {
            sources.iter().any(|source| {
                policy.entries_by_source.get(source).copied().unwrap_or(0) >= source_limit
            })
        };
        let wallet_full = |policy: &Self| {
            policy.max_entries_per_wallet > 0
                && policy.entries_by_wallet.get(&key.0).copied().unwrap_or(0)
                    >= policy.max_entries_per_wallet
        };
        if self.seen.len() >= self.max_entries / 2 || source_full(self) || wallet_full(self) {
            self.sweep_expired(now_ms);
        }

        if source_full(self) {
            return Err(if ip.is_some() {
                ReplayRejection::SourceQuota
            } else {
                ReplayRejection::WhitelistedQuota
            });
        }
        if wallet_full(self) {
            return Err(ReplayRejection::WalletQuota);
        }
        if self.seen.len() >= self.max_entries {
            return Err(ReplayRejection::Capacity);
        }

        if let Some(journal) = self.journal.as_mut() {
            journal.append_seen(&key.0, &key.1, signed_ms);
        }
        for source in &sources {
            *self.entries_by_source.entry(source.clone()).or_default() += 1;
        }
        *self.entries_by_wallet.entry(key.0.clone()).or_default() += 1;
        self.oldest_signed_ms = self.oldest_signed_ms.min(signed_ms);
        self.seen.insert(key, ReplayEntry { signed_ms, sources });
        let compaction_due = self.max_entries.saturating_mul(4).max(4);
        if let Some(journal) = self.journal.as_mut()
            && journal.records > compaction_due
        {
            journal.compact(&self.seen, self.forgotten_through_ms);
        }
        if signed_ms > now_ms.saturating_add(self.skew_ms) {
            Err(ReplayRejection::FutureDated)
        } else {
            Ok(())
        }
    }

    fn sweep_expired(&mut self, now_ms: i64) {
        // Nothing can have left the freshness window yet, so the sweep would change nothing.
        if self.oldest_signed_ms >= now_ms.saturating_sub(self.skew_ms) {
            return;
        }
        let old_floor = self.forgotten_through_ms;
        self.sweep_expired_in_memory(now_ms);
        if self.forgotten_through_ms != old_floor
            && let Some(journal) = self.journal.as_mut()
        {
            journal.append_floor(self.forgotten_through_ms);
        }
    }

    fn sweep_expired_in_memory(&mut self, now_ms: i64) {
        let oldest_fresh_ms = now_ms.saturating_sub(self.skew_ms);
        let mut forgotten_through_ms = self.forgotten_through_ms;
        let entries_by_source = &mut self.entries_by_source;
        let entries_by_wallet = &mut self.entries_by_wallet;
        let mut oldest_signed_ms = i64::MAX;
        self.seen.retain(|(wallet, _), entry| {
            if entry.signed_ms >= oldest_fresh_ms {
                oldest_signed_ms = oldest_signed_ms.min(entry.signed_ms);
                return true;
            }
            forgotten_through_ms = forgotten_through_ms.max(entry.signed_ms);
            if let Some(count) = entries_by_wallet.get_mut(wallet) {
                *count -= 1;
                if *count == 0 {
                    entries_by_wallet.remove(wallet);
                }
            }
            for source in &entry.sources {
                if let Some(count) = entries_by_source.get_mut(source) {
                    *count -= 1;
                    if *count == 0 {
                        entries_by_source.remove(source);
                    }
                }
            }
            false
        });
        self.oldest_signed_ms = oldest_signed_ms;
        self.forgotten_through_ms = forgotten_through_ms;
    }
}

pub struct HandshakeAttemptPolicy {
    max_attempts: u8,
}

impl HandshakeAttemptPolicy {
    pub fn new(max_attempts: u8) -> Self {
        Self { max_attempts }
    }

    pub fn is_enabled(&self) -> bool {
        self.max_attempts > 0
    }

    pub fn try_record_attempt(&self, attempts: u8) -> Option<u8> {
        if !self.is_enabled() {
            return Some(attempts);
        }
        if attempts >= self.max_attempts {
            return None;
        }
        Some(attempts + 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmitResult {
    Ok,
    IpLimitExhausted,
    BudgetExhausted,
}

#[derive(Default)]
pub struct PreAuthAdmission {
    per_ip_cap: i64,
    global_budget: i64,
    per_ip_counts: std::collections::HashMap<String, i64>,
    ip_by_pending_peer: std::collections::HashMap<u32, String>,
    in_flight: i64,
}

impl PreAuthAdmission {
    pub fn new(per_ip_cap: i64, global_budget: i64) -> Self {
        Self {
            per_ip_cap,
            global_budget,
            ..Default::default()
        }
    }

    pub fn in_flight(&self) -> i64 {
        self.in_flight
    }

    pub fn try_admit(&mut self, peer_index: u32, ip: &str) -> AdmitResult {
        let canonical = ip
            .parse::<std::net::IpAddr>()
            .ok()
            .map(|addr| addr.to_canonical().to_string());
        let ip = canonical.as_deref().unwrap_or(ip);
        let per_ip = *self.per_ip_counts.get(ip).unwrap_or(&0);

        if self.per_ip_cap > 0 && per_ip >= self.per_ip_cap {
            return AdmitResult::IpLimitExhausted;
        }
        if self.global_budget > 0 && self.in_flight >= self.global_budget {
            return AdmitResult::BudgetExhausted;
        }

        self.per_ip_counts.insert(ip.to_string(), per_ip + 1);
        self.ip_by_pending_peer.insert(peer_index, ip.to_string());
        self.in_flight += 1;
        AdmitResult::Ok
    }

    pub fn release_on_promotion(&mut self, peer_index: u32) {
        self.release_internal(peer_index);
    }

    pub fn release_on_disconnect(&mut self, peer_index: u32) {
        self.release_internal(peer_index);
    }

    fn release_internal(&mut self, peer_index: u32) {
        let Some(ip) = self.ip_by_pending_peer.remove(&peer_index) else {
            return;
        };
        if let Some(c) = self.per_ip_counts.get_mut(&ip) {
            if *c <= 1 {
                self.per_ip_counts.remove(&ip);
            } else {
                *c -= 1;
            }
        }
        self.in_flight -= 1;
    }
}

pub fn pre_auth_refusal_reason(result: AdmitResult) -> Option<DisconnectReason> {
    match result {
        AdmitResult::Ok => None,
        AdmitResult::IpLimitExhausted => Some(DisconnectReason::PreAuthIpLimitExhausted),
        AdmitResult::BudgetExhausted => Some(DisconnectReason::PreAuthBudgetExhausted),
    }
}

pub const DEFAULT_PRE_AUTH_BUDGET: i64 = 512;

pub const DEFAULT_MAX_CONCURRENT_PRE_AUTH_PER_IP: i64 = 32;

pub const DEFAULT_MAX_HANDSHAKE_ATTEMPTS: u8 = 2;

pub const DEFAULT_MAX_EMOTE_DURATION_MS: u32 = 60_000;

pub const DEFAULT_SCENE_LISTENER_MAX_PARCELS: usize = 4096;

pub const SCENE_LISTENER_REALM_BUDGET_COST: usize = 4;

/// Largest encoded AoI a trusted source IP, authoritative host or granted listener announces
/// unpriced: the 4096-byte `Transport:BufferSize`, the one ceiling left once the budget is waived
/// (an 8-byte rect names the whole world). ENet here admits far larger frames, so the ceiling is
/// applied to the AoI itself, and a larger announcement is priced like anyone else's.
pub const SCENE_LISTENER_EXEMPT_MAX_AOI_BYTES: usize = 4096;

pub const DEFAULT_CORRUPT_MAX_PER_MINUTE: u32 = 5;

pub const DEFAULT_CORRUPT_BURST: u32 = 5;

pub struct CorruptedPacketLimiter {
    peer_buckets: std::collections::HashMap<u32, CorruptBucket>,
    burst_capacity: u8,
    refill_interval_ms: u32,
}

#[derive(Clone, Copy)]
struct CorruptBucket {
    tokens: u8,
    last_refill_ms: u32,
}

impl CorruptedPacketLimiter {
    pub fn new(max_per_minute: u32, burst_capacity: u32) -> Self {
        Self {
            peer_buckets: std::collections::HashMap::new(),
            burst_capacity: u8::try_from(burst_capacity).unwrap_or(u8::MAX),
            refill_interval_ms: 60_000u32.checked_div(max_per_minute).unwrap_or(0),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.refill_interval_ms > 0 && self.burst_capacity > 0
    }

    pub fn register_and_check_exhausted(&mut self, peer: u32, now_ms: u32) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let cap = self.burst_capacity;
        let interval = self.refill_interval_ms;
        let mut bucket = match self.peer_buckets.get(&peer) {
            Some(b) if b.last_refill_ms != 0 => {
                let mut b = *b;
                let refills = now_ms.wrapping_sub(b.last_refill_ms) / interval;
                if refills > 0 {
                    b.tokens = u8::try_from(u32::from(b.tokens).saturating_add(refills))
                        .map_or(cap, |t| t.min(cap));
                    b.last_refill_ms = b.last_refill_ms.wrapping_add(refills * interval);
                }
                b
            }

            _ => CorruptBucket {
                tokens: cap,
                last_refill_ms: if now_ms == 0 { 1 } else { now_ms },
            },
        };
        if bucket.tokens == 0 {
            self.peer_buckets.insert(peer, bucket);
            return true;
        }
        bucket.tokens -= 1;
        self.peer_buckets.insert(peer, bucket);
        false
    }

    pub fn release(&mut self, peer: u32) {
        self.peer_buckets.remove(&peer);
    }
}

pub const DEFAULT_INPUT_MAX_HZ: u32 = 20;

pub const DEFAULT_INPUT_BURST: u32 = 16;

pub const DEFAULT_DISCRETE_RATE_PER_SEC: u32 = 20;

pub const DEFAULT_DISCRETE_BURST: u32 = 16;

/// Scene file registrations (`SceneContentRegistration`) a peer may send each second, and how
/// many it may send at once. One over the budget is dropped. An input can name a new clip and 8
/// new sounds, so the burst covers several such inputs delivered together.
pub const SCENE_CONTENT_RATE_PER_SEC: u32 = 20;

pub const SCENE_CONTENT_BURST: u32 = 64;

#[derive(Debug, Clone, Copy, Default)]
struct GameplayBucket {
    tokens: u8,
    last_refill_ms: u32,
}

struct BucketParams {
    burst: u8,
    refill_interval_ms: u32,
}

impl BucketParams {
    fn new(rate_per_sec: u32, burst: u32) -> Self {
        Self {
            burst: u8::try_from(burst).unwrap_or(u8::MAX),
            refill_interval_ms: 1000u32
                .checked_div(rate_per_sec)
                .map(|v| v.max(1))
                .unwrap_or(0),
        }
    }

    fn is_enabled(&self) -> bool {
        self.refill_interval_ms > 0 && self.burst > 0
    }
}

/// A token bucket kept outside [`GameplayRateLimiter`], refilled like its buckets.
#[derive(Debug, Clone, Copy, Default)]
pub struct TokenBucket(GameplayBucket);

impl TokenBucket {
    /// Take a token at `now_ms` from a bucket that refills `rate_per_sec` tokens a second up to
    /// `burst`, and starts full; `false` when none is left.
    pub fn try_take(&mut self, rate_per_sec: u32, burst: u32, now_ms: u32) -> bool {
        GameplayRateLimiter::charge(&mut self.0, &BucketParams::new(rate_per_sec, burst), now_ms)
    }
}

#[derive(Clone, Copy, Default)]
struct PeerBuckets {
    input: GameplayBucket,
    discrete: GameplayBucket,
    registration: GameplayBucket,
}

pub struct GameplayRateLimiter {
    input: BucketParams,
    discrete: BucketParams,
    registration: BucketParams,
    peers: std::collections::HashMap<u32, PeerBuckets>,
}

impl GameplayRateLimiter {
    pub fn new(
        input_max_hz: u32,
        input_burst: u32,
        discrete_rate_per_sec: u32,
        discrete_burst: u32,
    ) -> Self {
        Self {
            input: BucketParams::new(input_max_hz, input_burst),
            discrete: BucketParams::new(discrete_rate_per_sec, discrete_burst),
            registration: BucketParams::new(SCENE_CONTENT_RATE_PER_SEC, SCENE_CONTENT_BURST),
            peers: std::collections::HashMap::new(),
        }
    }

    pub fn try_accept_input(&mut self, peer: u32, now_ms: u32) -> bool {
        if !self.input.is_enabled() {
            return true;
        }
        let bucket = &mut self.peers.entry(peer).or_default().input;
        Self::charge(bucket, &self.input, now_ms)
    }

    pub fn try_accept_discrete(&mut self, peer: u32, now_ms: u32) -> bool {
        if !self.discrete.is_enabled() {
            return true;
        }
        let bucket = &mut self.peers.entry(peer).or_default().discrete;
        Self::charge(bucket, &self.discrete, now_ms)
    }

    pub fn try_accept_registration(&mut self, peer: u32, now_ms: u32) -> bool {
        let bucket = &mut self.peers.entry(peer).or_default().registration;
        Self::charge(bucket, &self.registration, now_ms)
    }

    pub fn release(&mut self, peer: u32) {
        self.peers.remove(&peer);
    }

    fn charge(bucket: &mut GameplayBucket, p: &BucketParams, now_ms: u32) -> bool {
        let cap = p.burst;
        let interval = p.refill_interval_ms;
        if bucket.last_refill_ms == 0 {
            *bucket = GameplayBucket {
                tokens: cap,
                last_refill_ms: if now_ms == 0 { 1 } else { now_ms },
            };
        } else {
            let refills = now_ms.wrapping_sub(bucket.last_refill_ms) / interval;
            if refills > 0 {
                bucket.tokens = u8::try_from(u32::from(bucket.tokens).saturating_add(refills))
                    .map_or(cap, |t| t.min(cap));
                bucket.last_refill_ms = bucket.last_refill_ms.wrapping_add(refills * interval);
            }
        }
        if bucket.tokens == 0 {
            return false;
        }
        bucket.tokens -= 1;
        true
    }
}

#[cfg(test)]
mod limiter_tests {
    use super::{
        CorruptedPacketLimiter, DEFAULT_DISCRETE_BURST, DEFAULT_DISCRETE_RATE_PER_SEC,
        DEFAULT_INPUT_BURST, DEFAULT_INPUT_MAX_HZ, GameplayRateLimiter,
    };

    #[test]
    fn gameplay_defaults_track_upstream_appsettings() {
        assert_eq!(
            (DEFAULT_INPUT_MAX_HZ, DEFAULT_INPUT_BURST),
            (20, 16),
            "upstream appsettings Messaging:Hardening:MovementInput MaxHz / BurstCapacity"
        );
        assert_eq!(
            (DEFAULT_DISCRETE_RATE_PER_SEC, DEFAULT_DISCRETE_BURST),
            (20, 16),
            "upstream appsettings Messaging:Hardening:DiscreteEvent RatePerSecond / \
             BurstCapacity: the registered values, not the 5/10 option-class defaults"
        );
    }

    #[test]
    fn tolerates_burst_then_exhausts() {
        let mut l = CorruptedPacketLimiter::new(5, 5);
        assert!(l.is_enabled());
        for _ in 0..5 {
            assert!(!l.register_and_check_exhausted(1, 1000));
        }
        assert!(l.register_and_check_exhausted(1, 1000));
    }

    #[test]
    fn refills_over_time() {
        let mut l = CorruptedPacketLimiter::new(5, 5);
        for _ in 0..6 {
            l.register_and_check_exhausted(1, 1000);
        }

        assert!(!l.register_and_check_exhausted(1, 13_000));
        assert!(l.register_and_check_exhausted(1, 13_000));
    }

    #[test]
    fn disabled_passes_everything() {
        let mut l = CorruptedPacketLimiter::new(0, 5);
        assert!(!l.is_enabled());
        for _ in 0..100 {
            assert!(!l.register_and_check_exhausted(1, 0));
        }
    }

    #[test]
    fn release_resets_the_bucket() {
        let mut l = CorruptedPacketLimiter::new(5, 5);
        for _ in 0..6 {
            l.register_and_check_exhausted(1, 1000);
        }
        l.release(1);
        assert!(!l.register_and_check_exhausted(1, 1000));
    }

    #[test]
    fn gameplay_release_resets_buckets() {
        let mut l = GameplayRateLimiter::new(20, 16, 5, 10);
        for _ in 0..16 {
            assert!(l.try_accept_input(1, 1000));
        }
        assert!(!l.try_accept_input(1, 1000));
        l.release(1);
        assert!(l.try_accept_input(1, 1000));
    }

    #[test]
    fn gameplay_disabled_passes_everything() {
        let mut l = GameplayRateLimiter::new(0, 16, 0, 10);
        for _ in 0..100 {
            assert!(l.try_accept_input(1, 0));
            assert!(l.try_accept_discrete(1, 0));
        }
    }

    #[test]
    fn gameplay_refills_over_time() {
        let mut l = GameplayRateLimiter::new(20, 16, 5, 10);
        for _ in 0..16 {
            assert!(l.try_accept_input(1, 1000));
        }
        assert!(!l.try_accept_input(1, 1000));
        assert!(l.try_accept_input(1, 1050));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reason after `reason` in code order. The match names every variant, so a new one does
    /// not compile until it is placed here; placed after the last, it is reached from the first
    /// and must then be in `DisconnectReason::ALL` for the test below to pass.
    fn next_reason(reason: DisconnectReason) -> Option<DisconnectReason> {
        use DisconnectReason::*;
        match reason {
            Graceful => Some(AuthTimeout),
            AuthTimeout => Some(AuthFailed),
            AuthFailed => Some(DuplicateSession),
            DuplicateSession => Some(Banned),
            Banned => Some(ServerFull),
            ServerFull => Some(PreAuthIpLimitExhausted),
            PreAuthIpLimitExhausted => Some(PreAuthBudgetExhausted),
            PreAuthBudgetExhausted => Some(InputRateExceeded),
            InputRateExceeded => Some(DiscreteEventRateExceeded),
            DiscreteEventRateExceeded => Some(InvalidInputField),
            InvalidInputField => Some(InvalidEmoteField),
            InvalidEmoteField => Some(InvalidTeleportField),
            InvalidTeleportField => Some(HandshakeReplayRejected),
            HandshakeReplayRejected => Some(InvalidHandshakeField),
            InvalidHandshakeField => Some(PacketCorrupted),
            PacketCorrupted => Some(IpConnectionLimitExceeded),
            IpConnectionLimitExceeded => Some(SceneListenerIpLimitExceeded),
            SceneListenerIpLimitExceeded => Some(InvalidSceneListenerField),
            InvalidSceneListenerField => Some(SceneListenerGrantRejected),
            SceneListenerGrantRejected => None,
        }
    }

    #[test]
    fn all_lists_every_disconnect_reason_in_code_order() {
        let mut walked = vec![DisconnectReason::Graceful];
        while let Some(next) = next_reason(*walked.last().unwrap()) {
            walked.push(next);
        }
        assert_eq!(walked.as_slice(), DisconnectReason::ALL.as_slice());
        for (position, reason) in DisconnectReason::ALL.iter().enumerate() {
            assert_eq!(reason.code() as usize, position + 1, "{reason:?}");
        }
    }

    #[test]
    fn ban_list_normalizes_prefix_and_case() {
        let mut bans = BanList::new();
        bans.replace(["0xABC", "DEF"]);
        assert!(bans.is_banned("0xabc"));
        assert!(bans.is_banned("0xABC"), "case-insensitive");
        assert!(
            bans.is_banned("0xdef"),
            "missing-prefix entry gets 0x prefix"
        );
        assert!(bans.is_banned(" 0xabc \n"), "whitespace trimmed on query");
        assert!(!bans.is_banned("0x999"));
    }

    #[test]
    fn a_ban_entry_starting_with_a_multibyte_character_is_kept_as_is() {
        let mut bans = BanList::new();
        bans.replace(["€abc"]);
        assert!(bans.is_banned("0x€abc"));
        assert!(!bans.is_banned("0xabc"));
    }

    #[test]
    fn ban_list_replace_returns_newly_banned() {
        let mut bans = BanList::new();
        assert_eq!(bans.replace(["0x1"]), vec!["0x1".to_string()]);

        let newly = bans.replace(["0x1", "0x2"]);
        assert_eq!(newly, vec!["0x2".to_string()]);

        assert!(bans.is_banned("0x1"));
        assert!(bans.is_banned("0x2"));

        let newly = bans.replace(["0x2"]);
        assert!(
            newly.is_empty(),
            "0x2 was already banned, nothing newly added"
        );
        assert!(!bans.is_banned("0x1"));
        assert!(bans.is_banned("0x2"));
    }

    #[test]
    fn ip_whitelist_matches_one_canonical_form_across_transport_spellings() {
        let list = IpWhitelist::parse(" 10.0.0.7 , ,::ffff:10.0.0.8,2001:DB8:0:0::1,").unwrap();
        assert_eq!(list.len(), 3, "blank entries are dropped");
        assert!(list.contains("10.0.0.7"));
        assert!(
            list.contains("::ffff:10.0.0.7"),
            "a dotted entry covers a peer reported as v4-mapped IPv6"
        );
        assert!(
            list.contains("10.0.0.8"),
            "a v4-mapped entry covers the dotted peer"
        );
        assert!(
            list.contains("2001:db8::1"),
            "IPv6 case and zero-run compression are one address"
        );
        assert!(!list.contains("10.0.0.9"));
        assert!(!list.contains(""), "an unattributable peer is never exempt");
        assert!(!list.contains("not-an-ip"));
        assert_eq!(
            list.entries(),
            vec![
                "10.0.0.7".parse::<std::net::IpAddr>().unwrap(),
                "10.0.0.8".parse().unwrap(),
                "2001:db8::1".parse().unwrap(),
            ]
        );
    }

    #[test]
    fn ip_whitelist_is_empty_when_blank_and_refuses_what_could_never_match() {
        assert!(IpWhitelist::parse("").unwrap().is_empty());
        assert!(IpWhitelist::parse(" , ").unwrap().is_empty());
        assert!(!IpWhitelist::new().contains("127.0.0.1"));
        for bad in ["10.0.0.0/8", "relay.example", "10.0.0.256", "10.0.0.1:9000"] {
            let err = IpWhitelist::parse(&format!("10.0.0.1, {bad}")).unwrap_err();
            assert!(err.starts_with(&format!("`{bad}`: ")), "{bad}: {err}");
        }
    }

    const SKEW: i64 = crate::pulse::handshake::MAX_TIMESTAMP_SKEW_MS;
    const SIGNED: i64 = 1_700_000_000_000;

    struct ReplayPath(std::path::PathBuf);

    impl ReplayPath {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!(
                "catalyrst-pulse-{label}-{}-{id}.tsv",
                std::process::id()
            )))
        }
    }

    impl Drop for ReplayPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("replay-journal.tmp"));
            let _ = std::fs::remove_file(self.0.with_extension("replay-journal.lock"));
        }
    }

    #[test]
    fn replay_first_admit_succeeds_then_dup_rejected() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        assert_eq!(p.try_admit(SIGNED, None, "0xabc", "1700000000000"), Ok(()));

        assert_eq!(
            p.try_admit(SIGNED, None, "0xabc", "1700000000000"),
            Err(ReplayRejection::Duplicate)
        );

        assert_eq!(
            p.try_admit(SIGNED, None, "0xABC", "1700000000000"),
            Err(ReplayRejection::Duplicate)
        );
    }

    #[test]
    fn replay_admits_a_pair_signed_ahead_inside_the_freshness_window_once() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        // A device clock 310 ms fast (measured against a deployed Pulse), and the edge.
        for (wallet, ahead) in [("0xabc", 310), ("0xdef", SKEW)] {
            let signed = (SIGNED + ahead).to_string();
            assert_eq!(p.try_admit(SIGNED, None, wallet, &signed), Ok(()));
            assert_eq!(
                p.try_admit(SIGNED + ahead, None, wallet, &signed),
                Err(ReplayRejection::Duplicate)
            );
        }
        // Further ahead the pair is refused, and still recorded so its bytes stay used.
        let beyond = (SIGNED + SKEW + 1).to_string();
        assert_eq!(
            p.try_admit(SIGNED, None, "0x123", &beyond),
            Err(ReplayRejection::FutureDated)
        );
        assert_eq!(
            p.try_admit(SIGNED + SKEW + 1, None, "0x123", &beyond),
            Err(ReplayRejection::Duplicate)
        );
    }

    #[test]
    fn replay_same_pair_is_never_admitted_again_after_its_entry_is_dropped() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 2);
        let used = SIGNED.to_string();
        assert_eq!(p.try_admit(SIGNED + SKEW, None, "0xabc", &used), Ok(()));

        let later = SIGNED + 2 * SKEW + 1;
        assert_eq!(
            p.try_admit(later, None, "0xdef", &later.to_string()),
            Ok(())
        );
        assert_eq!(p.seen.len(), 1, "the expired entry was dropped");
        for stepped_back in [later, SIGNED + SKEW, SIGNED, SIGNED - SKEW] {
            assert_eq!(
                p.try_admit(stepped_back, None, "0xabc", &used),
                Err(ReplayRejection::Forgotten)
            );
        }
    }

    #[test]
    fn replay_floor_never_reaches_a_timestamp_inside_the_freshness_window() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 2);
        let ahead = (SIGNED + SKEW).to_string();
        assert_eq!(p.try_admit(SIGNED, None, "0xabc", &ahead), Ok(()));
        let later = SIGNED + 2 * SKEW + 1;
        assert_eq!(p.try_admit(later, None, "0x1", &later.to_string()), Ok(()));
        assert_eq!(p.seen.len(), 1);
        let slowest_fresh = (later - SKEW).to_string();
        assert_eq!(p.try_admit(later, None, "0x2", &slowest_fresh), Ok(()));
    }

    #[test]
    fn replay_forget_before_refuses_everything_signed_before_the_process_started() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.forget_before(SIGNED);
        assert_eq!(
            p.try_admit(SIGNED, None, "0xabc", &(SIGNED - 1).to_string()),
            Err(ReplayRejection::Forgotten)
        );
        assert_eq!(
            p.try_admit(SIGNED, None, "0xabc", &SIGNED.to_string()),
            Ok(())
        );
        p.forget_before(SIGNED - SKEW);
        assert_eq!(
            p.try_admit(SIGNED, None, "0xdef", &(SIGNED - 1).to_string()),
            Err(ReplayRejection::Forgotten),
            "the floor never moves back"
        );
        assert_eq!(
            p.try_admit(SIGNED, None, "0xdef", "not-a-number"),
            Err(ReplayRejection::Forgotten)
        );
    }

    #[test]
    fn replay_different_timestamp_or_wallet_accepted() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        assert_eq!(
            p.try_admit(SIGNED + 2, None, "0xabc", "1700000000001"),
            Ok(())
        );
        assert!(
            p.try_admit(SIGNED + 2, None, "0xabc", "1700000000002")
                .is_ok(),
            "fresh timestamp = legit reconnect"
        );
        assert!(
            p.try_admit(SIGNED + 2, None, "0xdef", "1700000000001")
                .is_ok(),
            "different wallet, same ts"
        );
    }

    #[test]
    fn replay_disabled_admits_everything() {
        let mut p = HandshakeReplayPolicy::new(false, SKEW, 4096);
        for _ in 0..100 {
            assert_eq!(p.try_admit(SIGNED, None, "0xabc", "ts"), Ok(()));
        }
    }

    #[test]
    fn replay_capacity_rejects_new_admission_without_forgetting_live_entries() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 2);
        assert_eq!(
            p.try_admit(SIGNED + 3, None, "0x1", "1700000000001"),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED + 3, None, "0x2", "1700000000002"),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED + 3, None, "0x3", "1700000000003"),
            Err(ReplayRejection::Capacity)
        );
        assert_eq!(
            p.try_admit(SIGNED + 1, None, "0x1", "1700000000001"),
            Err(ReplayRejection::Duplicate)
        );
        let later = SIGNED + SKEW + 3;
        assert_eq!(p.try_admit(later, None, "0x3", &later.to_string()), Ok(()));
        assert_eq!(p.seen.len(), 1);
    }

    #[test]
    fn replay_retention_includes_entire_freshness_window() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 1);
        // Admitted a whole window ahead, the pair stays used until it leaves the window.
        let ahead = (SIGNED + SKEW).to_string();
        assert_eq!(p.try_admit(SIGNED, None, "wallet", &ahead), Ok(()));
        for delta in [7_000, 31_000, 60_000, 120_000] {
            assert_eq!(
                p.try_admit(SIGNED + delta, None, "wallet", &ahead),
                Err(ReplayRejection::Duplicate)
            );
            assert_eq!(
                p.try_admit(SIGNED + delta, None, "other", &(SIGNED + delta).to_string()),
                Err(ReplayRejection::Capacity)
            );
        }
        let later = SIGNED + 2 * SKEW + 1;
        assert_eq!(
            p.try_admit(later, None, "other", &later.to_string()),
            Ok(())
        );
    }

    #[test]
    fn durable_replay_journal_consumes_clock_ahead_bytes_across_restart() {
        let path = ReplayPath::new("future-restart");
        // Signed after the restart: only the journal, not the start-up floor, keeps them used.
        let admitted = SIGNED + SKEW;
        let refused = SIGNED + SKEW + 1;
        {
            let mut first = HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).unwrap();
            assert_eq!(
                first.try_admit(SIGNED, None, "0xabc", &admitted.to_string()),
                Ok(())
            );
            assert_eq!(
                first.try_admit(SIGNED, None, "0xdef", &refused.to_string()),
                Err(ReplayRejection::FutureDated)
            );
        }
        let mut restarted =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 4, &path.0, SIGNED + 1)
                .unwrap();
        restarted.forget_before(SIGNED + 1);
        for (wallet, signed) in [("0xabc", admitted), ("0xdef", refused)] {
            assert_eq!(
                restarted.try_admit(signed, None, wallet, &signed.to_string()),
                Err(ReplayRejection::Duplicate)
            );
        }
    }

    #[test]
    fn malformed_replay_journal_fails_startup_closed() {
        let path = ReplayPath::new("malformed");
        std::fs::write(&path.0, b"not a replay record\n").unwrap();
        assert!(HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).is_err());
        // A refused journal is left as found, its unfinished last line included.
        let torn = b"not a replay record\nS\t17000";
        std::fs::write(&path.0, torn).unwrap();
        assert!(HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).is_err());
        assert_eq!(std::fs::read(&path.0).unwrap(), torn);
    }

    /// A crash mid-append leaves a last line without its newline: startup cuts it off instead of
    /// refusing, keeps every complete record, and later appends start on a line of their own.
    #[test]
    fn a_torn_last_journal_line_is_cut_off_at_startup() {
        use std::io::Write as _;

        let path = ReplayPath::new("torn");
        let signed = SIGNED + 1;
        {
            let mut first = HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).unwrap();
            assert_eq!(
                first.try_admit(SIGNED, None, "0xabc", &signed.to_string()),
                Ok(())
            );
        }
        let mut journal = std::fs::OpenOptions::new()
            .append(true)
            .open(&path.0)
            .unwrap();
        journal.write_all(b"S\t17000").unwrap();
        drop(journal);
        let complete = {
            let mut restarted =
                HandshakeReplayPolicy::durable_after_restart(true, SKEW, 4, &path.0, SIGNED)
                    .unwrap();
            assert_eq!(
                restarted.try_admit(SIGNED, None, "0xabc", &signed.to_string()),
                Err(ReplayRejection::Duplicate)
            );
            assert_eq!(
                restarted.try_admit(SIGNED, None, "0xdef", &signed.to_string()),
                Ok(())
            );
            std::fs::read_to_string(&path.0).unwrap()
        };
        assert!(!complete.contains("S\t17000\n"), "{complete:?}");
        assert!(complete.ends_with('\n'), "{complete:?}");
        let mut again =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 4, &path.0, SIGNED).unwrap();
        assert_eq!(
            again.try_admit(SIGNED, None, "0xdef", &signed.to_string()),
            Err(ReplayRejection::Duplicate)
        );
    }

    #[test]
    fn durable_replay_journal_has_exactly_one_writer() {
        let path = ReplayPath::new("single-writer");
        let first = HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).unwrap();
        assert!(
            HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).is_err(),
            "two processes must not race appends or compaction through one journal path"
        );
        drop(first);
        assert!(
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 4, &path.0, SIGNED).is_ok(),
            "the next process must acquire the journal after the owner exits"
        );
    }

    struct RetainedDir(std::path::PathBuf);

    impl RetainedDir {
        fn new(label: &str) -> Self {
            let dir = ReplayPath::new(label).0.with_extension("d");
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn journal(&self) -> std::path::PathBuf {
            self.0.join(RETAINED_REPLAY_JOURNAL)
        }
    }

    impl Drop for RetainedDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_retained_journal_refuses_after_replacement_every_pair_it_recorded_while_fresh() {
        let dir = RetainedDir::new("retained-replacement");
        // Signed after the replacement starts: only the retained journal keeps them used.
        let admitted = SIGNED + SKEW;
        let started = SIGNED - SKEW * RETAINED_INITIAL_FLOOR_WINDOWS - 1;
        {
            let mut first =
                HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, true, started).unwrap();
            assert_eq!(
                first.try_admit(SIGNED, None, "0xabc", &admitted.to_string()),
                Ok(())
            );
            assert_eq!(
                first.try_admit(SIGNED, None, "0xdef", &SIGNED.to_string()),
                Ok(())
            );
        }
        let mut replacement =
            HandshakeReplayPolicy::retained_after_restart(SKEW, 4, &dir.0, false, SIGNED + 1)
                .unwrap();
        replacement.forget_before(SIGNED + 1);
        for (wallet, signed) in [("0xabc", admitted), ("0xdef", SIGNED)] {
            assert!(
                replacement
                    .try_admit(SIGNED + 1, None, wallet, &signed.to_string())
                    .is_err(),
                "{wallet} was admitted before the replacement"
            );
        }
        assert_eq!(
            replacement.try_admit(SIGNED + 1, None, "0xabc", &admitted.to_string()),
            Err(ReplayRejection::Duplicate)
        );
        assert_eq!(
            replacement.try_admit(SIGNED + 1, None, "0xabc", &(admitted - 1).to_string()),
            Ok(()),
            "a fresh pair is still admitted"
        );
    }

    #[test]
    fn a_retained_journal_has_exactly_one_writer() {
        let dir = RetainedDir::new("retained-single-writer");
        let first = HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, true, SIGNED).unwrap();
        let second = HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, false, SIGNED);
        assert_eq!(
            second.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::WouldBlock),
            "a second writer must not open the retained journal while the first holds it"
        );
        drop(first);
        assert!(
            HandshakeReplayPolicy::retained_after_restart(SKEW, 4, &dir.0, false, SIGNED).is_ok(),
            "the successor acquires the journal once the owner has stopped"
        );
    }

    #[test]
    fn a_missing_or_unverified_retained_journal_admits_nothing() {
        let dir = RetainedDir::new("retained-missing");
        let missing = HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, false, SIGNED);
        assert_eq!(
            missing.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        assert!(!dir.journal().exists(), "a refused open creates no journal");

        let not_mounted =
            HandshakeReplayPolicy::retained(true, SKEW, 4, dir.0.join("not-mounted"), true, SIGNED);
        assert_eq!(
            not_mounted.err().map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        assert!(
            !dir.0.join("not-mounted").exists(),
            "initialization never creates the retained directory"
        );

        // A journal Pulse wrote always starts with its floor; without one, records may be lost.
        for contents in ["", "S\t1700000000000\t0xabc\t1700000000000\n"] {
            std::fs::write(dir.journal(), contents).unwrap();
            for initialize in [false, true] {
                let unverified =
                    HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, initialize, SIGNED);
                assert_eq!(
                    unverified.err().map(|error| error.kind()),
                    Some(std::io::ErrorKind::InvalidData),
                    "{contents:?}, initialize {initialize}"
                );
            }
            assert_eq!(std::fs::read_to_string(dir.journal()).unwrap(), contents);
        }
    }

    #[test]
    fn initializing_an_empty_retained_volume_refuses_what_the_previous_writer_admitted() {
        let previous = RetainedDir::new("retained-previous");
        let replacement = RetainedDir::new("retained-empty");
        // The previous writer admits a pair signed a whole window ahead of its clock.
        let ahead = SIGNED + SKEW;
        {
            let mut old = HandshakeReplayPolicy::retained(
                true,
                SKEW,
                4,
                &previous.0,
                true,
                SIGNED - 3 * SKEW,
            )
            .unwrap();
            assert_eq!(
                old.try_admit(SIGNED, None, "0xabc", &ahead.to_string()),
                Ok(())
            );
        }
        // Its successor starts on an empty volume, on a host whose clock runs a whole window
        // behind, so the pair is still fresh there.
        let behind = SIGNED - SKEW;
        let mut fresh =
            HandshakeReplayPolicy::retained(true, SKEW, 4, &replacement.0, true, behind).unwrap();
        fresh.forget_before(behind);
        assert_eq!(
            fresh.try_admit(behind, None, "0xabc", &ahead.to_string()),
            Err(ReplayRejection::Forgotten)
        );
        let floor = behind + SKEW * RETAINED_INITIAL_FLOOR_WINDOWS;
        assert_eq!(
            fresh.try_admit(floor, None, "0xdef", &floor.to_string()),
            Err(ReplayRejection::Forgotten),
            "admission stays closed through the floor"
        );
        assert_eq!(
            fresh.try_admit(floor + 1, None, "0xdef", &(floor + 1).to_string()),
            Ok(()),
            "admission reopens once the clock passes the floor"
        );
        drop(fresh);
        // Initializing again keeps the existing journal and its floor.
        let mut again =
            HandshakeReplayPolicy::retained_after_restart(SKEW, 4, &replacement.0, true, behind)
                .unwrap();
        assert_eq!(
            again.try_admit(floor + 1, None, "0xdef", &(floor + 1).to_string()),
            Err(ReplayRejection::Duplicate)
        );
        assert_eq!(
            again.try_admit(behind, None, "0xabc", &ahead.to_string()),
            Err(ReplayRejection::Forgotten)
        );
    }

    #[test]
    fn interrupted_compaction_or_initialization_leaves_the_retained_journal_safe() {
        let dir = RetainedDir::new("retained-interrupted");
        let temporary = dir.journal().with_extension("replay-journal.tmp");
        // An initialization interrupted before its rename leaves no journal, only the
        // temporary file, which is no evidence of continuity.
        std::fs::write(&temporary, "F\t0\n").unwrap();
        assert_eq!(
            HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, false, SIGNED)
                .err()
                .map(|error| error.kind()),
            Some(std::io::ErrorKind::NotFound)
        );
        {
            let mut first =
                HandshakeReplayPolicy::retained(true, SKEW, 4, &dir.0, true, SIGNED - 3 * SKEW)
                    .unwrap();
            assert_eq!(
                first.try_admit(SIGNED, None, "0xabc", &SIGNED.to_string()),
                Ok(())
            );
        }
        // A compaction interrupted before its rename leaves a partial temporary file beside
        // the previous whole journal.
        std::fs::write(&temporary, "F\t").unwrap();
        let mut reopened =
            HandshakeReplayPolicy::retained_after_restart(SKEW, 4, &dir.0, false, SIGNED).unwrap();
        assert_eq!(
            reopened.try_admit(SIGNED, None, "0xabc", &SIGNED.to_string()),
            Err(ReplayRejection::Duplicate)
        );
        // Opening compacted the journal again through the temporary file.
        assert!(!temporary.exists());
        let contents = std::fs::read_to_string(dir.journal()).unwrap();
        assert!(contents.starts_with("F\t"), "{contents}");
        assert!(contents.contains("\t0xabc\t1700000000000\n"), "{contents}");
    }

    async fn settle(
        policy: &mut HandshakeReplayPolicy,
        done: impl Fn(JournalProgress) -> bool,
    ) -> JournalProgress {
        tokio::time::timeout(crate::shared::test_wait::HANG_GUARD, async {
            loop {
                let progress = policy.journal_progress();
                if done(progress) {
                    return progress;
                }
                policy.journal_progressed().await;
            }
        })
        .await
        .expect("the journal writer reports progress")
    }

    #[tokio::test]
    async fn baseline_input_boundaries_durable_storage_failure_latches_closed() {
        let path = ReplayPath::new("storage-failure");
        let (mut policy, gate) = HandshakeReplayPolicy::durable_gated(SKEW, 4, &path.0, SIGNED);
        assert_eq!(
            policy.try_admit(SIGNED, None, "wallet", &SIGNED.to_string()),
            Ok(())
        );
        let issued = policy.journal_issued();
        gate.send(WriterStep::Fail).unwrap();
        let progress = settle(&mut policy, |progress| progress.failed).await;
        assert!(
            progress.durable_through < issued,
            "failed persistence cannot grant admission"
        );
        // The failure is latched: nothing reopens admission inside the failed process.
        let _ = gate.send(WriterStep::Write);
        assert_eq!(
            policy.try_admit(SIGNED + 1, None, "other", &(SIGNED + 1).to_string()),
            Err(ReplayRejection::Storage)
        );
    }

    #[tokio::test]
    async fn a_writer_that_failed_and_stopped_still_wakes_the_event_loop() {
        let path = ReplayPath::new("failed-wakes");
        let (mut policy, gate) = HandshakeReplayPolicy::durable_gated(SKEW, 4, &path.0, SIGNED);
        assert_eq!(
            policy.try_admit(SIGNED, None, "wallet", &SIGNED.to_string()),
            Ok(())
        );
        gate.send(WriterStep::Fail).unwrap();
        // The writer reports the failure and exits before the event loop looks.
        assert!(
            crate::shared::test_wait::until(async || {
                policy
                    .journal
                    .as_ref()
                    .is_some_and(|journal| journal.progress.has_changed().is_err())
            })
            .await
        );
        tokio::time::timeout(
            crate::shared::test_wait::HANG_GUARD,
            policy.journal_progressed(),
        )
        .await
        .expect("the failure wakes the event loop so held handshakes are refused");
        assert!(policy.journal_progress().failed);
    }

    #[tokio::test]
    async fn journal_group_commits_every_record_queued_behind_one_sync() {
        let path = ReplayPath::new("group-commit");
        let (mut policy, gate) = HandshakeReplayPolicy::durable_gated(SKEW, 16, &path.0, SIGNED);
        let ts = SIGNED.to_string();
        for wallet in ["0x1", "0x2", "0x3"] {
            assert_eq!(policy.try_admit(SIGNED, None, wallet, &ts), Ok(()));
        }
        let issued = policy.journal_issued();
        assert_eq!(issued, 3);
        assert_eq!(
            policy.journal_progress(),
            JournalProgress::default(),
            "nothing is durable before the sync"
        );
        // The writer needs one release per batch: one release makes all three durable.
        gate.send(WriterStep::Write).unwrap();
        let progress = settle(&mut policy, |progress| progress.durable_through >= issued).await;
        assert_eq!(
            progress,
            JournalProgress {
                durable_through: issued,
                failed: false
            }
        );
        let journal = std::fs::read_to_string(&path.0).unwrap();
        for wallet in ["0x1", "0x2", "0x3"] {
            assert!(
                journal.contains(&format!("\t{wallet}\t{ts}\n")),
                "{journal}"
            );
        }
    }

    #[tokio::test]
    async fn a_crash_before_the_sync_loses_only_unanswered_pairs() {
        let path = ReplayPath::new("crash");
        let ts = SIGNED.to_string();
        {
            let (mut policy, gate) =
                HandshakeReplayPolicy::durable_gated(SKEW, 16, &path.0, SIGNED);
            assert_eq!(policy.try_admit(SIGNED, None, "0xanswered", &ts), Ok(()));
            let answerable = policy.journal_issued();
            gate.send(WriterStep::Write).unwrap();
            settle(&mut policy, |progress| {
                progress.durable_through >= answerable
            })
            .await;

            assert_eq!(policy.try_admit(SIGNED, None, "0xunanswered", &ts), Ok(()));
            assert!(
                policy.journal_progress().durable_through < policy.journal_issued(),
                "its answer is still held"
            );
            // Crash: the writer stops before the batch reaches the file.
            drop(gate);
        }
        let mut restarted =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 16, &path.0, SIGNED).unwrap();
        assert_eq!(
            restarted.try_admit(SIGNED, None, "0xanswered", &ts),
            Err(ReplayRejection::Duplicate),
            "a pair that could have been answered is never admitted again"
        );
        assert_eq!(
            restarted.try_admit(SIGNED, None, "0xunanswered", &ts),
            Ok(()),
            "a pair that was never answered may be lost"
        );
    }

    #[test]
    fn zero_capacity_fails_closed() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 0);
        assert_eq!(
            p.try_admit(SIGNED, None, "wallet", "1700000000000"),
            Err(ReplayRejection::Capacity)
        );
        assert!(p.seen.is_empty());
    }

    #[test]
    fn one_wallet_cannot_take_the_replay_table_from_other_wallets() {
        let capacity = 256;
        let mut p = HandshakeReplayPolicy::new(true, SKEW, capacity);
        // One wallet signs many distinct timestamps inside the freshness window, current and
        // clock-ahead, with no source to count them against.
        let wide = i64::try_from(capacity).unwrap();
        for i in 0..wide {
            let signed = SIGNED + i * (SKEW / wide);
            assert_ne!(
                p.try_admit(SIGNED, None, "0xFlood", &signed.to_string()),
                Err(ReplayRejection::Capacity)
            );
        }
        // Other wallets are still admitted, now and later in the same window.
        assert_eq!(
            p.try_admit(SIGNED, None, "0xother", &SIGNED.to_string()),
            Ok(())
        );
        let later = SIGNED + SKEW - 1;
        assert_eq!(
            p.try_admit(later, None, "0xthird", &later.to_string()),
            Ok(())
        );
    }

    #[test]
    fn wallet_quota_counts_clock_ahead_pairs_and_frees_after_the_window() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.set_max_entries_per_wallet(2);
        let current = SIGNED.to_string();
        let ahead = (SIGNED + SKEW + 1).to_string();
        assert_eq!(p.try_admit(SIGNED, None, "0xABC", &current), Ok(()));
        // A pair signed beyond the window ahead is answered with a refusal, so it stays
        // recorded and counts against the wallet.
        assert_eq!(
            p.try_admit(SIGNED, None, "0xabc", &ahead),
            Err(ReplayRejection::FutureDated)
        );
        let refused = (SIGNED + 1).to_string();
        assert_eq!(
            p.try_admit(SIGNED + 1, Some("192.0.2.9"), "0xabc", &refused),
            Err(ReplayRejection::WalletQuota)
        );
        // The refused pair was not recorded; other wallets are unaffected.
        assert_eq!(p.seen.len(), 2);
        assert_eq!(p.try_admit(SIGNED + 1, None, "0xdef", &refused), Ok(()));
        // The answered clock-ahead pair is still consumed once it becomes current.
        assert_eq!(
            p.try_admit(SIGNED + SKEW + 1, None, "0xabc", &ahead),
            Err(ReplayRejection::Duplicate)
        );
        // Once the current pair leaves the window, the wallet has room for one more.
        let later = SIGNED + SKEW + 2;
        assert_eq!(
            p.try_admit(later, None, "0xabc", &later.to_string()),
            Ok(())
        );
        assert_eq!(p.entries_by_wallet.get("0xabc"), Some(&2));
        assert_eq!(
            p.try_admit(later, None, "0xabc", &(later + 1).to_string()),
            Err(ReplayRejection::WalletQuota)
        );
    }

    #[test]
    fn durable_replay_journal_restores_wallet_counts_across_restart() {
        let path = ReplayPath::new("wallet-quota-restart");
        {
            let mut first =
                HandshakeReplayPolicy::durable(true, SKEW, 64, &path.0, SIGNED).unwrap();
            for i in 0..3 {
                let signed = SIGNED + i;
                assert_eq!(
                    first.try_admit(SIGNED + 2, None, "0xabc", &signed.to_string()),
                    Ok(())
                );
            }
        }
        // A journal holding more than the wallet's quota still loads.
        let mut restarted =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 64, &path.0, SIGNED + 3)
                .unwrap();
        restarted.set_max_entries_per_wallet(2);
        assert_eq!(restarted.entries_by_wallet.get("0xabc"), Some(&3));
        assert_eq!(restarted.oldest_signed_ms, SIGNED);
        assert_eq!(
            restarted.try_admit(SIGNED + 3, None, "0xabc", &(SIGNED + 3).to_string()),
            Err(ReplayRejection::WalletQuota)
        );
        assert_eq!(
            restarted.try_admit(SIGNED + 3, None, "0xdef", &(SIGNED + 3).to_string()),
            Ok(())
        );
        let later = SIGNED + SKEW + 3;
        assert_eq!(
            restarted.try_admit(later, None, "0xabc", &later.to_string()),
            Ok(())
        );
        assert_eq!(restarted.entries_by_wallet.get("0xabc"), Some(&1));
    }

    #[test]
    fn whitelisted_sources_share_one_bucket_that_frees_after_the_window() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.set_max_entries_whitelisted(2);
        let ts = SIGNED.to_string();
        assert_eq!(p.try_admit(SIGNED, None, "0x1", &ts), Ok(()));
        assert_eq!(p.try_admit(SIGNED, None, "0x2", &ts), Ok(()));
        assert_eq!(
            p.try_admit(SIGNED, None, "0x3", &ts),
            Err(ReplayRejection::WhitelistedQuota)
        );
        assert_eq!(p.seen.len(), 2);
        // Counted sources keep their own quotas.
        assert_eq!(p.try_admit(SIGNED, Some("192.0.2.1"), "0x3", &ts), Ok(()));
        // Once the bucket's entries leave the window, whitelisted sources are admitted again.
        let later = SIGNED + SKEW + 1;
        assert_eq!(p.try_admit(later, None, "0x4", &later.to_string()), Ok(()));
        assert_eq!(p.entries_by_source.get(WHITELISTED_REPLAY_SOURCE), Some(&1));
        // 0 removes the bound.
        p.set_max_entries_whitelisted(0);
        for wallet in ["0x5", "0x6", "0x7"] {
            assert_eq!(p.try_admit(later, None, wallet, &later.to_string()), Ok(()));
        }
    }

    #[test]
    fn replay_table_tracks_its_oldest_entry_for_the_sweep() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.set_max_entries_per_wallet(1);
        assert_eq!(p.oldest_signed_ms, i64::MAX);
        assert_eq!(
            p.try_admit(SIGNED, None, "0xabc", &SIGNED.to_string()),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED + 5, None, "0xdef", &(SIGNED + 5).to_string()),
            Ok(())
        );
        assert_eq!(p.oldest_signed_ms, SIGNED);
        // An entry already outside the window that the tracked oldest does not cover: only a
        // full sweep would drop it, so it survives the refusal only if the sweep is skipped.
        p.seen.insert(
            ("0xstale".to_string(), (SIGNED - 1).to_string()),
            ReplayEntry {
                signed_ms: SIGNED - 1,
                sources: Vec::new(),
            },
        );
        // Inside the window the wallet refusal reaches the sweep, which returns early.
        let floor = p.forgotten_through_ms;
        assert_eq!(
            p.try_admit(SIGNED + SKEW, None, "0xabc", &(SIGNED + SKEW).to_string()),
            Err(ReplayRejection::WalletQuota)
        );
        assert_eq!((p.seen.len(), p.forgotten_through_ms), (3, floor));
        assert_eq!(p.oldest_signed_ms, SIGNED);
        // Past it, the full sweep drops both expired entries and tracks the next oldest.
        let later = SIGNED + SKEW + 1;
        assert_eq!(
            p.try_admit(later, None, "0xabc", &later.to_string()),
            Ok(())
        );
        assert_eq!(p.seen.len(), 2);
        assert_eq!(p.forgotten_through_ms, SIGNED);
        assert_eq!(p.oldest_signed_ms, SIGNED + 5);
    }

    #[test]
    fn source_quota_refuses_only_that_source_and_keeps_its_entries() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.set_max_entries_per_source(2);
        let ts = SIGNED.to_string();
        assert_eq!(p.try_admit(SIGNED, Some("192.0.2.1"), "0x1", &ts), Ok(()));
        assert_eq!(p.try_admit(SIGNED, Some("192.0.2.1"), "0x2", &ts), Ok(()));
        assert_eq!(
            p.try_admit(SIGNED, Some("192.0.2.1"), "0x3", &ts),
            Err(ReplayRejection::SourceQuota)
        );
        // The refused pair was not recorded, and the source's entries were not dropped.
        assert_eq!(p.seen.len(), 2);
        assert_eq!(
            p.try_admit(SIGNED, Some("192.0.2.1"), "0x1", &ts),
            Err(ReplayRejection::Duplicate)
        );
        // Another source, and a pair with no source, still have room.
        assert_eq!(p.try_admit(SIGNED, Some("192.0.2.2"), "0x3", &ts), Ok(()));
        assert_eq!(p.try_admit(SIGNED, None, "0x4", &ts), Ok(()));
        // Once the source's entries leave the freshness window, its quota is free again.
        let later = SIGNED + SKEW + 1;
        assert_eq!(
            p.try_admit(later, Some("192.0.2.1"), "0x5", &later.to_string()),
            Ok(())
        );
        assert_eq!(p.entries_by_source.get("192.0.2.1"), Some(&1));
        assert_eq!(
            p.try_admit(later, Some("192.0.2.1"), "0x1", &ts),
            Err(ReplayRejection::Forgotten)
        );
    }

    #[test]
    fn ipv6_peers_share_the_quota_of_their_slash_48_site() {
        let mut p = HandshakeReplayPolicy::new(true, SKEW, 4096);
        p.set_max_entries_per_source(2);
        let ts = SIGNED.to_string();
        // Two /64s of one /48 site take its whole quota.
        assert_eq!(
            p.try_admit(SIGNED, Some("2001:db8:1:1::1"), "0x1", &ts),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED, Some("2001:db8:1:2::1"), "0x2", &ts),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED, Some("2001:db8:1:3::1"), "0x3", &ts),
            Err(ReplayRejection::SourceQuota)
        );
        // Another /48 has its own quota, and IPv4 (also v4-mapped) is counted by address only.
        assert_eq!(
            p.try_admit(SIGNED, Some("2001:db8:2:1::1"), "0x3", &ts),
            Ok(())
        );
        assert_eq!(
            p.try_admit(SIGNED, Some("::ffff:192.0.2.1"), "0x4", &ts),
            Ok(())
        );
        assert_eq!(p.entries_by_source.get("192.0.2.1"), Some(&1));
        // Expiry releases both the /64 and the /48 counts.
        let later = SIGNED + SKEW + 1;
        assert_eq!(
            p.try_admit(later, Some("2001:db8:1:3::1"), "0x5", &later.to_string()),
            Ok(())
        );
        assert_eq!(p.entries_by_source.get("2001:db8:1::/48"), Some(&1));
        assert_eq!(p.entries_by_source.get("2001:db8:1:1::/64"), None);
    }

    #[test]
    fn source_quota_refusal_journals_nothing_and_admitted_pairs_survive_restart() {
        let path = ReplayPath::new("source-quota");
        let ts = SIGNED.to_string();
        {
            let mut first = HandshakeReplayPolicy::durable(true, SKEW, 4, &path.0, SIGNED).unwrap();
            first.set_max_entries_per_source(1);
            assert_eq!(
                first.try_admit(SIGNED, Some("192.0.2.1"), "0x1", &ts),
                Ok(())
            );
            assert_eq!(
                first.try_admit(SIGNED, Some("192.0.2.1"), "0x2", &ts),
                Err(ReplayRejection::SourceQuota)
            );
        }
        let mut restarted =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 4, &path.0, SIGNED + 1)
                .unwrap();
        restarted.set_max_entries_per_source(1);
        assert_eq!(
            restarted.try_admit(SIGNED + 1, Some("192.0.2.2"), "0x1", &ts),
            Err(ReplayRejection::Duplicate)
        );
        // Restored pairs carry no source, so they do not count against one after restart.
        assert_eq!(
            restarted.try_admit(SIGNED + 1, Some("192.0.2.1"), "0x2", &ts),
            Ok(())
        );
    }

    /// The wallet, source and whitelisted counts as the table implies them.
    fn counts_from_table(
        policy: &HandshakeReplayPolicy,
    ) -> (
        std::collections::HashMap<String, usize>,
        std::collections::HashMap<String, usize>,
    ) {
        let mut by_wallet = std::collections::HashMap::new();
        let mut by_source = std::collections::HashMap::new();
        for ((wallet, _), entry) in &policy.seen {
            *by_wallet.entry(wallet.clone()).or_default() += 1;
            for source in &entry.sources {
                *by_source.entry(source.clone()).or_default() += 1;
            }
        }
        (by_wallet, by_source)
    }

    #[tokio::test]
    async fn wallet_quota_refusal_while_a_write_is_pending_issues_and_counts_nothing() {
        let path = ReplayPath::new("quota-pending");
        let (mut policy, gate) = HandshakeReplayPolicy::durable_gated(SKEW, 16, &path.0, SIGNED);
        policy.set_max_entries_per_wallet(2);
        let ts = SIGNED.to_string();
        assert_eq!(
            policy.try_admit(SIGNED, Some("192.0.2.1"), "0xw", &ts),
            Ok(())
        );
        let ts2 = (SIGNED + 1).to_string();
        assert_eq!(policy.try_admit(SIGNED + 1, None, "0xw", &ts2), Ok(()));
        let issued = policy.journal_issued();
        assert_eq!(issued, 2);
        assert_eq!(
            policy.journal_progress(),
            JournalProgress::default(),
            "both admitted pairs are still waiting for their sync"
        );
        let wallets = policy.entries_by_wallet.clone();
        let sources = policy.entries_by_source.clone();
        assert_eq!(wallets.get("0xw"), Some(&2));
        assert_eq!(sources.get("192.0.2.1"), Some(&1));
        assert_eq!(sources.get(WHITELISTED_REPLAY_SOURCE), Some(&1));

        let refused = (SIGNED + 2).to_string();
        for ip in [Some("192.0.2.1"), Some("192.0.2.2"), None] {
            assert_eq!(
                policy.try_admit(SIGNED + 2, ip, "0xW", &refused),
                Err(ReplayRejection::WalletQuota),
                "{ip:?}"
            );
        }
        assert_eq!(
            policy.journal_issued(),
            issued,
            "a refusal issues no record"
        );
        assert_eq!(policy.seen.len(), 2);
        assert!(
            !policy
                .seen
                .contains_key(&("0xw".to_string(), refused.clone()))
        );
        assert_eq!(policy.entries_by_wallet, wallets);
        assert_eq!(policy.entries_by_source, sources);

        gate.send(WriterStep::Write).unwrap();
        let progress = settle(&mut policy, |progress| progress.durable_through >= issued).await;
        assert_eq!(
            progress,
            JournalProgress {
                durable_through: issued,
                failed: false
            }
        );
        let journal = std::fs::read_to_string(&path.0).unwrap();
        assert!(journal.contains(&format!("\t0xw\t{ts}\n")), "{journal}");
        assert!(journal.contains(&format!("\t0xw\t{ts2}\n")), "{journal}");
        assert!(
            !journal.contains(&format!("\t0xw\t{refused}\n")),
            "{journal}"
        );
    }

    #[tokio::test]
    async fn a_failed_write_keeps_quota_counts_matching_the_table_until_they_expire() {
        let path = ReplayPath::new("quota-failed");
        let (mut policy, gate) = HandshakeReplayPolicy::durable_gated(SKEW, 16, &path.0, SIGNED);
        policy.set_max_entries_per_wallet(2);
        let ts = SIGNED.to_string();
        let ts2 = (SIGNED + 1).to_string();
        assert_eq!(
            policy.try_admit(SIGNED, Some("192.0.2.1"), "0xw", &ts),
            Ok(())
        );
        assert_eq!(policy.try_admit(SIGNED + 1, None, "0xw", &ts2), Ok(()));
        let issued = policy.journal_issued();
        gate.send(WriterStep::Fail).unwrap();
        let progress = settle(&mut policy, |progress| progress.failed).await;
        assert!(progress.durable_through < issued);

        // The admitted entries stay in the table, counted exactly once each.
        let (wallets, sources) = counts_from_table(&policy);
        assert_eq!(policy.seen.len(), 2);
        assert_eq!(policy.entries_by_wallet, wallets);
        assert_eq!(policy.entries_by_wallet.get("0xw"), Some(&2));
        assert_eq!(policy.entries_by_source, sources);
        assert_eq!(policy.entries_by_source.get("192.0.2.1"), Some(&1));
        assert_eq!(
            policy.entries_by_source.get(WHITELISTED_REPLAY_SOURCE),
            Some(&1)
        );

        // Admission is closed, for this wallet and every other, and a refusal changes nothing.
        for wallet in ["0xw", "0xother"] {
            assert_eq!(
                policy.try_admit(
                    SIGNED + 2,
                    Some("192.0.2.2"),
                    wallet,
                    &(SIGNED + 2).to_string()
                ),
                Err(ReplayRejection::Storage)
            );
        }
        let later = SIGNED + 1 + SKEW + 1;
        assert_eq!(
            policy.try_admit(later, None, "0xother", &later.to_string()),
            Err(ReplayRejection::Storage)
        );
        assert_eq!(policy.seen.len(), 2);
        assert_eq!(policy.entries_by_wallet, wallets);
        assert_eq!(policy.entries_by_source, sources);

        // A sweep after the window drops both entries and every count reaches zero and is removed.
        policy.sweep_expired(later);
        assert!(policy.seen.is_empty());
        assert!(
            policy.entries_by_wallet.is_empty(),
            "{:?}",
            policy.entries_by_wallet
        );
        assert!(
            policy.entries_by_source.is_empty(),
            "{:?}",
            policy.entries_by_source
        );
        assert_eq!(policy.forgotten_through_ms, SIGNED + 1);
        assert_eq!(policy.oldest_signed_ms, i64::MAX);
        assert!(policy.journal_progress().failed);
        assert_eq!(
            policy.try_admit(later, None, "0xw", &later.to_string()),
            Err(ReplayRejection::Storage),
            "the failure stays latched after the counts drain"
        );
    }

    #[tokio::test]
    async fn a_wallet_quota_refusal_whose_sweep_journals_a_floor_still_records_nothing() {
        let path = ReplayPath::new("quota-sweep-floor");
        let fresh = SIGNED + SKEW;
        let refused_at = fresh + 1;
        let refused = refused_at.to_string();
        {
            let (mut policy, gate) =
                HandshakeReplayPolicy::durable_gated(SKEW, 16, &path.0, SIGNED);
            policy.set_max_entries_per_wallet(1);
            assert_eq!(
                policy.try_admit(SIGNED, Some("192.0.2.9"), "0xold", &SIGNED.to_string()),
                Ok(())
            );
            assert_eq!(
                policy.try_admit(fresh, Some("192.0.2.1"), "0xw", &fresh.to_string()),
                Ok(())
            );
            let issued = policy.journal_issued();
            gate.send(WriterStep::Write).unwrap();
            settle(&mut policy, |progress| progress.durable_through >= issued).await;

            // The wallet is full, so the refusal sweeps; the sweep drops the other wallet's
            // expired entry and issues its floor, and the wallet is still full.
            assert_eq!(
                policy.try_admit(refused_at, Some("192.0.2.1"), "0xw", &refused),
                Err(ReplayRejection::WalletQuota)
            );
            assert_eq!(
                policy.journal_issued(),
                issued + 1,
                "the floor is the only record the refusal issues"
            );
            assert_eq!(policy.forgotten_through_ms, SIGNED);
            assert_eq!(policy.seen.len(), 1);
            assert!(
                !policy
                    .seen
                    .contains_key(&("0xw".to_string(), refused.clone()))
            );
            let (wallets, sources) = counts_from_table(&policy);
            assert_eq!(policy.entries_by_wallet, wallets);
            assert_eq!(policy.entries_by_source, sources);
            assert_eq!(policy.entries_by_wallet.get("0xold"), None);
            assert_eq!(policy.entries_by_source.get("192.0.2.9"), None);

            // The floor's write fails: the refusal has already been answered as a refusal, and
            // the pair it refused was never recorded.
            gate.send(WriterStep::Fail).unwrap();
            settle(&mut policy, |progress| progress.failed).await;
            assert_eq!(policy.seen.len(), 1);
            assert_eq!(policy.entries_by_wallet.get("0xw"), Some(&1));
            assert_eq!(
                policy.try_admit(refused_at, Some("192.0.2.1"), "0xw", &refused),
                Err(ReplayRejection::Storage)
            );
        }
        let journal = std::fs::read_to_string(&path.0).unwrap();
        assert!(!journal.contains(&format!("\t{refused}\n")), "{journal}");
        let mut restarted =
            HandshakeReplayPolicy::durable_after_restart(true, SKEW, 16, &path.0, refused_at)
                .unwrap();
        assert_eq!(
            restarted.try_admit(refused_at, Some("192.0.2.1"), "0xw", &refused),
            Ok(()),
            "the refused pair was never recorded, so it is still a first use"
        );
        assert_eq!(
            restarted.try_admit(refused_at, None, "0xw", &fresh.to_string()),
            Err(ReplayRejection::Duplicate)
        );
    }

    #[test]
    fn attempt_throttle_rejects_after_max() {
        let p = HandshakeAttemptPolicy::new(2);

        assert_eq!(p.try_record_attempt(0), Some(1));
        assert_eq!(p.try_record_attempt(1), Some(2));
        assert_eq!(p.try_record_attempt(2), None);
    }

    #[test]
    fn attempt_throttle_disabled_when_max_zero() {
        let p = HandshakeAttemptPolicy::new(0);
        assert_eq!(p.try_record_attempt(255), Some(255));
    }

    #[test]
    fn pre_auth_budget_caps_global_in_flight() {
        let mut a = PreAuthAdmission::new(0, 2);
        assert_eq!(a.try_admit(1, "1.1.1.1"), AdmitResult::Ok);
        assert_eq!(a.try_admit(2, "2.2.2.2"), AdmitResult::Ok);
        assert_eq!(a.try_admit(3, "3.3.3.3"), AdmitResult::BudgetExhausted);
        assert_eq!(a.in_flight(), 2);

        a.release_on_promotion(1);
        assert_eq!(a.in_flight(), 1);
        assert_eq!(a.try_admit(3, "3.3.3.3"), AdmitResult::Ok);
    }

    #[test]
    fn pre_auth_per_ip_cap_isolates_one_ip() {
        let mut a = PreAuthAdmission::new(2, 0);
        assert_eq!(a.try_admit(1, "1.1.1.1"), AdmitResult::Ok);
        assert_eq!(a.try_admit(2, "1.1.1.1"), AdmitResult::Ok);
        assert_eq!(a.try_admit(3, "1.1.1.1"), AdmitResult::IpLimitExhausted);

        assert_eq!(a.try_admit(4, "2.2.2.2"), AdmitResult::Ok);

        a.release_on_disconnect(1);
        assert_eq!(a.try_admit(3, "1.1.1.1"), AdmitResult::Ok);
    }

    #[test]
    fn pre_auth_release_is_idempotent() {
        let mut a = PreAuthAdmission::new(0, 4);
        a.try_admit(1, "1.1.1.1");
        a.release_on_promotion(1);

        a.release_on_disconnect(1);
        assert_eq!(a.in_flight(), 0);
    }

    #[test]
    fn pre_auth_refusal_reason_maps_codes() {
        assert_eq!(pre_auth_refusal_reason(AdmitResult::Ok), None);
        assert_eq!(
            pre_auth_refusal_reason(AdmitResult::IpLimitExhausted),
            Some(DisconnectReason::PreAuthIpLimitExhausted)
        );
        assert_eq!(
            pre_auth_refusal_reason(AdmitResult::BudgetExhausted),
            Some(DisconnectReason::PreAuthBudgetExhausted)
        );
    }

    #[test]
    fn disconnect_reason_codes_match_upstream() {
        assert_eq!(DisconnectReason::AuthTimeout.code(), 2);
        assert_eq!(DisconnectReason::DuplicateSession.code(), 4);
        assert_eq!(DisconnectReason::Banned.code(), 5);
        assert_eq!(DisconnectReason::HandshakeReplayRejected.code(), 14);
        assert_eq!(DisconnectReason::InvalidEmoteField.code(), 12);
        assert_eq!(DisconnectReason::InvalidHandshakeField.code(), 15);
        assert_eq!(DisconnectReason::InvalidSceneListenerField.code(), 19);
    }

    /// Codes this fork adds; upstream Pulse has none of them.
    #[test]
    fn fork_disconnect_reason_codes_are_stable() {
        assert_eq!(DisconnectReason::SceneListenerGrantRejected.code(), 20);
    }
}
