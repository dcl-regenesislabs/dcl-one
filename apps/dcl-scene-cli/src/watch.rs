use crate::build::{self, BuildOptions};
use crate::entrypoint;
use crate::esbuild::{self, EsbuildOptions};
use crate::live_reload::ReloadEvent;
use crate::scene::Project;
use crate::split;
use crate::ux::{self, TrySteps, UserError};
use anyhow::Result;
use notify::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A batch closes `QUIET` after its last event (a save is several events a few
/// ms apart), and no later than `DEBOUNCE` after the first. Once the writer is
/// known to be done with every file in the batch (it closed the file, or
/// renamed the finished file into place), `SETTLE` is enough: the wait that is
/// left only gathers the other files of the same save.
const QUIET: Duration = Duration::from_millis(20);
const SETTLE: Duration = Duration::from_millis(4);
const DEBOUNCE: Duration = Duration::from_millis(100);

/// What the watcher's thread tells the batcher.
#[derive(Debug)]
enum Seen {
    /// The path changed: it joins the batch, and its writer may not be done.
    Changed(PathBuf),
    /// The path's writer is done with it. Linux reports this (close after
    /// write, rename into place); elsewhere a batch only ever closes on
    /// `QUIET`.
    Settled(PathBuf),
}

fn seen(event: notify::Event) -> Vec<Seen> {
    use notify::EventKind;
    use notify::event::{AccessKind, AccessMode, ModifyKind, RenameMode};
    match event.kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => {
            event.paths.into_iter().map(Seen::Settled).collect()
        }
        EventKind::Access(_) => Vec::new(),
        EventKind::Modify(ModifyKind::Name(RenameMode::To | RenameMode::Both)) => {
            let landed = event.paths.last().cloned();
            event
                .paths
                .into_iter()
                .map(Seen::Changed)
                .chain(landed.map(Seen::Settled))
                .collect()
        }
        _ => event.paths.into_iter().map(Seen::Changed).collect(),
    }
}

/// The next batch of relevant paths, `None` once the watcher is gone.
async fn next_batch_from(
    rx: &mut mpsc::UnboundedReceiver<Seen>,
    root: &Path,
) -> Option<Vec<PathBuf>> {
    loop {
        let mut batch = Vec::new();
        // Paths in the batch whose writer has not been seen to finish.
        let mut open: Vec<PathBuf> = Vec::new();
        let mut take = |seen: Seen, batch: &mut Vec<PathBuf>| match seen {
            Seen::Changed(p) => {
                if is_relevant(root, &p) {
                    if !open.contains(&p) {
                        open.push(p.clone());
                    }
                    batch.push(p);
                }
                !batch.is_empty() && open.is_empty()
            }
            Seen::Settled(p) => {
                open.retain(|o| o != &p);
                !batch.is_empty() && open.is_empty()
            }
        };
        let mut settled = take(rx.recv().await?, &mut batch);
        let deadline = tokio::time::Instant::now() + DEBOUNCE;
        loop {
            let wait = if settled { SETTLE } else { QUIET };
            let until = deadline.min(tokio::time::Instant::now() + wait);
            match tokio::time::timeout_at(until, rx.recv()).await {
                Ok(Some(seen)) => settled = take(seen, &mut batch),
                Ok(None) => return (!batch.is_empty()).then_some(batch),
                Err(_) => break,
            }
        }
        if !batch.is_empty() {
            return Some(batch);
        }
    }
}

pub struct FsWatcher {
    _watcher: std::sync::Arc<std::sync::Mutex<notify::RecommendedWatcher>>,
    rx: mpsc::UnboundedReceiver<Seen>,
    root: PathBuf,
}

fn watch_error(path: &Path, e: notify::Error) -> anyhow::Error {
    UserError::new(
        format!(
            "could not watch {} for changes (system watch limit reached?)",
            path.display()
        ),
        TrySteps::one("raise the limit: sudo sysctl fs.inotify.max_user_watches=524288")
            .and("or run dcl-scene-cli start --no-watch"),
    )
    .caused_by(e)
    .into()
}

/// The relevant files already under `dir`, for a directory that appeared
/// with files in it before its watch was in place.
fn relevant_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => relevant_files(root, &path, out),
            Ok(_) if is_relevant(root, &path) => out.push(path),
            _ => {}
        }
    }
}

impl FsWatcher {
    /// Watches the root's own entries and, recursively, each of its
    /// directories that can hold scene input. The ones [`is_relevant`] drops
    /// whole (`node_modules`, `bin`, dot-directories) are never walked: an
    /// installed `node_modules` is thousands of directories, and a watch on
    /// each is what a start would otherwise wait for.
    pub fn new(root: &Path) -> Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel::<Seen>();
        let (dirs_tx, dirs_rx) = std::sync::mpsc::channel::<PathBuf>();
        let events = tx.clone();
        let top = root.to_path_buf();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(event) = res else { return };
            if matches!(
                event.kind,
                notify::EventKind::Create(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            ) {
                for path in event.paths.iter().filter(|p| p.parent() == Some(&top)) {
                    let _ = dirs_tx.send(path.clone());
                }
            }
            for seen in seen(event) {
                let _ = events.send(seen);
            }
        })
        .map_err(|e| {
            anyhow::Error::from(
                UserError::new(
                    "could not start the file watcher",
                    TrySteps::one(
                        "on Linux, raise the inotify limit: sudo sysctl fs.inotify.max_user_instances=512",
                    )
                    .and("to build once without watching, run dcl-scene-cli build"),
                )
                .caused_by(e),
            )
        })?;
        watcher
            .watch(root, RecursiveMode::NonRecursive)
            .map_err(|e| watch_error(root, e))?;
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let path = entry.path();
            if holds_scene_input(root, &path) {
                watcher
                    .watch(&path, RecursiveMode::Recursive)
                    .map_err(|e| watch_error(&path, e))?;
            }
        }
        let watcher = std::sync::Arc::new(std::sync::Mutex::new(watcher));
        // A directory that appears at the root later is watched from its own
        // thread: the watcher's callback cannot add a watch, and the batcher
        // is not polled while a build runs. The thread ends with the watcher,
        // whose callback holds the only sender.
        let weak = std::sync::Arc::downgrade(&watcher);
        let top = root.to_path_buf();
        std::thread::spawn(move || {
            while let Ok(dir) = dirs_rx.recv() {
                if !holds_scene_input(&top, &dir) {
                    continue;
                }
                let Some(watcher) = weak.upgrade() else {
                    return;
                };
                let watched = watcher
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .watch(&dir, RecursiveMode::Recursive);
                drop(watcher);
                if let Err(e) = watched {
                    ux::report_watch(&watch_error(&dir, e));
                    continue;
                }
                let mut found = Vec::new();
                relevant_files(&top, &dir, &mut found);
                for path in found {
                    let _ = tx.send(Seen::Changed(path.clone()));
                    let _ = tx.send(Seen::Settled(path));
                }
            }
        });
        Ok(Self {
            _watcher: watcher,
            rx,
            root: root.to_path_buf(),
        })
    }

    pub async fn next_batch(&mut self) -> Option<Vec<PathBuf>> {
        next_batch_from(&mut self.rx, &self.root).await
    }
}

/// Root entries whose whole subtree [`is_relevant`] drops.
fn ignored_at_root(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "bin")
}

/// A directory directly under `root` that can hold scene input.
fn holds_scene_input(root: &Path, path: &Path) -> bool {
    path.parent() == Some(root)
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| !ignored_at_root(n))
        && path.is_dir()
}

pub fn is_relevant(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let first = rel.components().next().and_then(|c| c.as_os_str().to_str());
    if first.is_some_and(ignored_at_root) {
        return false;
    }
    matches!(
        rel.to_str(),
        Some("package.json" | "scene.json" | "tsconfig.json")
    ) || is_model(path)
        || matches!(
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "ts" | "tsx"
                | "js"
                | "jsx"
                | "mjs"
                | "cjs"
                | "json"
                | "composite"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "ktx2"
                | "mp3"
                | "ogg"
                | "wav"
                | "mp4"
                | "webm"
                | "bin"
        )
}

