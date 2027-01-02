//! Explicit, session-only native filesystem watching. No polling or service setup.
use crate::blob::{atomic_write, reject_link};
use crate::repo::{Loose, Repo, same_place};
use crate::store::{LoopStore, log_at, now};
use anyhow::{Context, Result, ensure};
use fs2::FileExt;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

#[derive(Clone, Serialize, Deserialize)]
pub struct Status {
    pub pid: u32,
    pub session: String,
    pub started_ms: i64,
    pub loops_created: u64,
    pub tracked_files: usize,
    pub idle_minutes: u64,
    /// The folder being watched; other worktrees share the same store.
    #[serde(default)]
    pub root: PathBuf,
    /// Folders the system refused to watch.
    #[serde(default)]
    pub uncovered: usize,
    /// Tracked files in folders like `build`, or that `.gitignore` names.
    #[serde(default)]
    pub skipped: usize,
}

impl Status {
    /// Whether this session really looks after the given folder.
    pub fn covers(&self, repo: &Repo) -> bool {
        self.root.as_os_str().is_empty() || normalized(&self.root) == normalized(&repo.root)
    }
}

enum Message {
    Event(notify::Result<Event>, Instant),
    Stop,
}

struct SessionFiles(Repo);
impl Drop for SessionFiles {
    fn drop(&mut self) {
        for path in [state_path(&self.0), stop_path(&self.0)] {
            if let Err(error) = fs::remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log_at(&self.0.store, &format!("watch cleanup: {error}"));
            }
        }
    }
}

fn lock_path(repo: &Repo) -> PathBuf {
    repo.store.join("watch.lock")
}
fn state_path(repo: &Repo) -> PathBuf {
    repo.store.join("watch.json")
}
fn stop_path(repo: &Repo) -> PathBuf {
    repo.store.join("watch.stop")
}

fn open_lock(repo: &Repo) -> Result<File> {
    let path = lock_path(repo);
    reject_link(&path)?;
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}