pub fn is_model(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("glb") || e.eq_ignore_ascii_case("gltf"))
}

/// Splits a batch into (model, removed) pairs and everything else. Deletion is
/// judged by what is on disk, not by the notify event kind: an atomic save and a
/// trash-style delete both end with the path present/absent, which is all the
/// explorer needs to pick UMT_CHANGE vs UMT_REMOVE.
fn partition_batch(paths: Vec<PathBuf>) -> (Vec<(PathBuf, bool)>, Vec<PathBuf>) {
    let (mut models, code): (Vec<_>, Vec<_>) = paths.into_iter().partition(|p| is_model(p));
    models.sort();
    models.dedup();
    let models = models
        .into_iter()
        .map(|p| {
            let removed = !p.exists();
            (p, removed)
        })
        .collect();
    (models, code)
}

/// `start --json`: one rebuild of the running preview, with the `main` file
/// of scene.json and the saved files that started it. Absolute paths.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RebuildEvent {
    event: &'static str,
    output: String,
    changed: Vec<String>,
    duration_ms: u64,
}

/// `output` has one meaning for each build kind: the file the client loads,
/// never a chunk the built-in bundler wrote beside it.
pub fn rebuild_event(project: &Project, changed: &[PathBuf], took: Duration) {
    let Ok(main) = project.main_output() else {
        return;
    };
    let mut changed: Vec<String> = changed.iter().map(|p| p.display().to_string()).collect();
    changed.sort();
    changed.dedup();
    ux::event(&RebuildEvent {
        event: "rebuild",
        output: project.root.join(main).display().to_string(),
        changed,
        duration_ms: crate::casts::millis_u64(took),
    });
}

struct SplitState {
    sdk_opts: EsbuildOptions,
    registry: Vec<&'static str>,
    /// The `~sdk/script-utils` module the chunk was last built with: a composite
    /// edit can flip it between the stub and the real runtime with no registry
    /// key changing.
    script_utils: String,
    /// Content hash of `sdk_opts.outfile` when last built by this session, so a
    /// concurrent one-shot `build` (e.g. `--ignoreComposite`) overwriting the
    /// SDK chunk on disk forces a rebuild before signaling reload.
    outfile_hash: Option<u64>,
    generated_dir: PathBuf,
}

/// Keep the custom path separate: constructing a built-in session writes a
/// loader, even when the caller requested --skip-build.
pub enum WatchSession {
    Builtin(Box<BuiltinWatchSession>),
    Custom {
        project: Project,
        opts: BuildOptions,
    },
}

impl WatchSession {
    pub async fn create(
        project: Project,
        opts: &BuildOptions,
        initial_build: bool,
        steps: &mut ux::Steps,
    ) -> Result<Self> {
        if let Some(script) = crate::build_script::selected(&project, opts)? {
            let project = Project::load(&project.root)?;
            if initial_build {
                // The step line is the narration; a second "completed" note would repeat it.
                let narrated = BuildOptions {
                    quiet: true,
                    ..opts.clone()
                };
                let started = std::time::Instant::now();
                let built = crate::build_script::run(project.clone(), &narrated, &script).await?;
                steps.done(format!(
                    "Build script saved {}",
                    crate::build_script::summary(&built, started.elapsed(), "")
                ));
            }
            return Ok(Self::Custom {
                project,
                opts: opts.clone(),
            });
        }
        Ok(Self::Builtin(Box::new(
            BuiltinWatchSession::create(project, opts, initial_build, steps).await?,
        )))
    }

    pub fn project(&self) -> &Project {
        match self {
            Self::Builtin(s) => s.project(),
            Self::Custom { project, .. } => project,
        }
    }

    pub fn is_custom(&self) -> bool {
        matches!(self, Self::Custom { .. })
    }

    pub async fn run(self, mut fs: FsWatcher, notify: impl Fn(ReloadEvent)) -> Result<()> {
        let (project, opts) = match self {
            Self::Builtin(s) => return s.run(fs, notify).await,
            Self::Custom { project, opts } => (project, opts),
        };
        // A script's output directory must be distinct from its sources. Ignore
        // it as well as bin/.dcl-one so generated chunks cannot trigger a loop.
        while let Some(mut batch) = fs.next_batch().await {
            let main = match Project::load(&project.root).and_then(|p| p.main_output()) {
                Ok(main) => project.root.join(main),
                Err(e) => {
                    ux::report_build(&e);
                    continue;
                }
            };
            let output_dir = main.parent().filter(|p| *p != project.root);
            batch.retain(|p| p != &main && !output_dir.is_some_and(|d| p.starts_with(d)));
            let (models, paths) = partition_batch(batch);
            if paths.is_empty() {
                for (path, removed) in models {
                    notify(ReloadEvent::Model { path, removed });
                }
                continue;
            }
            let _attempt = ux::build_attempt();
            // Reload package.json and scene.json on every build. Never fall back
            // to a built-in build when a script reports a failure.
            let narrated = BuildOptions {
                quiet: true,
                ..opts.clone()
            };
            // Said before the script runs: a custom build can take seconds, and its
            // silence would otherwise read as a save that was never noticed.
            if ux::custom_build_note()
                && let Ok(Some(script)) = crate::build_script::command(&project.root)
            {
                ux::note_clocked(format!("\u{25b8} custom build: {script}"));
            }
            let started = std::time::Instant::now();
            match build::build_as(&narrated, build::BuildMode::Preview).await {
                Ok(built) => {
                    ux::note_clocked(format!(
                        "\u{21bb} rebuilt {}",
                        crate::build_script::summary(&built, started.elapsed(), ux::RESTORE_DIM)
                    ));
                    rebuild_event(&built.project, &paths, started.elapsed());
                    notify(ReloadEvent::Scene)
                }
                Err(e) => ux::report_build(&e),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    ctime_ns: i128,
}

impl FileStamp {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        let (ino, ctime_ns) = {
            use std::os::unix::fs::MetadataExt as _;
            (
                meta.ino(),
                i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec()),
            )
        };
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            ctime_ns,
        }
    }

    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        meta.is_file().then(|| Self::from_meta(&meta))
    }

    fn of_regular(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        (!meta.file_type().is_symlink() && meta.is_file()).then(|| Self::from_meta(&meta))
    }
}

/// Session-scoped cache for prebuilt SDK verification and installed chunk
/// copies, keyed on lightweight `stat` stamps so unchanged saves avoid
/// synchronously re-reading the prebuilt SDK chunks.
#[derive(Default)]
struct PrebuiltCache {
    archive_stamp: Option<FileStamp>,
    registry_stamp: Option<FileStamp>,
    core_src_stamp: Option<FileStamp>,
    smart_src_stamp: Option<FileStamp>,
    verified: build::PrebuiltVerify,
    core_dst_stamp: Option<FileStamp>,
    smart_dst_stamp: Option<FileStamp>,
}

impl PrebuiltCache {
    fn refresh_sources(&mut self, project: &Project, chunks: &crate::prebuilt::Prebuilt) {
        let archive_stamp = FileStamp::of(&project.root.join(crate::init::ARCHIVE_MARKER));
        let manifest_path = chunks
            .registry
            .clone()
            .unwrap_or_else(|| chunks.core.with_file_name("registry.json"));
        let registry_stamp = FileStamp::of(&manifest_path);
        let core_src_stamp = FileStamp::of(&chunks.core);
        let smart_src_stamp = chunks.smart.as_deref().and_then(FileStamp::of);

        if archive_stamp != self.archive_stamp
            || registry_stamp != self.registry_stamp
            || core_src_stamp != self.core_src_stamp
            || smart_src_stamp != self.smart_src_stamp
        {
            self.archive_stamp = archive_stamp;
            self.registry_stamp = registry_stamp;
            self.core_src_stamp = core_src_stamp;
            self.smart_src_stamp = smart_src_stamp;
            self.verified = build::PrebuiltVerify::default();
            self.core_dst_stamp = None;
            self.smart_dst_stamp = None;
        }
    }
}