/// The project was renamed, moved or deleted: these paths now lead nowhere, or
/// to another store than the one this session has locked.
fn project_is_gone(repo: &Repo, lock: &File) -> bool {
    let Ok(there) = fs::metadata(lock_path(repo)) else {
        return true;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        lock.metadata()
            .is_ok_and(|ours| (ours.dev(), ours.ino()) != (there.dev(), there.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = (there, lock);
        false
    }
}

fn read_status(repo: &Repo) -> Result<Status> {
    let path = state_path(repo);
    reject_link(&path)?;
    let meta = fs::metadata(&path)?;
    ensure!(meta.len() <= 8192, "watch status exceeds its limit");
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// A held kernel lock establishes liveness; stale PID contents do not.
pub fn status(repo: &Repo) -> Result<Option<Status>> {
    if !lock_path(repo).exists() {
        return Ok(None);
    }
    let file = open_lock(repo)?;
    match file.try_lock_exclusive() {
        Ok(()) => {
            FileExt::unlock(&file)?;
            Ok(None)
        }
        Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            // The file is replaced now and then, and on Windows it cannot be read
            // at that moment. Look again before saying that nothing runs.
            let mut state = read_status(repo);
            for _ in 0..20 {
                if state.is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
                state = read_status(repo);
            }
            match state {
                Ok(state) => Ok(Some(state)),
                // A session has no status file for a moment while it starts
                // or stops, although it already or still holds the lock.
                Err(error)
                    if error
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    Ok(None)
                }
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Ask it to stop and give it a moment to finish what it saves. None when
/// nothing runs, else whether it has stopped.
pub fn stop(repo: &Repo, patience: Duration) -> Result<Option<bool>> {
    let Some(state) = status(repo)? else {
        return Ok(None);
    };
    atomic_write(&stop_path(repo), state.session.as_bytes())?;
    let started = Instant::now();
    loop {
        if status(repo)?.is_none_or(|now| now.session != state.session) {
            return Ok(Some(true));
        }
        if started.elapsed() >= patience {
            return Ok(Some(false));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn session_token() -> Result<String> {
    let temp = tempfile::NamedTempFile::new()?;
    Ok(blake3::hash(
        format!(
            "{}:{}:{}",
            std::process::id(),
            now()?,
            temp.path().display()
        )
        .as_bytes(),
    )
    .to_hex()
    .to_string())
}

fn normalized(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn excluded(path: &str) -> bool {
    path.split('/').any(|part| {
        matches!(
            part,
            ".git" | ".paradox" | "node_modules" | "target" | "dist" | "build" | "out" | ".next"
        )
    })
}

#[cfg(target_os = "linux")]
fn inotify_limit() -> Option<usize> {
    #[cfg(feature = "fault-injection")]
    if let Ok(value) = std::env::var("PARADOX_TEST_INOTIFY_LIMIT") {
        return value.parse().ok();
    }
    fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn safe_directory(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut directory = root.to_path_buf();
    let metadata = fs::symlink_metadata(&directory).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return None;
    }
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return None;
        };
        directory.push(name);
        // Check each unique parent independently of file existence: a
        // missing final file must stay covered for recreation, while a
        // replaced directory must never redirect the native watch.
        let metadata = fs::symlink_metadata(&directory).ok()?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return None;
        }
    }
    let directory = fs::canonicalize(directory).ok()?;
    directory.starts_with(root).then_some(directory)
}

fn tracked(repo: &Repo) -> Result<TrackedPaths> {
    let output = repo.git(&["--literal-pathspecs", "ls-files", "--cached", "-z", "--"])?;
    let extra = repo.extra_tracked()?;
    // Borrow Git's NUL records instead of allocating a String/hash bucket for
    // every path, only to free those allocations before the idle session.
    let mut paths: Vec<_> = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|bytes| !bytes.is_empty())
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .chain(extra.iter().map(String::as_str))
        .collect();
    let mut checked_dirs = HashSet::new();
    let mut skipped = HashSet::new();
    paths.retain(|path| {
        if excluded(path) {
            skipped.insert(*path);
            return false;
        }
        !repo.root.join(path).starts_with(&repo.common)
            && repo.regular_file_cached(path, &mut checked_dirs).is_ok()
    });
    // Git rejects check-ignore pathspecs that traverse a symlink. Validate
    // unique parents before ignore IPC, preserving missing final files while
    // excluding paths whose directories would redirect native coverage.
    let root = normalized(&repo.root);
    let parents: BTreeSet<_> = paths
        .iter()
        .copied()
        .filter_map(|name| Path::new(name).parent())
        .collect();
    let parents: BTreeSet<_> = parents
        .into_iter()
        .filter(|parent| safe_directory(&root, parent).is_some())
        .collect();
    paths.retain(|name| {
        Path::new(*name)
            .parent()
            .is_some_and(|parent| parents.contains(parent))
    });
    let ignored = ignored_paths(repo, &paths)?;
    let mut ignored: Vec<_> = ignored
        .split(|byte| *byte == 0)
        .filter(|bytes| !bytes.is_empty())
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
        .collect();
    ignored.sort_unstable();
    ignored.dedup();
    let skipped = skipped.len() + ignored.len();
    paths.retain(|path| ignored.binary_search(path).is_err());
    let mut paths = TrackedPaths::from_paths(paths)?;
    paths.skipped = skipped;
    Ok(paths)
}

fn ignored_paths(repo: &Repo, paths: &[&str]) -> Result<Vec<u8>> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = repo
        .command(&["check-ignore", "--no-index", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("missing Git ignore input")?;
    // Read stdout concurrently with writing stdin: a large ignored tracked set
    // must never deadlock when both OS pipes fill.
    let output = std::thread::scope(|scope| -> Result<_> {
        let writer = scope.spawn(move || -> std::io::Result<()> {
            for path in paths {
                input.write_all(path.as_bytes())?;
                input.write_all(&[0])?;
            }
            Ok(())
        });
        let output = child.wait_with_output()?;
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("Git ignore input writer failed"))??;
        Ok(output)
    })?;
    ensure!(
        matches!(output.status.code(), Some(0 | 1)),
        "Git ignore check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn remove_ignored(repo: &Repo, paths: &mut HashSet<String>) -> Result<()> {
    let names: Vec<_> = paths.iter().map(String::as_str).collect();
    let ignored = ignored_paths(repo, &names)?;
    drop(names);
    for path in ignored
        .split(|byte| *byte == 0)
        .filter_map(|bytes| std::str::from_utf8(bytes).ok())
    {
        paths.remove(path);
    }
    Ok(())
}

/// Exact sorted paths without one heap allocation and hash bucket per file.
#[derive(Default)]
struct TrackedPaths {
    arena: Box<str>,
    starts: Box<[usize]>,
    skipped: usize,
}

impl TrackedPaths {
    fn from_paths(mut paths: Vec<&str>) -> Result<Self> {
        paths.sort_unstable();
        paths.dedup();
        let capacity = paths.iter().map(|path| path.len() + 1).sum();
        let mut arena = String::with_capacity(capacity);
        let mut starts = Vec::with_capacity(paths.len());
        for path in paths {
            ensure!(
                !path.is_empty() && !path.contains('\0'),
                "invalid tracked path"
            );
            starts.push(arena.len());
            arena.push_str(path);
            arena.push('\0');
        }
        Ok(Self {
            arena: arena.into_boxed_str(),
            starts: starts.into_boxed_slice(),
            skipped: 0,
        })
    }

    fn len(&self) -> usize {
        self.starts.len()
    }

    fn path_at(&self, index: usize) -> &str {
        let start = self.starts[index];
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.arena.len())
            - 1;
        &self.arena[start..end]
    }

    fn contains(&self, path: &str) -> bool {
        let mut left = 0;
        let mut right = self.len();
        while left < right {
            let middle = left + (right - left) / 2;
            match self.path_at(middle).cmp(path) {
                std::cmp::Ordering::Less => left = middle + 1,
                std::cmp::Ordering::Greater => right = middle,
                std::cmp::Ordering::Equal => return true,
            }
        }
        false
    }

    fn iter(&self) -> impl Iterator<Item = &str> {
        self.arena.split_terminator('\0')
    }

    /// The files inside one folder; an empty name means the whole project.
    fn inside<'a>(&'a self, folder: &str) -> impl Iterator<Item = &'a str> + 'a {
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let (mut left, mut right) = (0, self.len());
        while left < right {
            let middle = left + (right - left) / 2;
            if self.path_at(middle) < prefix.as_str() {
                left = middle + 1;
            } else {
                right = middle;
            }
        }
        (left..self.len())
            .map(|index| self.path_at(index))
            .take_while(move |path| path.starts_with(&prefix))
    }

    fn difference<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'a str> + 'a {
        self.iter().filter(move |path| !other.contains(path))
    }
}

struct Coverage {
    files: TrackedPaths,
    /// On disks that do not tell `Foo.ts` from `foo.ts`: how to compare, and
    /// the files in that order.
    loose: Option<(Loose, Box<[u32]>)>,
    watched: BTreeSet<PathBuf>,
    index: PathBuf,
    root: PathBuf,
    uncovered: usize,
    /// Which folder a watch belongs to, as a name can get a new folder.
    known: HashMap<PathBuf, (u64, u64)>,
    /// On macOS every new watch interrupts all others for a moment.
    interrupted: bool,
}

/// Tells one folder from another with the same name, where the system can.
fn identity(_folder: &Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(_folder).ok()?;
        meta.is_dir().then(|| (meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    None
}

/// Every folder on the way to a file: removing any of them ends its watch.
fn folders<'a>(files: impl Iterator<Item = &'a str>) -> BTreeSet<&'a Path> {
    let mut found = BTreeSet::new();
    for file in files {
        for folder in Path::new(file).ancestors().skip(1) {
            if !found.insert(folder) {
                break;
            }
        }
    }
    found
}

impl Coverage {
    fn new(repo: &Repo) -> Result<Self> {
        let index = repo.git(&["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
        Ok(Self {
            files: TrackedPaths::default(),
            loose: None,
            watched: BTreeSet::new(),
            index: PathBuf::from(
                std::str::from_utf8(&index.stdout)?.trim_end_matches(['\r', '\n']),
            ),
            root: normalized(&repo.root),
            uncovered: 0,
            known: HashMap::new(),
            interrupted: false,
        })
    }

    fn watch(&mut self, folder: &Path, watcher: &mut RecommendedWatcher) -> notify::Result<()> {
        self.interrupted = true;
        // Before the watch: a folder replaced in between is then seen as new.
        let identity = identity(folder);
        watcher.watch(folder, RecursiveMode::NonRecursive)?;
        if let Some(identity) = identity {
            self.known.insert(folder.to_path_buf(), identity);
        }
        Ok(())
    }

    fn unwatch(&mut self, folder: &Path, watcher: &mut RecommendedWatcher) -> notify::Result<()> {
        self.interrupted = true;
        self.known.remove(folder);
        watcher.unwatch(folder)
    }

    /// The system's watch belongs to the folder itself, not to its name. When a
    /// folder with tracked files came back, watch the new one. Returns its name.
    fn rewatch(&mut self, path: &Path, watcher: &mut RecommendedWatcher) -> Option<String> {
        let relative = path.strip_prefix(&self.root).ok()?.to_str()?;
        #[cfg(windows)]
        let relative = relative.replace('\\', "/");
        #[cfg(not(windows))]
        let relative = relative.to_owned();
        if relative.is_empty() {
            return None;
        }
        if self.files.inside(&relative).next().is_none() {
            return self.respell(&relative, watcher);
        }
        let lost: Vec<_> = self
            .watched
            .iter()
            .filter(|watched| watched.starts_with(path))
            .filter(|watched| {
                let known = self.known.get(*watched);
                known.is_none() || identity(watched).as_ref() != known
            })
            .cloned()
            .collect();
        let replaced = !lost.is_empty();
        for folder in lost {
            let _ = self.unwatch(&folder, watcher);
            self.watched.remove(&folder);
        }
        let wanted: Vec<_> = folders(self.files.inside(&relative))
            .into_iter()
            .filter(|folder| folder.starts_with(&relative))
            .filter_map(|folder| self.directory(folder))
            .filter(|folder| !self.watched.contains(folder))
            .collect();
        if !replaced && wanted.is_empty() {
            return None;
        }
        for folder in wanted {
            if self.watch(&folder, watcher).is_ok() {
                self.watched.insert(folder);
            }
        }
        Some(relative)
    }

    fn directory(&self, relative: &Path) -> Option<PathBuf> {
        safe_directory(&self.root, relative)
    }

    fn refresh(&mut self, repo: &Repo, watcher: &mut RecommendedWatcher) -> Result<()> {
        let files = tracked(repo)?;
        let controls: BTreeSet<_> = [
            self.index
                .parent()
                .context("index has no directory")?
                .to_path_buf(),
            repo.store.clone(),
        ]
        .into_iter()
        .map(|p| normalized(&p))
        .collect();
        let mut uncovered = 0;
        let mut directories: BTreeSet<_> = folders(files.iter())
            .into_iter()
            .filter_map(|parent| self.directory(parent))
            .collect();
        #[cfg(target_os = "linux")]
        {
            if let Some(limit) = inotify_limit() {
                let available = limit.saturating_sub(controls.len());
                if directories.len() > available {
                    let omitted: Vec<_> = directories
                        .iter()
                        .skip(available)
                        .map(|p| p.display().to_string())
                        .collect();
                    uncovered += omitted.len();
                    directories = directories.into_iter().take(available).collect();
                    eprintln!(
                        "Paradox watch: inotify limit {limit}; these directories are NOT covered: {}. Raise fs.inotify.max_user_watches with sysctl (for example sudo sysctl fs.inotify.max_user_watches=524288).",
                        omitted.join(", ")
                    );
                }
            }
        }
        directories.extend(controls);
        let gone: Vec<_> = self.watched.difference(&directories).cloned().collect();
        for path in &gone {
            if let Err(error) = self.unwatch(path, watcher) {
                log_at(
                    &repo.store,
                    &format!("watch unwatch {}: {error}", path.display()),
                );
            }
        }
        let mut active: BTreeSet<_> = self.watched.intersection(&directories).cloned().collect();
        let new: Vec<_> = directories.difference(&self.watched).cloned().collect();
        for path in &new {
            match self.watch(path, watcher) {
                Ok(()) => {
                    active.insert(path.clone());
                }
                Err(error) => {
                    uncovered += 1;
                    let warning = format!(
                        "watch coverage missing {}: {error}; on Linux raise fs.inotify.max_user_watches",
                        path.display()
                    );
                    eprintln!("Paradox {warning}");
                    log_at(&repo.store, &warning);
                }
            }
        }
        self.loose = repo.loose()?.map(|loose| {
            let mut order: Vec<u32> = (0..files.len())
                .filter_map(|index| index.try_into().ok())
                .collect();
            order.sort_unstable_by(|one, other| {
                loose.order(files.path_at(*one as usize), files.path_at(*other as usize))
            });
            (loose, order.into_boxed_slice())
        });
        self.files = files;
        self.watched = active;
        self.uncovered = uncovered;
        Ok(())
    }

    /// The name of a watched folder that directly holds tracked files. Our own
    /// folder inside .git is none, or looking would never end.
    fn watched_folder(&self, path: &Path) -> Option<String> {
        if !self.watched.contains(path) {
            return None;
        }
        let name = path.strip_prefix(&self.root).ok()?.to_str()?;
        let name = name.replace('\\', "/");
        let start = if name.is_empty() { 0 } else { name.len() + 1 };
        self.files
            .inside(&name)
            .any(|file| !file[start..].contains('/'))
            .then_some(name)
    }

    fn relative(&self, absolute: &Path) -> Option<String> {
        let relative = absolute.strip_prefix(&self.root).ok()?;
        #[cfg(windows)]
        let name = relative.to_str()?.replace('\\', "/");
        #[cfg(not(windows))]
        let name = relative.to_str()?.to_string();
        if self.files.contains(&name) {
            return Some(name);
        }
        self.known_as(&name, false)
    }

    /// Git's spelling of a file or a folder that the disk spells differently.
    fn known_as(&self, name: &str, folder: bool) -> Option<String> {
        let (loose, order) = self.loose.as_ref()?;
        let mut key = loose.key(name);
        if folder {
            key.push('/');
        }
        let at =
            order.partition_point(|index| loose.key(self.files.path_at(*index as usize)) < key);
        let found = self.files.path_at(*order.get(at)? as usize);
        if !folder {
            return (loose.key(found) == key && same_place(&self.root, name, found))
                .then(|| found.to_owned());
        }
        let depth = name.split('/').count();
        (loose.key(found).starts_with(&key) && same_place(&self.root, name, found))
            .then(|| found.split('/').take(depth).collect::<Vec<_>>().join("/"))
    }

    /// A folder got a name that differs only in upper and lower case. Its watch
    /// may go by the old name.
    fn respell(&mut self, name: &str, watcher: &mut RecommendedWatcher) -> Option<String> {
        let folder = self.known_as(name, true)?;
        let wanted: BTreeSet<_> = folders(self.files.inside(&folder))
            .into_iter()
            .filter(|path| path.starts_with(&folder))
            .filter_map(|path| self.directory(path))
            .collect();
        if wanted.is_subset(&self.watched) {
            return None;
        }
        let (loose, _) = self.loose.as_ref()?;
        let (key, below) = (loose.key(name), loose.key(&format!("{name}/")));
        let old: Vec<_> = self
            .watched
            .iter()
            .filter(|path| !wanted.contains(*path))
            .filter(|path| {
                path.strip_prefix(&self.root)
                    .ok()
                    .and_then(Path::to_str)
                    .map(|path| loose.key(&path.replace('\\', "/")))
                    .is_some_and(|path| path == key || path.starts_with(&below))
            })
            .cloned()
            .collect();
        for path in old {
            let _ = self.unwatch(&path, watcher);
            self.watched.remove(&path);
        }
        for path in wanted {
            if !self.watched.contains(&path) && self.watch(&path, watcher).is_ok() {
                self.watched.insert(path);
            }
        }
        Some(folder)
    }
}

/// Windows drops changes when many come at once, and the library that watches
/// does not tell. macOS can miss some while another folder is added. So the neighbours of a changed file are looked at as well.
fn looks_at_neighbours() -> bool {
    #[cfg(feature = "fault-injection")]
    if std::env::var_os("PARADOX_TEST_WATCH_LOSE").is_some() {
        return true;
    }
    cfg!(any(windows, target_os = "macos"))
}

/// Lets a test lose the event of one file, as a busy Windows does.
fn lost_for_test(_path: &Path) -> bool {
    #[cfg(feature = "fault-injection")]
    if let Some(name) = std::env::var_os("PARADOX_TEST_WATCH_LOSE") {
        return _path.file_name() == Some(name.as_os_str());
    }
    false
}

fn idle_duration(minutes: u64) -> Option<Duration> {
    #[cfg(feature = "fault-injection")]
    if let Ok(value) = std::env::var("PARADOX_TEST_WATCH_IDLE_MS")
        && let Ok(value) = value.parse::<u64>()
    {
        return Some(Duration::from_millis(value));
    }
    (minutes != 0).then(|| Duration::from_secs(minutes.saturating_mul(60)))
}

fn persist_status(repo: &Repo, state: &Status) -> Result<()> {
    // Watch controls are bounded; include their budget alongside existing data.
    let store = LoopStore::open(repo.clone())?;
    let bytes = serde_json::to_vec(state)?;
    let previous = fs::metadata(state_path(repo))
        .map(|m| m.len().max(4096))
        .unwrap_or(0);
    ensure!(
        store
            .bytes()?
            .saturating_sub(previous)
            .saturating_add((bytes.len() as u64).max(4096))
            <= store.config.store_cap_bytes,
        "watch status does not fit the store cap"
    );
    atomic_write(&state_path(repo), &bytes)
}

fn receive(receiver: &Receiver<Message>, timeout: Option<Duration>) -> Result<Option<Message>> {
    if let Some(timeout) = timeout {
        match receiver.recv_timeout(timeout) {
            Ok(message) => Ok(Some(message)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("native watcher disconnected"),
        }
    } else {
        Ok(Some(receiver.recv()?))
    }
}

pub fn run(repo: Repo, token: String) -> Result<()> {
    let config = {
        let store = LoopStore::open(repo.clone())?;
        store.config.clone()
    };
    let lock = open_lock(&repo)?;
    lock.try_lock_exclusive()
        .context("Paradox watch is already running in this repository")?;
    let session_files = SessionFiles(repo.clone());
    // Holding the kernel lock proves any previous state is stale, regardless of
    // PID reuse. Stop requests authenticate the session token rather than kill PID.
    for path in [state_path(&repo), stop_path(&repo)] {
        reject_link(&path)?;
        if path.exists() {
            fs::remove_file(path)?;
        }
    }
    let (sender, receiver) = mpsc::channel();
    let signals = sender.clone();
    #[cfg(target_os = "macos")]
    let _signal_guard = crate::watch_signal::Guard::new(move || {
        let _ = signals.send(Message::Stop);
    })?;
    #[cfg(not(target_os = "macos"))]
    ctrlc::set_handler(move || {
        let _ = signals.send(Message::Stop);
    })?;
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(
                handler: Option<unsafe extern "system" fn(u32) -> i32>,
                add: i32,
            ) -> i32;
        }
        // A console parent/new process group can leave Ctrl+C ignored. Adding
        // the custom handler does not clear that separate inherited attribute.
        // Enable delivery only after installing our handler; a detached session
        // has no console and uses its authenticated stop mailbox instead.
        if unsafe { SetConsoleCtrlHandler(None, 0) } == 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() != Some(6) {
                return Err(error).context("could not enable watch Ctrl+C delivery");
            }
        }
    }
    let mut watcher: RecommendedWatcher = notify::recommended_watcher(move |event| {
        let _ = sender.send(Message::Event(event, Instant::now()));
    })?;
    let mut coverage = Coverage::new(&repo)?;
    coverage.refresh(&repo, &mut watcher)?;
    let mut state = Status {
        pid: std::process::id(),
        session: token,
        started_ms: now()?,
        loops_created: 0,
        tracked_files: coverage.files.len(),
        idle_minutes: config.watch_idle_minutes,
        root: repo.root.clone(),
        uncovered: coverage.uncovered,
        skipped: coverage.files.skipped,
    };
    // Reserve the stop mailbox while starting, so stopping never needs new
    // quota allocation even if subsequent loops fill the store.
    {
        let store = LoopStore::open(repo.clone())?;
        ensure!(
            store.bytes()?.saturating_add(8192) <= store.config.store_cap_bytes,
            "watch controls do not fit the store cap"
        );
        atomic_write(&stop_path(&repo), b"")?;
    }
    persist_status(&repo, &state)?;
    let idle = idle_duration(config.watch_idle_minutes);
    println!(
        "Paradox watching {} tracked files; {}",
        state.tracked_files,
        if idle.is_some() {
            format!("stops after {} min idle", config.watch_idle_minutes)
        } else {
            "idle exit disabled".to_string()
        }
    );
    std::io::stdout().flush()?;
    let mut pending: HashMap<String, (Instant, Instant)> = HashMap::new();
    let mut recent: HashMap<String, Instant> = HashMap::new();
    let mut owned_recent: Vec<(i64, String, Instant)> = Vec::new();
    let mut bulk_owned: Vec<(i64, String)> = Vec::new();
    let mut bulk_started: Option<Instant> = None;
    let mut processed_time = Instant::now();
    let mut last_change = Instant::now();
    let mut bulk = false;
    // Files saved when the burst itself was over: somebody works on these, so
    // they are not held back until the whole burst is done.
    let mut late: HashSet<String> = HashSet::new();
    let mut burst_over = false;
    let mut burst_told = false;
    // A burst grows as long as further files join it. A file that changes again
    // and again, such as a log, must not make it look unfinished.
    let mut burst_names: HashSet<String> = HashSet::new();
    let mut burst_grew = Instant::now();
    // Smaller where saving is slow, so that nobody's own save waits long. But
    // every group costs extra time, so a very big change gets bigger ones.
    let mut group_size = 25;
    let mut burst_size = 0;
    let mut stopping = false;
    // After an error the files stay pending and are tried again, more slowly.
    let mut failures = 0_u32;
    let mut retry_at: Option<Instant> = None;
    // Single files that could not be read, and how often that was so.
    let mut attempts: HashMap<String, u32> = HashMap::new();
    // Folders with changes, whose other files still have to be looked at.
    let neighbours = looks_at_neighbours();
    let mut touched: HashSet<String> = HashSet::new();
    let mut touched_at = Some((Instant::now(), Instant::now()));
    // Whatever was changed while nobody watched is saved first.
    let mut look_at_all = true;
    let mut failed_looks = 0_u32;
    let mut gather_until: Option<Instant> = None;
    // When the list of tracked files changed first and last since it was read.
    let mut refresh_wanted: Option<(Instant, Instant)> = None;
    coverage.interrupted = false;
    // Thousands of events can come at once. Asking the system where a folder
    // really is takes long on Windows, so the answers serve for all that wait.
    let control = normalized(&repo.store);
    let index_file = normalized(coverage.index.parent().context("index directory")?)
        .join(coverage.index.file_name().context("index filename")?);
    let mut places: HashMap<PathBuf, PathBuf> = HashMap::new();
    let mut seen_project: Option<Instant> = None;
    let mut reckoned = Instant::now();
    let result = (|| -> Result<()> {
        loop {
            let clock = Instant::now();
            // What is due is worked out now and then, not for every event.
            let quick = (clock.saturating_duration_since(reckoned) < Duration::from_millis(50))
                .then(|| receiver.try_recv().ok())
                .flatten();
            if quick.is_none() {
                reckoned = clock;
            }
            if let Some(threshold) = bulk_started.take() {
                // Saves kept before the burst are relabelled but never removed:
                // they can be the only copy of what somebody just wrote.
                let promoted: Vec<_> = owned_recent
                    .drain(..)
                    .filter(|(_, _, event)| {
                        threshold.saturating_duration_since(*event) <= Duration::from_secs(2)
                    })
                    .map(|(id, path, _)| (id, path))
                    .collect();
                if let Err(error) = LoopStore::open(repo.clone())
                    .and_then(|mut store| store.label_watch_bulk(&promoted))
                {
                    log_at(&repo.store, &format!("watch bulk promotion: {error:#}"));
                }
            }
            if std::mem::take(&mut coverage.interrupted) && cfg!(target_os = "macos") {
                look_at_all = true;
                let clock = Instant::now();
                touched_at = Some((touched_at.map_or(clock, |(first, _)| first), clock));
            }
            let refresh_due = refresh_wanted.map(|(first, last): (Instant, Instant)| {
                (last + Duration::from_millis(300)).min(first + Duration::from_secs(1))
            });
            let look_due = touched_at.map(|(first, last)| {
                (last + Duration::from_secs(1)).min(first + Duration::from_secs(8))
            });
            // Something that never stops changing must not postpone every copy.
            let file_due = |&(first, last): &(Instant, Instant)| {
                (last + Duration::from_millis(300)).min(first + Duration::from_secs(5))
            };
            // Files that could not be read wait for their own next try.
            let in_burst =
                |name: &String| bulk && !late.contains(name) && !attempts.contains_key(name);
            let burst_due = (bulk && quick.is_none()).then(|| {
                let burst = || pending.iter().filter(|(name, _)| in_burst(name));
                let first = burst().map(|(_, times)| times.0).min().unwrap_or(clock);
                let last = burst().map(|(_, times)| times.1).max().unwrap_or(clock);
                // A group takes a moment, so a file about to be saved goes before it.
                let own = late.iter().filter(|name| !attempts.contains_key(*name));
                let own = own.filter_map(|name| pending.get(name)).map(file_due);
                own.chain([last + Duration::from_secs(1)])
                    .max()
                    .unwrap_or(clock)
                    .min(first + Duration::from_secs(8))
            });
            let batch_due = if pending.is_empty() || quick.is_some() {
                None
            } else if stopping {
                Some(clock)
            } else if let Some(due) = burst_due {
                let late = late.iter().filter_map(|name| pending.get(name));
                late.map(file_due).chain([due]).min()
            } else {
                pending.values().map(file_due).min()
            }
            .map(|due| retry_at.filter(|_| !stopping).map_or(due, |at| due.max(at)));
            if stopping
                && quick.is_none()
                && pending.is_empty()
                && touched_at.is_none()
                && refresh_wanted.is_none()
            {
                break;
            }
            // First take in what has already arrived, or a burst would be handled
            // piece by piece, with a full round of work for each.
            let look_now = look_due.is_some_and(|due| stopping || clock >= due);
            let save_now = batch_due.is_some_and(|due| clock >= due);
            let refresh_now = refresh_due.is_some_and(|due| stopping || clock >= due);
            let waiting = if quick.is_some() {
                quick
            } else if look_now || save_now || refresh_now {
                let limit = *gather_until.get_or_insert(clock + Duration::from_millis(500));
                (clock < limit).then(|| receiver.try_recv().ok()).flatten()
            } else {
                None
            };
            if waiting.is_none() {
                gather_until = None;
            }
            if waiting.is_none() && look_now {
                touched_at = None;
                let everything = std::mem::take(&mut look_at_all);
                let names: Vec<&str> = if everything {
                    touched.clear();
                    coverage.files.iter().collect()
                } else {
                    touched
                        .drain()
                        .flat_map(|folder| {
                            let start = if folder.is_empty() {
                                0
                            } else {
                                folder.len() + 1
                            };
                            coverage
                                .files
                                .inside(&folder)
                                .filter(move |name| !name[start..].contains('/'))
                                .collect::<Vec<_>>()
                        })
                        .collect()
                };
                match LoopStore::open(repo.clone()).and_then(|store| store.changed_unseen(&names)) {
                    Ok(changed) => {
                        for name in changed {
                            if pending.contains_key(&name) || attempts.contains_key(&name) {
                                continue;
                            }
                            pending.insert(name.clone(), (clock, clock));
                            recent.insert(name, clock);
                            processed_time = processed_time.max(clock);
                            last_change = last_change.max(clock);
                        }
                        if recent.len() > 50 && !bulk {
                            bulk = true;
                            bulk_started = Some(processed_time);
                        }
                    }
                    Err(error) => {
                        log_at(&repo.store, &format!("watch look: {error:#}"));
                        failed_looks += 1;
                        if everything && failed_looks < 10 && !stopping {
                            look_at_all = true;
                            let later = clock + Duration::from_secs(2);
                            touched_at = Some((later, later));
                        }
                    }
                }
                continue;
            }
            // Ordinary saves capture immediately after their own 300 ms
            // debounce. A later bulk threshold reclassifies only our proven
            // insertions, without delaying or merging ordinary settled saves.
            if waiting.is_none() && save_now {
                // What somebody is working on goes first. A burst is then saved in
                // groups, with a look at what else was saved after each.
                let own: HashSet<_> = pending
                    .iter()
                    .filter(|(name, times)| {
                        stopping || clock >= file_due(times) && (!bulk || late.contains(*name))
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                let together = bulk && (stopping || own.is_empty());
                let eligible: HashSet<_> = if together && !stopping {
                    burst_size = burst_size.max(pending.len());
                    group_size = group_size.clamp((burst_size / 40).clamp(12, 50), 50);
                    let burst = pending.keys().filter(|name| in_burst(name));
                    burst.take(group_size).cloned().collect()
                } else {
                    own
                };
                let mut selected = eligible.clone();
                // Ignore rules may change without an index update.
                let mut failed = false;
                if let Err(error) = remove_ignored(&repo, &mut selected) {
                    log_at(&repo.store, &format!("watch ignore check: {error:#}"));
                    selected.clear();
                    failed = true;
                }
                let paths: Vec<_> = selected.iter().map(|name| repo.root.join(name)).collect();
                if together && !burst_told {
                    burst_told = true;
                    log_at(
                        &repo.store,
                        &format!(
                            "watch bulk operation: {} files; saving them as one big change",
                            pending.len()
                        ),
                    );
                }
                // In groups, so a commit or an editor is not kept waiting until
                // thousands of files are done.
                let begun = Instant::now();
                let mut missed: Vec<String> = Vec::new();
                for (number, group) in paths.chunks(50).enumerate() {
                    if number > 0 {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    let capture = |group: &[PathBuf]| {
                        Repo::discover(&repo.globals)
                            .and_then(LoopStore::open)
                            .and_then(|mut store| store.capture_watch(group, together))
                    };
                    let mut result = capture(group);
                    // Within a burst try at once, so the files stay together.
                    for _ in 0..3 {
                        let Ok(first) = &mut result else { break };
                        if !together || first.report.missed.is_empty() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(100));
                        let rest: Vec<_> = first
                            .report
                            .missed
                            .iter()
                            .map(|name| repo.root.join(name))
                            .collect();
                        let Ok(more) = capture(&rest) else { break };
                        first.report.saved += more.report.saved;
                        first.report.missed = more.report.missed;
                        first.created.extend(more.created);
                    }
                    match result {
                        Ok(capture) => {
                            missed.extend(capture.report.missed);
                            state.loops_created += capture.report.saved as u64;
                            if together {
                                bulk_owned.extend(capture.created);
                            } else {
                                owned_recent.extend(capture.created.into_iter().filter_map(
                                    |(id, path)| {
                                        pending.get(&path).map(|times| (id, path.clone(), times.1))
                                    },
                                ));
                            }
                        }
                        Err(error) => {
                            log_at(&repo.store, &format!("watch capture: {error:#}"));
                            failed = true;
                            break;
                        }
                    }
                }
                if together && !stopping {
                    let took = begun.elapsed();
                    if took > Duration::from_millis(300) {
                        group_size /= 2;
                    } else if took < Duration::from_millis(120) {
                        group_size *= 2;
                    }
                }
                if failed && !stopping && failures < 12 {
                    failures += 1;
                    let wait = Duration::from_millis(250 << failures.min(7));
                    retry_at = Some(Instant::now() + wait);
                } else {
                    if failed {
                        log_at(&repo.store, "watch capture: gave up on the waiting files");
                    }
                    failures = 0;
                    retry_at = None;
                    let missed: HashSet<_> = missed.into_iter().collect();
                    if stopping && !missed.is_empty() {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    for name in eligible {
                        pending.remove(&name);
                        if !missed.contains(&name) {
                            attempts.remove(&name);
                            continue;
                        }
                        // Another program can hold a file for a moment.
                        let count = attempts.entry(name.clone()).or_insert(0);
                        *count += 1;
                        if *count > 8 {
                            log_at(&repo.store, &format!("watch capture: gave up on {name}"));
                            attempts.remove(&name);
                            continue;
                        }
                        let at = Instant::now() + Duration::from_millis(125 << *count);
                        pending.insert(name, (at, at));
                    }
                }
                let more = pending
                    .keys()
                    .any(|name| !late.contains(name) && !attempts.contains_key(name));
                // Its last files can also have been saved as somebody's own work.
                if bulk && (together && failed || !more) {
                    // Only a label. Each of these versions stood in the file, and
                    // a second burst can have come before this one was done.
                    if let Err(error) = LoopStore::open(repo.clone())
                        .and_then(|mut store| store.label_watch_bulk(&bulk_owned))
                    {
                        log_at(&repo.store, &format!("watch bulk label: {error:#}"));
                    }
                    bulk_owned.clear();
                    recent.clear();
                    late.clear();
                    burst_over = false;
                    burst_told = false;
                    burst_names.clear();
                    burst_size = 0;
                    bulk = false;
                }
                if !bulk && let Err(error) = persist_status(&repo, &state) {
                    log_at(&repo.store, &format!("watch status: {error:#}"));
                }
                continue;
            }
            // Git writes its list of files again and again during a rebase. Reading it
            // each time would keep saves waiting, so they go first and it is read once.
            if waiting.is_none()
                && let Some((_, event_time)) = refresh_wanted
                && refresh_now
            {
                refresh_wanted = None;
                let previous = std::mem::take(&mut coverage.files);
                match coverage.refresh(&repo, &mut watcher) {
                    Ok(()) => {
                        // An edit can happen after git add/track but
                        // before this control event is delivered and
                        // its new directory watch is registered. Queue
                        // only newly eligible paths after registration;
                        // the ordinary settled capture reads their
                        // latest state and shares the usual dedup.
                        let clock = event_time;
                        processed_time = processed_time.max(clock);
                        recent.retain(|_, when| {
                            processed_time.saturating_duration_since(*when)
                                <= Duration::from_secs(2)
                        });
                        for name in coverage.files.difference(&previous) {
                            pending
                                .entry(name.to_owned())
                                .and_modify(|times| {
                                    times.0 = times.0.min(clock);
                                    times.1 = times.1.max(clock);
                                })
                                .or_insert((clock, clock));
                            recent
                                .entry(name.to_owned())
                                .and_modify(|when| *when = (*when).max(clock))
                                .or_insert(clock);
                            last_change = last_change.max(clock);
                        }
                        if !bulk {
                            owned_recent.retain(|(_, _, when)| {
                                processed_time.saturating_duration_since(*when)
                                    <= Duration::from_secs(2)
                            });
                        }
                        if recent.len() > 50 && !bulk {
                            bulk = true;
                            bulk_started = Some(processed_time);
                        }
                        drop(previous);
                    }
                    Err(error) => {
                        coverage.files = previous;
                        log_at(&repo.store, &format!("watch tracked refresh: {error:#}"));
                    }
                }
                state.tracked_files = coverage.files.len();
                state.uncovered = coverage.uncovered;
                state.skipped = coverage.files.skipped;
                if let Err(error) = persist_status(&repo, &state) {
                    log_at(&repo.store, &format!("watch status: {error:#}"));
                }
                continue;
            }
            let idle_due = pending
                .is_empty()
                .then(|| idle.map(|period| last_change + period))
                .flatten();
            let deadline = batch_due
                .into_iter()
                .chain(idle_due)
                .chain(look_due)
                .chain(refresh_due)
                .min();
            let timeout = deadline.map(|time| time.saturating_duration_since(clock));
            let message = match waiting {
                Some(message) => Some(message),
                None => match receiver.try_recv() {
                    Ok(message) => Some(message),
                    Err(_) => {
                        places.clear();
                        seen_project = None;
                        receive(&receiver, timeout)?
                    }
                },
            };
            match message {
                Some(Message::Stop) => stopping = true,
                Some(Message::Event(Err(error), _)) => {
                    log_at(&repo.store, &format!("watch native event: {error}"));
                }
                Some(Message::Event(Ok(event), event_time)) => {
                    if matches!(event.kind, EventKind::Access(_)) {
                        continue;
                    }
                    if seen_project.is_none_or(|at| at.elapsed() > Duration::from_millis(200)) && {
                        seen_project = Some(Instant::now());
                        project_is_gone(&repo, &lock)
                    } {
                        println!("Paradox watch: the project folder was moved or removed");
                        return Ok(());
                    }
                    let mut refresh = false;
                    // Folders whose files have to be looked at again. The
                    // system says when it had to drop events: look at all.
                    let mut again: Vec<String> = Vec::new();
                    if event.need_rescan() {
                        log_at(&repo.store, "watch: events were lost; checking every file");
                        again.push(String::new());
                    }
                    let folder_event = matches!(
                        event.kind,
                        EventKind::Any
                            | EventKind::Create(_)
                            | EventKind::Remove(_)
                            | EventKind::Modify(notify::event::ModifyKind::Name(_))
                    );
                    for path in &event.paths {
                        if lost_for_test(path) {
                            continue;
                        }
                        // Resolve directory aliases, never a final symlink
                        // saved by an editor.
                        let parent = path.parent().map(|parent| match places.get(parent) {
                            Some(place) => place.clone(),
                            None => match fs::canonicalize(parent) {
                                Ok(place) => {
                                    places.insert(parent.to_path_buf(), place.clone());
                                    place
                                }
                                Err(_) => parent.to_path_buf(),
                            },
                        });
                        let normalized_path = parent
                            .map(|p| p.join(path.file_name().unwrap_or_default()))
                            .unwrap_or_else(|| path.clone());
                        // Somebody or something damaged it: write it anew.
                        if normalized_path == control.join("watch.json")
                            && state_path(&repo).exists()
                            && read_status(&repo).is_err()
                        {
                            if let Err(error) = persist_status(&repo, &state) {
                                log_at(&repo.store, &format!("watch status: {error:#}"));
                            }
                            continue;
                        }
                        if normalized_path == control.join("watch.stop") {
                            if fs::read_to_string(stop_path(&repo))
                                .is_ok_and(|s| s == state.session)
                            {
                                stopping = true;
                            }
                            continue;
                        }
                        if normalized_path == index_file
                            || normalized_path == control.join("tracked.toml")
                        {
                            refresh = true;
                            continue;
                        }
                        if path.file_name().is_some_and(|name| name == ".gitignore") {
                            refresh = true;
                        }
                        if folder_event
                            && let Some(folder) = coverage.rewatch(&normalized_path, &mut watcher)
                        {
                            places.clear();
                            again.push(folder);
                        }
                        // Such as a folder that can be read again.
                        if neighbours
                            && let Some(folder) = coverage.watched_folder(&normalized_path)
                        {
                            let clock = Instant::now();
                            touched.insert(folder);
                            touched_at =
                                Some((touched_at.map_or(clock, |(first, _)| first), clock));
                        }
                        if let Some(name) = coverage.relative(&normalized_path) {
                            let clock = event_time;
                            processed_time = processed_time.max(clock);
                            if neighbours {
                                let folder = name.rsplit_once('/').map_or("", |(folder, _)| folder);
                                touched.insert(folder.to_owned());
                                let clock = Instant::now();
                                touched_at =
                                    Some((touched_at.map_or(clock, |(first, _)| first), clock));
                            }
                            if bulk {
                                if burst_names.is_empty() {
                                    burst_names.extend(recent.keys().cloned());
                                    burst_grew = last_change;
                                }
                                burst_over |= clock.saturating_duration_since(burst_grew)
                                    >= Duration::from_millis(500);
                                if !burst_over && burst_names.insert(name.clone()) {
                                    burst_grew = burst_grew.max(clock);
                                }
                            }
                            if burst_over && late.insert(name.clone()) {
                                pending.remove(&name);
                            }
                            // As many as that are a burst again.
                            if late.len() > 50 {
                                burst_names = std::mem::take(&mut late);
                                burst_grew = clock;
                                burst_over = false;
                                bulk_started = Some(clock);
                            }
                            pending
                                .entry(name.clone())
                                .and_modify(|times| {
                                    times.0 = times.0.min(clock);
                                    times.1 = times.1.max(clock);
                                })
                                .or_insert((clock, clock));
                            recent.retain(|_, when| {
                                processed_time.saturating_duration_since(*when)
                                    <= Duration::from_secs(2)
                            });
                            recent
                                .entry(name)
                                .and_modify(|when| *when = (*when).max(clock))
                                .or_insert(clock);
                            last_change = last_change.max(clock);
                            if !bulk {
                                owned_recent.retain(|(_, _, when)| {
                                    processed_time.saturating_duration_since(*when)
                                        <= Duration::from_secs(2)
                                });
                            }
                            if recent.len() > 50 && !bulk {
                                bulk = true;
                                bulk_started = Some(processed_time);
                            }
                        }
                    }
                    for folder in again {
                        processed_time = processed_time.max(event_time);
                        last_change = last_change.max(event_time);
                        for name in coverage.files.inside(&folder) {
                            pending
                                .entry(name.to_owned())
                                .or_insert((event_time, event_time));
                            recent.insert(name.to_owned(), event_time);
                        }
                        if recent.len() > 50 && !bulk {
                            bulk = true;
                            bulk_started = Some(processed_time);
                        }
                    }
                    if refresh {
                        let first = refresh_wanted.map_or(event_time, |(first, _)| first);
                        refresh_wanted = Some((first, event_time));
                    }
                }
                None => {
                    if idle.is_some_and(|period| last_change.elapsed() >= period)
                        && pending.is_empty()
                    {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    // Remove only this session's controls while still owning the kernel lock.
    drop(watcher);
    drop(session_files);
    drop(lock);
    let _ = writeln!(
        std::io::stdout(),
        "Paradox watch stopped; {} versions saved",
        state.loops_created
    );
    let _ = std::io::stdout().flush();
    result
}

/// Background launchers wait for a native control-file event, never poll.
pub fn wait_started(repo: &Repo, token: &str, launch: impl FnOnce() -> Result<()>) -> Result<()> {
    let (sender, receiver) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        // Reading the status file is an event too and would wake us forever.
        if !matches!(&event, Ok(event) if matches!(event.kind, EventKind::Access(_))) {
            let _ = sender.send(event);
        }
    })?;
    watcher.watch(&repo.store, RecursiveMode::NonRecursive)?;
    launch()?;
    let begun = Instant::now();
    let deadline = begun + Duration::from_secs(15);
    loop {
        // Another start was quicker. Its predecessor's file can still be there
        // for a moment, so do not judge too early.
        ensure!(
            begun.elapsed() < Duration::from_secs(1)
                || !status(repo).is_ok_and(|state| state.is_some_and(|s| s.session != token)),
            "Paradox watch is already running in this repository"
        );
        if let Ok(state) = read_status(repo)
            && state.session == token
        {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !remaining.is_zero(),
            "watch background startup timed out; see <git-common-dir>/paradox/watch-output.log"
        );
        match receiver.recv_timeout(remaining.min(Duration::from_secs(1))) {
            Ok(event) => drop(event?),
            Err(RecvTimeoutError::Timeout) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tracked_paths_tests {
    use super::TrackedPaths;
    use std::collections::HashSet;

    fn paths(names: &[&str]) -> TrackedPaths {
        TrackedPaths::from_paths(names.to_vec()).unwrap()
    }

    #[test]
    fn exact_membership_and_sorted_iteration_preserve_path_bytes() {
        let names = [
            "a",
            "a/b",
            "a-b",
            "ab",
            "a.ts",
            "space name.ts",
            "tab\tname.ts",
            "line\nname.ts",
            "return\rname.ts",
            "literal\\name.ts",
            "日本語/é.ts",
        ];
        let packed = paths(&names);
        let reference: HashSet<_> = names.into_iter().collect();
        let mut ordered: Vec<_> = reference.iter().copied().collect();
        ordered.sort_unstable();
        assert_eq!(packed.len(), reference.len());
        assert_eq!(packed.iter().collect::<Vec<_>>(), ordered);
        for name in names.into_iter().chain([
            "",
            "A",
            "a/",
            "a/b/",
            "a.t",
            "abc",
            "é.ts",
            "tab name.ts",
            "a\0b",
        ]) {
            assert_eq!(packed.contains(name), reference.contains(name), "{name:?}");
        }
        let empty = TrackedPaths::default();
        assert_eq!(empty.len(), 0);
        assert_eq!(empty.iter().count(), 0);
        assert!(!empty.contains("a"));
    }

    #[test]
    fn refresh_difference_only_returns_new_paths() {
        let before = paths(&["keep.ts", "old.ts", "line\nname.ts"]);
        let after = paths(&["keep.ts", "new.ts", "line\nname.ts", "日本語/new.ts"]);
        assert_eq!(
            after.difference(&before).collect::<Vec<_>>(),
            ["new.ts", "日本語/new.ts"]
        );
        assert_eq!(before.difference(&after).collect::<Vec<_>>(), ["old.ts"]);
        assert_eq!(after.difference(&after).count(), 0);
    }

    #[test]
    fn fifty_thousand_paths_use_only_exact_path_bytes_and_one_offset_each() {
        let names: HashSet<_> = (0..50_000).map(|n| format!("src/{n}.ts")).collect();
        let path_bytes: usize = names.iter().map(|name| name.len() + 1).sum();
        let packed = TrackedPaths::from_paths(names.iter().map(String::as_str).collect()).unwrap();
        assert_eq!(packed.len(), 50_000);
        assert_eq!(packed.arena.len(), path_bytes);
        assert_eq!(packed.starts.len(), 50_000);
        assert!(packed.arena.len() + std::mem::size_of_val(&*packed.starts) < 1_100_000);
        for n in 0..50_000 {
            assert!(packed.contains(&format!("src/{n}.ts")));
        }
        assert!(!packed.contains("src/50000.ts"));
        assert!(!packed.contains("src/1.t"));
    }

    #[test]
    fn invalid_separator_or_empty_filename_is_an_error() {
        for name in ["", "bad\0name"] {
            assert!(TrackedPaths::from_paths(vec![name]).is_err());
        }
    }

    #[test]
    fn borrowed_discovery_preserves_native_tracking_ignore_and_missing_paths() {
        let root = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let mut command = std::process::Command::new("git");
            command.args(arguments).current_dir(root.path());
            for (name, _) in std::env::vars_os() {
                if name.to_string_lossy().starts_with("GIT_") {
                    command.env_remove(name);
                }
            }
            let output = command
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.path().join("absent-global"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q", "--initial-branch=main"]);
        for directory in ["nested", "ignored", "build"] {
            std::fs::create_dir(root.path().join(directory)).unwrap();
        }
        std::fs::write(
            root.path().join(".gitignore"),
            ".paradox/\nignored/\nforced.ts\n",
        )
        .unwrap();
        let cached = [
            "keep.ts",
            "missing.ts",
            "nested/space 日本語.ts",
            "forced.ts",
            "ignored/cached.ts",
            "build/cached.ts",
        ];
        for name in cached {
            std::fs::write(root.path().join(name), "base\n").unwrap();
        }
        let mut add = vec!["add", "-f", "--", ".gitignore"];
        add.extend(cached);
        git(&add);
        std::fs::remove_file(root.path().join("missing.ts")).unwrap();
        for name in ["extra.ts", "ignored/extra.ts", "raw-untracked.ts"] {
            std::fs::write(root.path().join(name), "extra\n").unwrap();
        }
        let repo = crate::repo::Repo::discover(&[
            std::ffi::OsString::from("-C"),
            root.path().as_os_str().to_owned(),
        ])
        .unwrap();
        std::fs::create_dir_all(&repo.store).unwrap();
        std::fs::write(
            repo.store.join("tracked.toml"),
            format!(
                "[worktrees]\n{} = [\"extra.ts\", \"keep.ts\", \"ignored/extra.ts\"]\n",
                repo.worktree
            ),
        )
        .unwrap();
        let mut reference = repo.tracked(&[]).unwrap();
        reference.retain(|path| !super::excluded(path) && repo.regular_file(path).is_ok());
        super::remove_ignored(&repo, &mut reference).unwrap();
        let actual = super::tracked(&repo).unwrap();
        assert_eq!(
            actual.len(),
            reference.len(),
            "Git and explicit paths must deduplicate"
        );
        assert_eq!(
            actual.iter().collect::<HashSet<_>>(),
            reference.iter().map(String::as_str).collect()
        );
        assert!(
            actual.contains("missing.ts"),
            "deleted tracked paths must remain eligible for recreation"
        );
        assert!(actual.contains("extra.ts"));
        for excluded in [
            "forced.ts",
            "ignored/cached.ts",
            "ignored/extra.ts",
            "build/cached.ts",
            "raw-untracked.ts",
        ] {
            assert!(!actual.contains(excluded), "{excluded}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn native_coverage_rejects_replaced_directory_links_but_keeps_safe_parents() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let git = |arguments: &[&str]| {
            let mut command = std::process::Command::new("git");
            command.args(arguments).current_dir(root.path());
            for (name, _) in std::env::vars_os() {
                if name.to_string_lossy().starts_with("GIT_") {
                    command.env_remove(name);
                }
            }
            let output = command
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", root.path().join("absent-global"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "-q", "--initial-branch=main"]);
        for directory in ["safe", "outlink", "inlink", "local_target"] {
            std::fs::create_dir(root.path().join(directory)).unwrap();
        }
        let cached = [
            "safe/missing.ts",
            "outlink/file.ts",
            "inlink/file.ts",
            "final.ts",
        ];
        for name in cached {
            std::fs::write(root.path().join(name), "base\n").unwrap();
        }
        let mut add = vec!["add", "--"];
        add.extend(cached);
        git(&add);
        for directory in ["outlink", "inlink"] {
            std::fs::remove_file(root.path().join(directory).join("file.ts")).unwrap();
            std::fs::remove_dir(root.path().join(directory)).unwrap();
        }
        std::fs::write(outside.path().join("file.ts"), "external\n").unwrap();
        std::fs::write(
            root.path().join("local_target/file.ts"),
            "untracked target\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("outlink")).unwrap();
        std::os::unix::fs::symlink(root.path().join("local_target"), root.path().join("inlink"))
            .unwrap();
        std::fs::remove_file(root.path().join("safe/missing.ts")).unwrap();
        std::fs::remove_file(root.path().join("final.ts")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("file.ts"), root.path().join("final.ts"))
            .unwrap();
        let repo = crate::repo::Repo::discover(&[
            std::ffi::OsString::from("-C"),
            root.path().as_os_str().to_owned(),
        ])
        .unwrap();
        std::fs::create_dir_all(&repo.store).unwrap();
        let mut coverage = super::Coverage::new(&repo).unwrap();
        let mut watcher =
            notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).unwrap();
        coverage.refresh(&repo, &mut watcher).unwrap();
        assert!(
            !coverage
                .watched
                .contains(&super::normalized(outside.path()))
        );
        assert!(
            !coverage
                .watched
                .contains(&super::normalized(&root.path().join("local_target")))
        );
        assert!(coverage.watched.contains(&super::normalized(root.path())));
        assert!(
            coverage
                .watched
                .contains(&super::normalized(&root.path().join("safe")))
        );
        assert!(coverage.files.contains("safe/missing.ts"));
        assert!(coverage.files.contains("final.ts"));
        assert!(!coverage.files.contains("outlink/file.ts"));
        assert!(!coverage.files.contains("inlink/file.ts"));
        for rejected in [
            "outlink",
            "inlink",
            "absent",
            "safe/missing.ts",
            "../outside",
        ] {
            assert!(
                coverage.directory(std::path::Path::new(rejected)).is_none(),
                "{rejected}"
            );
        }
    }
}