#[derive(Clone, Debug)]
struct GeneratedSummary {
    max_composite_entity: u32,
    has_scripts: bool,
    editor_scene: bool,
    script_paths: Vec<String>,
}

impl From<&entrypoint::Generated> for GeneratedSummary {
    fn from(g: &entrypoint::Generated) -> Self {
        Self {
            max_composite_entity: g.max_composite_entity,
            has_scripts: g.has_scripts,
            editor_scene: g.editor_scene,
            script_paths: g.script_paths.clone(),
        }
    }
}

/// Session-scoped cache of `.dcl-one/*` generated inputs so plain `.ts` edits
/// do not re-parse composites or reprint skipped-script warnings, while any
/// out-of-band overwrite of `.dcl-one/*` (for example a concurrent
/// `build --ignoreComposite`) still triggers regeneration.
struct GeneratedCache {
    summary: GeneratedSummary,
    file_hashes: Vec<(PathBuf, u64)>,
}

impl GeneratedCache {
    fn from_generated(generated: &entrypoint::Generated, custom_entry_point: bool) -> Self {
        let files: &[&str] = if custom_entry_point {
            &["entrypoint.ts"]
        } else {
            &[
                "entrypoint.ts",
                "all-composites.js",
                "script-utils.js",
                "sdk-boot.js",
            ]
        };
        let file_hashes = files
            .iter()
            .filter_map(|name| {
                let path = generated.dir.join(name);
                file_fnv1a(&path).map(|hash| (path, hash))
            })
            .collect();
        Self {
            summary: GeneratedSummary::from(generated),
            file_hashes,
        }
    }

    fn outputs_intact(&self) -> bool {
        !self.file_hashes.is_empty()
            && self
                .file_hashes
                .iter()
                .all(|(path, expected)| file_fnv1a(path) == Some(*expected))
    }

    fn needs_regenerate(&self, root: &Path, paths: &[PathBuf]) -> bool {
        if !self.outputs_intact() {
            return true;
        }
        paths.iter().any(|p| {
            if p.extension().and_then(|e| e.to_str()) == Some("composite") {
                return true;
            }
            if p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| matches!(n, "package.json" | "scene.json"))
            {
                return true;
            }
            let Ok(rel) = p.strip_prefix(root) else {
                return false;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            self.summary.script_paths.iter().any(|s| s == &rel_str)
        })
    }
}

pub struct BuiltinWatchSession {
    project: Project,
    es_opts: EsbuildOptions,
    ignore_composite: bool,
    custom_entry_point: bool,
    generated: Option<GeneratedCache>,
    split: SplitState,
    /// `Some` when the toolchain ships prebuilt chunks: the SDK chunk is copied
    /// rather than bundled, and the smart-item chunk is a separate file.
    prebuilt: Option<crate::prebuilt::Prebuilt>,
    prebuilt_cache: PrebuiltCache,
    loader: split::Loader,
    typecheck: build::BackgroundCheck,
    type_checking: bool,
    built_in: bool,
}

impl BuiltinWatchSession {
    pub async fn create(
        project: Project,
        opts: &BuildOptions,
        initial_build: bool,
        steps: &mut ux::Steps,
    ) -> Result<Self> {
        let (staged, registry, script_utils, outfile_hash, generated_cache, prebuilt_cache) = {
            let _lock = build::acquire_build_lock(&project.root).await?;
            let mut staged = build::stage(&project, opts, &project.root)?;
            let mut prebuilt_cache = PrebuiltCache::default();
            if initial_build {
                let smart = build::emit_chunks(&project, &staged, &project.root, steps).await?;
                staged.loader.smart_installed = smart;
                let stale_smart = (staged.prebuilt.is_some() && !smart)
                    .then(|| project.root.join(&staged.loader.paths.smart));
                dcl_scene_authoring::write_loader_then_cleanup(
                    || staged.loader.write(),
                    stale_smart.as_deref(),
                )?;
                if let Some(chunks) = &staged.prebuilt {
                    prebuilt_cache.refresh_sources(&project, chunks);
                    prebuilt_cache.verified = build::PrebuiltVerify {
                        core: true,
                        smart: smart
                            || staged.generated.editor_scene
                            || staged.generated.has_scripts,
                        archive: staged.generated.has_scripts,
                    };
                    prebuilt_cache.core_dst_stamp = FileStamp::of_regular(&staged.sdk_opts.outfile);
                    if smart {
                        prebuilt_cache.smart_dst_stamp =
                            FileStamp::of_regular(&project.root.join(&staged.loader.paths.smart));
                    }
                }
                steps.done(format!(
                    "Loader stub saved {}",
                    ux::rel_to(&project.root, &staged.loader.outfile)
                ));
            } else {
                staged.loader.smart_installed = existing_smart_installed(&project, &staged);
                let expected = staged.loader.render();
                if std::fs::read_to_string(&staged.loader.outfile)
                    .ok()
                    .as_deref()
                    != Some(expected.as_str())
                {
                    staged.loader.write()?;
                }
            }
            let registry = split::registry_keys(&project, staged.generated.has_scripts);
            let script_utils = read_script_utils(&staged.generated.dir);
            let generated_cache =
                GeneratedCache::from_generated(&staged.generated, opts.custom_entry_point);
            // Only trust the on-disk SDK chunk hash when this session built the
            // source-path SDK chunk itself; under `--skip-build` or prebuilt mode
            // keep it `None`.
            let outfile_hash = if initial_build && staged.prebuilt.is_none() {
                file_fnv1a(&staged.sdk_opts.outfile)
            } else {
                None
            };
            (
                staged,
                registry,
                script_utils,
                outfile_hash,
                generated_cache,
                prebuilt_cache,
            )
        };
        let build::Staged {
            generated,
            prebuilt,
            sdk_opts,
            scene_opts,
            loader,
        } = staged;
        let mut session = Self {
            project,
            es_opts: scene_opts,
            ignore_composite: opts.ignore_composite,
            custom_entry_point: opts.custom_entry_point,
            generated: Some(generated_cache),
            split: SplitState {
                outfile_hash,
                sdk_opts,
                registry,
                script_utils,
                generated_dir: generated.dir,
            },
            prebuilt,
            prebuilt_cache,
            loader,
            typecheck: build::BackgroundCheck::default(),
            type_checking: !opts.skip_type_check,
            built_in: opts.built_in,
        };
        if session.type_checking && initial_build {
            session.typecheck.restart(session.project.clone());
        }
        Ok(session)
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    /// The loader stub carries scene.json's `authoritativeMultiplayer`, and
    /// the flag can flip under a running preview (the /scene page's switch, a
    /// hand edit). A scene.json mid-edit keeps the flag it had.
    fn follow_mp_flag(&mut self, changed: &[PathBuf]) {
        let is_scene_json = |p: &PathBuf| {
            p.strip_prefix(&self.project.root)
                .is_ok_and(|rel| rel == Path::new("scene.json"))
        };
        if !changed.iter().any(is_scene_json) {
            return;
        }
        let Ok(fresh) = Project::load(&self.project.root) else {
            return;
        };
        let mp = crate::entrypoint::authoritative_multiplayer(&fresh);
        if mp != self.loader.mp {
            let prev = self.loader.mp;
            self.loader.mp = mp;
            if let Err(e) = self.loader.write() {
                self.loader.mp = prev;
                ux::report_build(&e);
            }
        }
    }

    /// Re-locates prebuilt chunks and updates `es_opts.externals` so an
    /// out-of-band `init --node-modules-only` or `npm install` takes effect on
    /// the next rebuild without restarting `start` / `build --watch`.
    fn refresh_prebuilt_and_externals(&mut self) -> bool {
        let was_prebuilt = self.prebuilt.is_some();
        self.prebuilt = crate::prebuilt::locate(&self.project);
        self.es_opts.externals = split::scene_externals(&self.project);
        if self.prebuilt.is_none() {
            self.prebuilt_cache = PrebuiltCache::default();
            if was_prebuilt {
                self.split.outfile_hash = None;
            }
        }
        was_prebuilt
    }

    pub async fn run(mut self, mut fs: FsWatcher, notify: impl Fn(ReloadEvent)) -> Result<()> {
        while let Some(batch) = fs.next_batch().await {
            // A project may opt into a custom script while preview is running.
            // Check before touching generated files, including on a model save.
            let custom = if self.built_in {
                false
            } else {
                match crate::build_script::command(&self.project.root) {
                    Ok(script) => script.is_some(),
                    Err(e) => {
                        ux::report_build(&e);
                        continue;
                    }
                }
            };
            if custom {
                let opts = BuildOptions {
                    dir: self.project.root.clone(),
                    built_in: false,
                    production: self.es_opts.production,
                    ignore_composite: self.ignore_composite,
                    custom_entry_point: self.custom_entry_point,
                    skip_type_check: !self.type_checking,
                    out_root: None,
                    quiet: false,
                };
                let mut steps = ux::Steps::silent();
                let started = Instant::now();
                // Keep this session on failure so the next edit can retry.
                match WatchSession::create(self.project.clone(), &opts, true, &mut steps).await {
                    Ok(session) => {
                        rebuild_event(session.project(), &batch, started.elapsed());
                        notify(ReloadEvent::Scene);
                        return Box::pin(session.run(fs, notify)).await;
                    }
                    Err(e) => {
                        ux::report_build(&e);
                        continue;
                    }
                }
            }
            let (models, paths) = partition_batch(batch);
            for (model, removed) in &models {
                let verb = if *removed { "removed" } else { "update" };
                ux::note_clocked(format!(
                    "\u{21bb} model {verb} {}",
                    ux::rel_to(&self.project.root, model)
                ));
            }
            for (path, removed) in models {
                notify(ReloadEvent::Model { path, removed });
            }
            if paths.is_empty() {
                continue;
            }
            let _attempt = ux::build_attempt();
            let started = Instant::now();
            {
                let _lock = match build::acquire_build_lock(&self.project.root).await {
                    Ok(lock) => lock,
                    Err(e) => {
                        ux::report_build(&e);
                        continue;
                    }
                };
                self.follow_mp_flag(&paths);
                let regen = match regenerate_composites(
                    &self.project,
                    self.ignore_composite,
                    self.custom_entry_point,
                    &paths,
                    &mut self.generated,
                )
                .await
                {
                    Err(e) => {
                        ux::report_build(&watch_regen_error(
                            e,
                            "composite rebuild failed \u{2014} watching continues",
                        ));
                        continue;
                    }
                    Ok(regen) => regen,
                };
                let was_prebuilt = self.refresh_prebuilt_and_externals();
                let verified = if let Some(chunks) = &self.prebuilt {
                    let needs_smart_known = regen.editor_scene || regen.has_scripts;
                    match sync_prebuilt_core_chunk(
                        &self.project,
                        chunks,
                        &self.split.sdk_opts.outfile,
                        needs_smart_known,
                        regen.has_scripts,
                        &mut self.prebuilt_cache,
                    ) {
                        Ok(verified) => verified,
                        Err(e) => {
                            ux::report_build(&e);
                            continue;
                        }
                    }
                } else {
                    if !refresh_sdk_chunk_cli(&self.project, &mut self.split, regen.has_scripts)
                        .await
                    {
                        continue;
                    }
                    build::PrebuiltVerify::default()
                };
                let staging = match dcl_scene_authoring::StagedScene::new(&self.es_opts.outfile) {
                    Ok(s) => s,
                    Err(e) => {
                        ux::report_build(&e);
                        continue;
                    }
                };
                let mut staged_opts = self.es_opts.clone();
                staged_opts.outfile = staging.path().to_path_buf();
                if let Err(e) = esbuild::bundle(&self.project, &staged_opts).await {
                    ux::report_build(&e);
                    continue;
                }
                let smart_dst_stamp = &mut self.prebuilt_cache.smart_dst_stamp;
                let (now, verified) = match build::prepare_smart_chunk_with(
                    &self.project,
                    self.prebuilt.as_ref(),
                    &self.project.root,
                    staging.path(),
                    &self.loader.paths.smart,
                    crate::prebuilt::SmartCheck {
                        editor_scene: regen.editor_scene,
                        has_scripts: regen.has_scripts,
                        custom_entry: self.custom_entry_point,
                    },
                    verified,
                    |src, dst| {
                        let cur = FileStamp::of_regular(dst);
                        if cur.is_some() && cur == *smart_dst_stamp {
                            return Ok(false);
                        }
                        let changed = crate::prebuilt::install_if_changed(src, dst)?;
                        *smart_dst_stamp = FileStamp::of_regular(dst);
                        Ok(changed)
                    },
                ) {
                    Ok(result) => result,
                    Err(e) => {
                        ux::report_build(&e);
                        continue;
                    }
                };
                if self.prebuilt.is_some() {
                    self.prebuilt_cache.verified = verified;
                    if !now {
                        self.prebuilt_cache.smart_dst_stamp = None;
                    }
                }
                if let Err(e) =
                    staging.commit_with_sourcemap(&self.es_opts.outfile, !self.es_opts.production)
                {
                    ux::report_build(&e);
                    continue;
                }
                let cleanup_stale_smart =
                    self.prebuilt.is_some() || was_prebuilt || self.loader.smart_installed;
                if let Err(e) = update_loader_and_cleanup(
                    &self.project.root,
                    &mut self.loader,
                    now,
                    regen.max_composite_entity,
                    cleanup_stale_smart,
                ) {
                    ux::report_build(&e);
                    continue;
                }
            }
            tracing::info!(
                "rebuilt {} in {}",
                self.es_opts.outfile.display(),
                ux::fmt_elapsed(started.elapsed())
            );
            ux::note_clocked(format!(
                "\u{21bb} rebuilt {} ({})",
                ux::rel_to(&self.project.root, &self.es_opts.outfile),
                ux::fmt_elapsed_tinted(started.elapsed(), ux::RESTORE_DIM)
            ));
            rebuild_event(&self.project, &paths, started.elapsed());
            notify(ReloadEvent::Scene);
            if self.type_checking {
                self.typecheck.restart(self.project.clone());
            }
        }
        Ok(())
    }
}

fn existing_smart_installed(project: &Project, staged: &build::Staged) -> bool {
    if !project.root.join(&staged.loader.paths.smart).is_file() {
        return false;
    }
    if staged.prebuilt.is_some()
        && crate::prebuilt::scene_needs_smart_chunk(
            &project.root.join(&staged.loader.paths.scene),
            crate::prebuilt::SmartCheck {
                editor_scene: staged.generated.editor_scene,
                has_scripts: staged.generated.has_scripts,
                custom_entry: staged.generated.custom_entry,
            },
        )
    {
        return true;
    }
    std::fs::read_to_string(&staged.loader.outfile).is_ok_and(|stub| {
        stub.contains(&format!(
            "__dclOneSmartChunkPath = '{}'",
            staged.loader.paths.smart
        ))
    })
}

fn sync_prebuilt_core_chunk(
    project: &Project,
    chunks: &crate::prebuilt::Prebuilt,
    sdk_outfile: &Path,
    needs_smart_known: bool,
    has_scripts: bool,
    cache: &mut PrebuiltCache,
) -> Result<build::PrebuiltVerify> {
    cache.refresh_sources(project, chunks);
    let need = build::PrebuiltVerify {
        core: true,
        smart: needs_smart_known,
        archive: has_scripts,
    };
    cache.verified = crate::prebuilt::verify_prebuilt_delta(project, chunks, cache.verified, need)?;
    let current_dst = FileStamp::of_regular(sdk_outfile);
    if current_dst.is_none() || current_dst != cache.core_dst_stamp {
        if crate::prebuilt::install_if_changed(&chunks.core, sdk_outfile)? {
            tracing::info!("prebuilt sdk chunk refreshed {}", sdk_outfile.display());
        }
        cache.core_dst_stamp = FileStamp::of_regular(sdk_outfile);
    }
    Ok(cache.verified)
}

/// Writes the updated loader stub BEFORE removing any stale smart chunk so no
/// reader ever fetches a loader pointing at a deleted `sdk-smart-items.js`.
/// On write failure, restores `loader`'s previous fields and leaves the stale
/// chunk intact.
fn update_loader_and_cleanup(
    root: &Path,
    loader: &mut split::Loader,
    smart_installed: bool,
    max_composite_entity: u32,
    cleanup_stale_smart: bool,
) -> Result<()> {
    let prev_smart = loader.smart_installed;
    let prev_max_entity = loader.max_composite_entity;
    loader.smart_installed = smart_installed;
    loader.max_composite_entity = max_composite_entity;
    let stale_smart =
        (cleanup_stale_smart && !smart_installed).then(|| root.join(&loader.paths.smart));
    if let Err(e) =
        dcl_scene_authoring::write_loader_then_cleanup(|| loader.write(), stale_smart.as_deref())
    {
        loader.smart_installed = prev_smart;
        loader.max_composite_entity = prev_max_entity;
        return Err(e);
    }
    Ok(())
}

fn read_script_utils(generated_dir: &Path) -> String {
    std::fs::read_to_string(generated_dir.join("script-utils.js")).unwrap_or_default()
}

fn file_fnv1a(path: &Path) -> Option<u64> {
    let bytes = std::fs::read(path).ok()?;
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(hash)
}

fn watch_regen_error(e: anyhow::Error, what: &str) -> anyhow::Error {
    UserError::new(
        what.to_string(),
        TrySteps::one("fix the file named below, then save any file to retry"),
    )
    .why(format!("{e:#}"))
    .into()
}

async fn regenerate_composites(
    project: &Project,
    ignore_composite: bool,
    custom_entry_point: bool,
    paths: &[PathBuf],
    cache: &mut Option<GeneratedCache>,
) -> Result<GeneratedSummary> {
    if let Some(cached) = cache.as_ref()
        && !cached.needs_regenerate(&project.root, paths)
    {
        return Ok(cached.summary.clone());
    }
    let generated = entrypoint::generate(project, ignore_composite, custom_entry_point)?;
    let next_cache = GeneratedCache::from_generated(&generated, custom_entry_point);
    let summary = next_cache.summary.clone();
    *cache = Some(next_cache);
    let touched = paths
        .iter()
        .any(|p| p.extension().and_then(|e| e.to_str()) == Some("composite"));
    if touched {
        tracing::info!("composites changed, regenerated all-composites.js");
        if !ignore_composite {
            match crate::entity_names::write_if_changed(&project.root) {
                Ok(Some(n)) => tracing::info!(
                    "composites changed, regenerated {} ({n} name(s))",
                    dcl_scene_authoring::entity_names::OUTPUT_PATH
                ),
                Ok(None) => {}
                Err(e) => tracing::warn!(
                    "could not write {}: {e}",
                    dcl_scene_authoring::entity_names::OUTPUT_PATH
                ),
            }
        }
        if let Err(e) =
            crate::data_layer::regenerate_main_crdt(&project.root, ignore_composite).await
        {
            ux::report_build(&e);
        }
    }
    Ok(summary)
}

fn sdk_chunk_is_fresh(keys: &[&'static str], script_utils: &str, sp: &SplitState) -> bool {
    let on_disk = file_fnv1a(&sp.sdk_opts.outfile);
    keys == sp.registry
        && script_utils == sp.script_utils
        && on_disk.is_some()
        && on_disk == sp.outfile_hash
}

async fn refresh_sdk_chunk_cli(project: &Project, sp: &mut SplitState, has_scripts: bool) -> bool {
    let keys = split::registry_keys(project, has_scripts);
    let script_utils = read_script_utils(&sp.generated_dir);
    if sdk_chunk_is_fresh(&keys, &script_utils, sp) {
        return true;
    }
    if let Err(e) = split::write_generated(project, &sp.generated_dir, has_scripts) {
        ux::report_build(&watch_regen_error(
            e,
            "sdk runtime entry rebuild failed \u{2014} watching continues",
        ));
        return false;
    }
    let sdk_opts = match build::sdk_chunk_options(
        project,
        &sp.generated_dir,
        sp.sdk_opts.outfile.clone(),
        &sp.sdk_opts.tsconfig,
        sp.sdk_opts.production,
    ) {
        Ok(opts) => opts,
        Err(e) => {
            ux::report_build(&e);
            return false;
        }
    };
    sp.sdk_opts = sdk_opts;
    match crate::sdk_cache::bundle(project, &sp.sdk_opts).await {
        Ok(_) => {
            sp.registry = keys;
            sp.script_utils = script_utils;
            sp.outfile_hash = file_fnv1a(&sp.sdk_opts.outfile);
            tracing::info!("rebuilt SDK chunk {}", sp.sdk_opts.outfile.display());
            ux::note_clocked(format!(
                "\u{21bb} rebuilt {} (sdk chunk refreshed)",
                ux::rel_to(&project.root, &sp.sdk_opts.outfile)
            ));
            true
        }
        Err(e) => {
            ux::report_build(&e);
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEBOUNCE, FsWatcher, QUIET, SETTLE, Seen, is_relevant, next_batch_from, partition_batch,
        seen,
    };
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tokio::sync::mpsc;
    use tokio::time::Instant;

    const ROOT: &str = "/proj";

    fn at(rel: &str) -> PathBuf {
        Path::new(ROOT).join(rel)
    }

    fn changed(rel: &str) -> Seen {
        Seen::Changed(at(rel))
    }

    fn settled(rel: &str) -> Seen {
        Seen::Settled(at(rel))
    }

    /// Feeds `script` (a pause, then what the watcher saw) on the paused
    /// clock and returns every batch with the time it closed at.
    async fn batches(script: Vec<(u64, Seen)>) -> Vec<(Duration, Vec<PathBuf>)> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let started = Instant::now();
        tokio::spawn(async move {
            for (pause, seen) in script {
                tokio::time::sleep(Duration::from_millis(pause)).await;
                tx.send(seen).unwrap();
            }
            // The watcher outlives the save: a closed channel would end the
            // batch at once and hide the window under test.
            tokio::time::sleep(Duration::from_secs(10)).await;
        });
        let mut out = Vec::new();
        while let Some(batch) = next_batch_from(&mut rx, Path::new(ROOT)).await {
            out.push((started.elapsed(), batch));
        }
        out
    }

    #[tokio::test(start_paused = true)]
    async fn a_closed_file_builds_after_the_settle_window() {
        let got = batches(vec![
            (0, changed("src/index.ts")),
            (0, changed("src/index.ts")),
            (0, settled("src/index.ts")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, SETTLE);
    }

    /// An editor that moves the old file aside, writes the new one and drops
    /// the backup: one save, one rebuild, although the file is briefly gone.
    #[tokio::test(start_paused = true)]
    async fn a_save_in_several_steps_is_one_batch() {
        let got = batches(vec![
            (0, changed("src/index.ts")),
            (0, changed("src/index.ts~")),
            (0, settled("src/index.ts~")),
            (15, changed("src/index.ts")),
            (2, changed("src/index.ts")),
            (1, settled("src/index.ts")),
            (1, changed("src/index.ts~")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(19) + SETTLE);
    }

    /// Write to a temporary name, rename over the source.
    #[tokio::test(start_paused = true)]
    async fn an_atomic_save_is_one_batch() {
        let renamed = notify::Event::new(notify::EventKind::Modify(
            notify::event::ModifyKind::Name(notify::event::RenameMode::Both),
        ))
        .add_path(at("src/.index.ts.swp"))
        .add_path(at("src/index.ts"));
        let mut script = vec![
            (0, changed("src/.index.ts.swp")),
            (0, settled("src/.index.ts.swp")),
            (3, changed("src/.index.ts.swp")),
            (0, changed("src/index.ts")),
            (0, settled("src/index.ts")),
        ];
        script.extend(seen(renamed).into_iter().map(|s| (0, s)));
        let got = batches(script).await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(3) + SETTLE);
    }

    #[tokio::test(start_paused = true)]
    async fn files_saved_together_are_one_batch() {
        let got = batches(vec![
            (0, changed("src/a.ts")),
            (0, settled("src/a.ts")),
            (3, changed("src/b.ts")),
            (10, changed("src/b.ts")),
            (0, settled("src/b.ts")),
            (2, changed("scene.json")),
            (0, settled("scene.json")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].1.len(), 4);
    }

    /// Without a close or rename to go by (macOS, Windows, a file still being
    /// written) the quiet window alone closes the batch, as it always did.
    #[tokio::test(start_paused = true)]
    async fn an_open_file_waits_out_the_quiet_window() {
        let got = batches(vec![
            (0, changed("src/a.ts")),
            (15, changed("src/a.ts")),
            (15, changed("src/a.ts")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(30) + QUIET);

        let got = batches(vec![
            (0, changed("src/a.ts")),
            (0, settled("src/a.ts")),
            (2, changed("src/b.ts")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(2) + QUIET);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_of_events_still_closes_at_the_debounce() {
        let got = batches((0..40).map(|_| (10, changed("assets/big.glb"))).collect()).await;
        assert!(got.len() > 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(10) + DEBOUNCE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_close_alone_starts_nothing() {
        let got = batches(vec![
            (0, settled("src/a.ts")),
            (0, changed("README.md")),
            (0, settled("README.md")),
            (50, changed("src/a.ts")),
            (0, settled("src/a.ts")),
        ])
        .await;
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].0, Duration::from_millis(50) + SETTLE);
        assert_eq!(got[0].1, vec![at("src/a.ts")]);
    }

    #[test]
    fn reads_are_not_changes_and_a_close_after_write_settles() {
        use notify::event::{AccessKind, AccessMode};
        let on = |kind| seen(notify::Event::new(kind).add_path(at("src/a.ts")));
        assert!(on(notify::EventKind::Access(AccessKind::Open(AccessMode::Any))).is_empty());
        assert!(
            on(notify::EventKind::Access(AccessKind::Close(
                AccessMode::Read
            )))
            .is_empty()
        );
        assert!(matches!(
            on(notify::EventKind::Access(AccessKind::Close(
                AccessMode::Write
            )))[..],
            [Seen::Settled(_)]
        ));
        assert!(matches!(
            on(notify::EventKind::Remove(notify::event::RemoveKind::File))[..],
            [Seen::Changed(_)]
        ));
    }

    async fn next(fs: &mut FsWatcher) -> Option<Vec<PathBuf>> {
        tokio::time::timeout(Duration::from_secs(5), fs.next_batch())
            .await
            .ok()
            .flatten()
    }

    /// The real watcher: one write is one batch, and what lands in the
    /// directories that are not watched starts none.
    #[tokio::test]
    async fn one_write_to_a_source_is_one_batch() {
        let dir = crate::scene::Tmp::new("watch-one-write");
        dir.write("src/index.ts", "export {}");
        dir.write("node_modules/pkg/index.js", "");
        dir.write(".dcl-one/entrypoint.ts", "");
        let root = dir.0.canonicalize().unwrap();
        let mut fs = FsWatcher::new(&root).unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), "1").unwrap();
        std::fs::write(root.join(".dcl-one/entrypoint.ts"), "1").unwrap();
        std::fs::write(root.join("src/index.ts"), "export const a = 1").unwrap();
        let mut batch = next(&mut fs).await.expect("the write");
        batch.dedup();
        assert_eq!(batch, vec![root.join("src/index.ts")]);
        let more = tokio::time::timeout(Duration::from_millis(300), fs.next_batch()).await;
        assert!(more.is_err(), "a second batch for one write: {more:?}");
    }

    /// A directory made at the root after the start is watched like the ones
    /// found there, including the files it arrived with.
    #[tokio::test]
    async fn a_directory_added_at_the_root_is_watched() {
        let dir = crate::scene::Tmp::new("watch-new-dir");
        dir.write("scene.json", "{}");
        let root = dir.0.canonicalize().unwrap();
        let mut fs = FsWatcher::new(&root).unwrap();
        std::fs::create_dir_all(root.join("assets/models")).unwrap();
        std::fs::write(root.join("assets/models/tree.glb"), "glb").unwrap();
        let first = next(&mut fs).await.expect("the new directory's file");
        assert!(
            first.contains(&root.join("assets/models/tree.glb")),
            "{first:?}"
        );
        while tokio::time::timeout(Duration::from_millis(300), fs.next_batch())
            .await
            .is_ok()
        {}
        std::fs::write(root.join("assets/models/rock.glb"), "glb").unwrap();
        let later = next(&mut fs).await.expect("a later write in it");
        assert!(
            later.contains(&root.join("assets/models/rock.glb")),
            "{later:?}"
        );
    }

    #[test]
    fn partition_batch_flags_missing_models_as_removed() {
        let dir = crate::scene::Tmp::new("partition");
        let present = dir.0.join("tree.glb");
        std::fs::write(&present, b"glb").unwrap();
        let gone = dir.0.join("old.gltf");
        let (models, code) = partition_batch(vec![
            present.clone(),
            gone.clone(),
            present.clone(),
            dir.0.join("src/game.ts"),
        ]);
        assert_eq!(code, vec![dir.0.join("src/game.ts")]);
        assert_eq!(models, vec![(gone, true), (present, false)]);
    }

    fn under_root(rel: &str) -> bool {
        let root = Path::new("/proj");
        is_relevant(root, &root.join(rel))
    }

    #[test]
    fn build_output_and_tool_dirs_are_ignored_by_component() {
        assert!(!under_root("bin/index.js"));
        assert!(!under_root("bin/scene.js"));
        assert!(!under_root("node_modules/foo/bar.js"));
        assert!(!under_root(".dcl-one/all-composites.js"));
        assert!(!under_root(".git/hooks/pre-commit.ts"));
        assert!(!under_root(".cursor/mcp.json"));
        assert!(!under_root(".dcl-optimized-assets/out/b64-x/mac/model.glb"));
        assert!(!under_root(
            ".dcl-optimized-assets/cache/content/deadbeef.gltf"
        ));
    }

    #[test]
    fn sources_that_share_a_prefix_are_still_watched() {
        assert!(under_root("bindings.ts"));
        assert!(under_root("binary/loader.ts"));
        assert!(under_root("node_modules_helper/x.ts"));
        assert!(under_root("src/game.ts"));
    }

    #[test]
    fn only_code_and_models_are_relevant() {
        assert!(under_root("scene.composite"));
        assert!(under_root("src/config.json"));
        assert!(under_root("assets/tree.glb"));
        assert!(under_root("assets/tree.GLTF"));
        assert!(under_root("src/tex.png"));
        assert!(under_root("assets/sky.PNG"));
        assert!(under_root("assets/music.ogg"));
        assert!(!under_root("README.md"));
    }

    #[tokio::test]
    async fn regenerate_composites_restores_scripts_after_concurrent_ignore_composite_build() {
        let dir = std::env::temp_dir().join(format!(
            "dcl-watch-restore-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("assets/scene/Scripts")).unwrap();
        std::fs::write(
            dir.join("scene.json"),
            r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","scene":{"parcels":["0,0"],"base":"0,0"}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"name":"watch-restore","version":"1.0.0"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("src/index.ts"),
            "export function main() {}
",
        )
        .unwrap();
        std::fs::write(
            dir.join("assets/scene/Scripts/Counter.ts"),
            "export class Counter { start() {} }
",
        )
        .unwrap();
        std::fs::write(
            dir.join("assets/scene/main.composite"),
            r#"{
              "version": 1,
              "components": [
                {"name": "core::Transform", "data": {}},
                {
                  "name": "asset-packs::Script",
                  "jsonSchema": {"type": "object"},
                  "data": {
                    "512": {"json": {"value": [{"path": "assets/scene/Scripts/Counter.ts", "priority": 0}]}}
                  }
                }
              ]
            }"#,
        )
        .unwrap();

        let project = super::Project::load(&dir).unwrap();
        // Initial watch setup includes composite scripts.
        let initial = crate::entrypoint::generate(&project, false, false).unwrap();
        assert!(initial.has_scripts);
        let mut cache = Some(super::GeneratedCache::from_generated(&initial, false));
        let ep_path = dir.join(".dcl-one/entrypoint.ts");
        assert!(
            std::fs::read_to_string(&ep_path)
                .unwrap()
                .contains("Counter.ts")
        );

        // Plain `src/index.ts` edit with intact `.dcl-one/*` reuses cached generation
        // without re-parsing composites (even if a broken root composite is placed on disk).
        std::fs::write(dir.join("main.composite"), "{ broken json").unwrap();
        let reused = super::regenerate_composites(
            &project,
            false,
            false,
            &[dir.join("src/index.ts")],
            &mut cache,
        )
        .await
        .unwrap();
        assert!(reused.has_scripts);
        std::fs::remove_file(dir.join("main.composite")).unwrap();

        // Concurrent one-shot `build --ignoreComposite` overwrites `.dcl-one/entrypoint.ts`.
        let ignored = crate::entrypoint::generate(&project, true, false).unwrap();
        assert!(!ignored.has_scripts);
        assert!(
            !std::fs::read_to_string(&ep_path)
                .unwrap()
                .contains("Counter.ts")
        );

        // Source-only edit in `watch` (no `.composite` in changed paths) detects the
        // clobbered `.dcl-one/entrypoint.ts` and restores scripts.
        let restored = super::regenerate_composites(
            &project,
            false,
            false,
            &[dir.join("src/index.ts")],
            &mut cache,
        )
        .await
        .unwrap();
        assert!(restored.has_scripts);
        assert!(
            std::fs::read_to_string(&ep_path)
                .unwrap()
                .contains("Counter.ts")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sdk_chunk_is_fresh_detects_concurrent_overwrite_on_disk() {
        let dir = std::env::temp_dir().join(format!(
            "dcl-watch-sdk-fresh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sdk_out = dir.join("sdk-runtime.js");
        std::fs::write(&sdk_out, b"// real script runtime").unwrap();
        let mut sp = super::SplitState {
            outfile_hash: super::file_fnv1a(&sdk_out),
            sdk_opts: crate::esbuild::EsbuildOptions {
                production: false,
                entrypoint: dir.join("sdk-entry.ts"),
                outfile: sdk_out.clone(),
                tsconfig: dir.join("tsconfig.json"),
                externals: vec![],
                aliases: vec![],
            },
            registry: vec!["@dcl/sdk/ecs"],
            script_utils: "export function _initializeScripts() { return runScripts(); }".into(),
            generated_dir: dir.clone(),
        };
        assert!(super::sdk_chunk_is_fresh(
            &sp.registry,
            &sp.script_utils,
            &sp
        ));

        std::fs::write(&sdk_out, b"// stub script runtime").unwrap();
        assert!(
            !super::sdk_chunk_is_fresh(&sp.registry, &sp.script_utils, &sp),
            "on-disk overwrite must invalidate the cached SDK chunk state"
        );

        std::fs::remove_file(&sdk_out).unwrap();
        assert!(!super::sdk_chunk_is_fresh(
            &sp.registry,
            &sp.script_utils,
            &sp
        ));

        std::fs::write(&sdk_out, b"// real script runtime").unwrap();
        sp.outfile_hash = super::file_fnv1a(&sdk_out);
        assert!(super::sdk_chunk_is_fresh(
            &sp.registry,
            &sp.script_utils,
            &sp
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_minimal_prebuilt(t: &crate::scene::Tmp, project: &super::Project) -> String {
        let core_keys = super::split::core_registry_keys(project);
        let core_entries: String = core_keys
            .iter()
            .map(|k| format!("\"{k}\":function(){{}}"))
            .collect::<Vec<_>>()
            .join(",");
        let core_body = format!("var c={{{core_entries}}};module.exports=c;");
        t.write("node_modules/@dcl/sdk/prebuilt/core.js", &core_body);
        t.write(
            "node_modules/@dcl/sdk/prebuilt/registry.json",
            serde_json::to_string(&serde_json::json!({
                "core": core_keys,
                "smart": super::split::smart_registry_keys(),
            }))
            .unwrap(),
        );
        core_body
    }

    #[tokio::test]
    async fn skip_build_preserves_smart_installed_loader_stub() {
        let t = crate::scene::Tmp::new("watch-skip-build-smart");
        t.write(
            "scene.json",
            r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","scene":{"base":"0,0","parcels":["0,0"]}}"#,
        );
        t.write("package.json", r#"{"name":"skip-build-smart"}"#);
        t.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"target":"ES2020"}}"#,
        );
        t.write("src/index.ts", "export function main() {}\n");
        t.write("src/counter.ts", "export class Counter {}\n");
        t.write(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[{"name":"asset-packs::Script","jsonSchema":{"type":"object"},"data":{"512":{"json":{"value":[{"path":"src/counter.ts","priority":0}]}}}}]}"#,
        );
        t.write(
            "node_modules/@dcl/sdk/package.json",
            r#"{"name":"@dcl/sdk","version":"7.29.1"}"#,
        );
        let project = super::Project::load(&t.0).unwrap();
        write_minimal_prebuilt(&t, &project);
        t.write("bin/sdk-runtime.js", "// core");
        t.write("bin/scene.js", "// scene");
        t.write("bin/sdk-smart-items.js", "// smart");
        t.write(
            "bin/index.js",
            super::split::loader_stub(
                "bin/sdk-runtime.js",
                Some("bin/sdk-smart-items.js"),
                "bin/scene.js",
                512,
                false,
            ),
        );

        let opts = super::BuildOptions {
            built_in: true,
            dir: t.0.clone(),
            production: false,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        };
        let mut steps = super::ux::Steps::silent();
        let session = super::BuiltinWatchSession::create(project.clone(), &opts, false, &mut steps)
            .await
            .unwrap();
        assert!(session.loader.smart_installed);
        let stub = std::fs::read_to_string(t.0.join("bin/index.js")).unwrap();
        assert!(
            stub.contains("__dclOneSmartChunkPath = 'bin/sdk-smart-items.js'"),
            "skip-build must preserve smart chunk path: {stub}"
        );

        // Even with --ignoreComposite, an existing smart loader + smart chunk on disk is preserved.
        let ignored_opts = super::BuildOptions {
            ignore_composite: true,
            ..opts.clone()
        };
        let ignored_session =
            super::BuiltinWatchSession::create(project.clone(), &ignored_opts, false, &mut steps)
                .await
                .unwrap();
        assert!(ignored_session.loader.smart_installed);
        let stub_after_ignored = std::fs::read_to_string(t.0.join("bin/index.js")).unwrap();
        assert!(stub_after_ignored.contains("__dclOneSmartChunkPath = 'bin/sdk-smart-items.js'"));

        // If bin/sdk-smart-items.js is missing, skip-build must not point the loader at it.
        std::fs::remove_file(t.0.join("bin/sdk-smart-items.js")).unwrap();
        let no_smart = super::BuiltinWatchSession::create(project, &opts, false, &mut steps)
            .await
            .unwrap();
        assert!(!no_smart.loader.smart_installed);
        let stub_no_smart = std::fs::read_to_string(t.0.join("bin/index.js")).unwrap();
        assert!(stub_no_smart.contains("__dclOneSmartChunkPath = ''"));
    }

    #[tokio::test]
    async fn watch_refreshes_prebuilt_externals_and_reinstalls_sdk_runtime() {
        let t = crate::scene::Tmp::new("watch-refresh-prebuilt");
        t.write(
            "scene.json",
            r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","scene":{"base":"0,0","parcels":["0,0"]}}"#,
        );
        t.write("package.json", r#"{"name":"refresh-prebuilt"}"#);
        t.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"target":"ES2020"}}"#,
        );
        t.write("src/index.ts", "export function main() {}\n");
        t.write(
            "node_modules/@dcl/sdk/package.json",
            r#"{"name":"@dcl/sdk","version":"7.29.1"}"#,
        );
        let project = super::Project::load(&t.0).unwrap();
        let opts = super::BuildOptions {
            built_in: true,
            dir: t.0.clone(),
            production: false,
            ignore_composite: false,
            custom_entry_point: false,
            skip_type_check: true,
            out_root: None,
            quiet: true,
        };
        let mut steps = super::ux::Steps::silent();
        let mut session =
            super::BuiltinWatchSession::create(project.clone(), &opts, false, &mut steps)
                .await
                .unwrap();
        assert!(session.prebuilt.is_none());
        assert!(
            !session
                .es_opts
                .externals
                .iter()
                .any(|e| e == "@dcl/asset-packs")
        );

        // Out-of-band `init --node-modules-only` installs prebuilt chunks.
        let core_body = write_minimal_prebuilt(&t, &project);
        let was_prebuilt = session.refresh_prebuilt_and_externals();
        assert!(!was_prebuilt);
        assert!(session.prebuilt.is_some());
        assert!(
            session
                .es_opts
                .externals
                .iter()
                .any(|e| e == "@dcl/asset-packs")
        );

        // Missing `bin/sdk-runtime.js` is installed from `chunks.core`.
        let chunks = session.prebuilt.as_ref().unwrap();
        let verified = super::sync_prebuilt_core_chunk(
            &session.project,
            chunks,
            &session.split.sdk_opts.outfile,
            false,
            false,
            &mut session.prebuilt_cache,
        )
        .unwrap();
        assert_eq!(
            verified,
            crate::build::PrebuiltVerify {
                core: true,
                smart: false,
                archive: false,
            }
        );
        assert_eq!(
            std::fs::read_to_string(t.0.join("bin/sdk-runtime.js")).unwrap(),
            core_body
        );
        assert!(session.prebuilt_cache.core_dst_stamp.is_some());

        // Second sync with unchanged stamps reuses the cached verification & copy state.
        let verified_again = super::sync_prebuilt_core_chunk(
            &session.project,
            session.prebuilt.as_ref().unwrap(),
            &session.split.sdk_opts.outfile,
            false,
            false,
            &mut session.prebuilt_cache,
        )
        .unwrap();
        assert_eq!(verified_again, verified);

        // Corrupting `bin/sdk-runtime.js` on disk moves its stamp and triggers reinstall.
        t.write("bin/sdk-runtime.js", "// stale or corrupted");
        super::sync_prebuilt_core_chunk(
            &session.project,
            session.prebuilt.as_ref().unwrap(),
            &session.split.sdk_opts.outfile,
            false,
            false,
            &mut session.prebuilt_cache,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(t.0.join("bin/sdk-runtime.js")).unwrap(),
            core_body
        );

        // Out-of-band `npm install` removes `prebuilt/`: cache + externals + hash flip back.
        session.split.outfile_hash = super::file_fnv1a(&session.split.sdk_opts.outfile);
        std::fs::remove_dir_all(t.0.join("node_modules/@dcl/sdk/prebuilt")).unwrap();
        let was_prebuilt = session.refresh_prebuilt_and_externals();
        assert!(was_prebuilt);
        assert!(session.prebuilt.is_none());
        assert!(session.split.outfile_hash.is_none());
        assert!(!session.prebuilt_cache.verified.core);
        assert!(
            !session
                .es_opts
                .externals
                .iter()
                .any(|e| e == "@dcl/asset-packs")
        );
    }

    #[test]
    fn update_loader_writes_stub_before_removing_stale_smart_chunk() {
        let t = crate::scene::Tmp::new("watch-loader-order");
        let smart_path = t.0.join("bin/sdk-smart-items.js");
        t.write("bin/sdk-smart-items.js", "// smart chunk");
        // Block `bin/index.js` with a directory so `loader.write()` fails.
        std::fs::create_dir_all(t.0.join("bin/index.js")).unwrap();

        let mut loader = super::split::Loader {
            outfile: t.0.join("bin/index.js"),
            paths: super::split::ChunkPaths::of("bin/index.js"),
            smart_installed: true,
            max_composite_entity: 512,
            mp: false,
            compact: false,
        };
        let err = super::update_loader_and_cleanup(&t.0, &mut loader, false, 0, true);
        assert!(err.is_err(), "unwritable loader path must return an error");
        assert!(
            loader.smart_installed,
            "failed loader write must not mutate smart_installed"
        );
        assert_eq!(loader.max_composite_entity, 512);
        assert!(
            smart_path.exists(),
            "stale smart chunk must NOT be deleted when loader write fails"
        );

        // Once writable, loader is written with empty smart path and stale chunk is removed.
        std::fs::remove_dir_all(t.0.join("bin/index.js")).unwrap();
        super::update_loader_and_cleanup(&t.0, &mut loader, false, 0, true).unwrap();
        assert!(!loader.smart_installed);
        assert_eq!(loader.max_composite_entity, 0);
        let stub = std::fs::read_to_string(t.0.join("bin/index.js")).unwrap();
        assert!(stub.contains("__dclOneSmartChunkPath = ''"));
        assert!(
            !smart_path.exists(),
            "stale smart chunk should be deleted after loader write succeeds"
        );
    }

    #[tokio::test]
    async fn regenerate_composites_warns_on_broken_non_root_and_fails_on_broken_root() {
        let t = crate::scene::Tmp::new("watch-broken-composite");
        t.write(
            "scene.json",
            r#"{"ecs7":true,"runtimeVersion":"7","main":"bin/index.js","scene":{"base":"0,0","parcels":["0,0"]}}"#,
        );
        t.write("package.json", r#"{"name":"broken-composite"}"#);
        t.write("src/index.ts", "export function main() {}\n");
        t.write(
            "assets/scene/Scripts/Counter.ts",
            "export class Counter {}\n",
        );
        t.write(
            "assets/scene/main.composite",
            r#"{"version":1,"components":[{"name":"asset-packs::Script","jsonSchema":{"type":"object"},"data":{"512":{"json":{"value":[{"path":"assets/scene/Scripts/Counter.ts","priority":0}]}}}}]}"#,
        );
        let project = super::Project::load(&t.0).unwrap();
        let mut cache = None;
        let ok = super::regenerate_composites(
            &project,
            false,
            false,
            &[t.0.join("src/index.ts")],
            &mut cache,
        )
        .await
        .unwrap();
        assert!(ok.has_scripts);
        let prev_entry = std::fs::read_to_string(t.0.join(".dcl-one/entrypoint.ts")).unwrap();
        assert!(prev_entry.contains("Counter.ts"));

        // Corrupt non-root `assets/scene/main.composite`: watch warns and keeps building.
        t.write("assets/scene/main.composite", "{ broken json");
        let non_root = super::regenerate_composites(
            &project,
            false,
            false,
            &[t.0.join("assets/scene/main.composite")],
            &mut cache,
        )
        .await
        .unwrap();
        assert!(!non_root.has_scripts);

        // Corrupt root `main.composite`: editing `main.composite` fails and preserves previous entrypoint.
        let before_root_err = std::fs::read_to_string(t.0.join(".dcl-one/entrypoint.ts")).unwrap();
        t.write("main.composite", "{ broken root json");
        let err = super::regenerate_composites(
            &project,
            false,
            false,
            &[t.0.join("main.composite")],
            &mut cache,
        )
        .await;
        assert!(err.is_err());
        assert_eq!(
            std::fs::read_to_string(t.0.join(".dcl-one/entrypoint.ts")).unwrap(),
            before_root_err
        );
    }
}
