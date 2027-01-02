use anyhow::{Context, Result, ensure};
use globset::GlobSet;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::blob::{BlobStore, LocalStore, directory, reject_link};
use crate::config::Config;
use crate::repo::Repo;

pub struct LoopStore {
    pub repo: Repo,
    pub config: Config,
    pub blobs: LocalStore,
    pub index: Connection,
    denylist: GlobSet,
    pending_stats: Vec<(String, (i64, u64))>,
    checked_dirs: HashSet<std::path::PathBuf>,
    /// Copies written by the capture that runs now, with their charged size.
    fresh: HashMap<String, u64>,
    /// Files that a person or a program named one by one.
    named: HashSet<String>,
    pub(crate) _lock: File,
}
impl Drop for LoopStore {
    fn drop(&mut self) {
        crate::pending::finish(self);
    }
}

#[derive(Debug, Default)]
pub struct CaptureReport {
    pub saved: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub hashed: usize,
    /// Files that could not be read just now, so trying again can help.
    pub missed: Vec<String>,
    /// What went wrong with each of them.
    pub reasons: Vec<(String, String)>,
    /// Files that were passed over on purpose, such as very large ones.
    pub left: Vec<String>,
}

pub struct WatchCapture {
    pub report: CaptureReport,
    pub created: Vec<(i64, String)>,
}

#[derive(Clone, Debug)]
pub struct Loop {
    pub id: i64,
    pub path: String,
    pub blob_hash: String,
    pub ts: i64,
    pub message: String,
    pub auto_label: bool,
    pub head_sha: String,
    pub pinned: bool,
    pub size: u64,
    pub kind: String,
    pub deleted: bool,
    pub mode: Option<u32>,
}

pub(crate) struct NewLoop<'a> {
    pub path: &'a str,
    pub bytes: &'a [u8],
    pub hash: &'a str,
    pub state: Option<(i64, u64)>,
    pub kind: &'a str,
    pub message: &'a str,
    pub auto_label: bool,
    pub deleted: bool,
    pub pinned: bool,
    pub mode: Option<u32>,
}

pub(crate) fn stamp(meta: &fs::Metadata) -> Result<(i64, u64)> {
    let time = match meta.modified()?.duration_since(UNIX_EPOCH) {
        Ok(time) => i64::try_from(time.as_nanos()).context("file time exceeds supported range")?,
        Err(before) => -i64::try_from(before.duration().as_nanos())
            .context("file time exceeds supported range")?,
    };
    // Programs can keep a file's old time while changing it. The system's own
    // change time cannot be kept, so both together tell such an edit.
    #[cfg(unix)]
    let time = {
        use std::os::unix::fs::MetadataExt;
        let changed = meta
            .ctime()
            .wrapping_mul(1_000_000_000)
            .wrapping_add(meta.ctime_nsec());
        time.wrapping_mul(31).wrapping_add(changed)
    };
    Ok((time, meta.len()))
}

/// Changed within the last seconds, on a disk with coarse times.
fn roughly_now(meta: &fs::Metadata) -> bool {
    let Ok(time) = meta.modified() else {
        return false;
    };
    let coarse = time
        .duration_since(UNIX_EPOCH)
        .is_ok_and(|time| time.subsec_nanos() % 10_000_000 == 0);
    coarse
        && time
            .elapsed()
            .map_or(true, |age| age < Duration::from_secs(3))
}

pub(crate) fn file_mode(meta: &fs::Metadata) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Some(meta.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

pub fn now() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}

fn sql_size(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(column)?;
    u64::try_from(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })
}

/// The list of copies is gone but their contents are not. A new list does not
/// know them and the next clean-up would delete them, so move them aside.
fn keep_orphans(store: &Path) -> Result<()> {
    let blobs = store.join("blobs");
    reject_link(&blobs)?;
    if !blobs.is_dir() || fs::read_dir(&blobs)?.next().is_none() {
        return Ok(());
    }
    let aside = store.join(format!("blobs-kept-{}", now()?));
    fs::rename(&blobs, &aside)?;
    let message = format!(
        "the list of saved versions was missing, so a new one was started; the old contents are kept in {}",
        aside.display()
    );
    log_at(store, &message);
    eprintln!("paradox: {message}");
    Ok(())
}

impl LoopStore {
    /// Every mutating operation holds this advisory lock for its whole lifetime.
    pub fn open(repo: Repo) -> Result<Self> {
        let lock = Self::lock_file(&repo)?;
        fs2::FileExt::lock_exclusive(&lock)?;
        Self::from_lock(repo, lock)
    }

    fn lock_file(repo: &Repo) -> Result<File> {
        crate::migration::require_migrated(repo)?;
        directory(&repo.store)?;
        let lock_path = repo.store.join("lock");
        reject_link(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        Ok(lock)
    }

    /// Save hooks wait at most this deadline for the repository lock.
    pub fn try_open(repo: Repo, timeout: Duration) -> Result<Option<Self>> {
        let lock = Self::lock_file(&repo)?;
        let started = std::time::Instant::now();
        loop {
            match fs2::FileExt::try_lock_exclusive(&lock) {
                Ok(()) => return Self::from_lock(repo, lock).map(Some),
                Err(error)
                    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                {
                    if started.elapsed() >= timeout {
                        return Ok(None);
                    }
                    std::thread::sleep(
                        Duration::from_millis(1).min(timeout.saturating_sub(started.elapsed())),
                    );
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn from_lock(repo: Repo, lock: File) -> Result<Self> {
        let config = Config::load(&repo.store)?;
        config.sync_safety_flag(&repo.store)?;
        for file in ["index.sqlite3", "index.sqlite3-wal", "index.sqlite3-shm"] {
            reject_link(&repo.store.join(file))?;
        }
        let index_path = repo.store.join("index.sqlite3");
        let existing = match fs::metadata(&index_path) {
            Ok(meta) => meta.len() > 0,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(error).context("could not look at the list of saved versions");
            }
        };
        if !existing {
            keep_orphans(&repo.store)?;
        }
        let index = Connection::open(index_path)?;
        index.busy_timeout(Duration::from_secs(5))?;
        let application: i64 = index.query_row("PRAGMA application_id", [], |r| r.get(0))?;
        ensure!(
            !existing || application == 0x50584431,
            "index is not a recognized Paradox store"
        );
        if !existing {
            index.execute_batch("PRAGMA application_id=1347961905;")?;
        }
        index.execute_batch(SAFE)?;
        index.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_version(version INTEGER NOT NULL);",
        )?;
        let version: Option<i64> = index
            .query_row("SELECT version FROM schema_version", [], |r| r.get(0))
            .optional()?;
        match version {
            None => index.execute_batch("BEGIN IMMEDIATE;
                CREATE TABLE loops(id INTEGER PRIMARY KEY AUTOINCREMENT,worktree TEXT NOT NULL,path TEXT NOT NULL,
                    blob_hash TEXT NOT NULL,ts INTEGER NOT NULL,message TEXT NOT NULL,auto_label INTEGER NOT NULL,
                    head_sha TEXT NOT NULL,pinned INTEGER NOT NULL DEFAULT 0,size INTEGER NOT NULL,kind TEXT NOT NULL
                    CHECK(kind IN ('save','scan','safety')),deleted INTEGER NOT NULL DEFAULT 0,mode INTEGER);
                CREATE INDEX loops_path_ts ON loops(worktree,path,ts);
                CREATE INDEX loops_head ON loops(head_sha);
                CREATE INDEX loops_blob ON loops(blob_hash);
                CREATE TABLE operation_pins(id INTEGER PRIMARY KEY REFERENCES loops(id) ON DELETE CASCADE);
                CREATE TABLE stat_cache(worktree TEXT NOT NULL,path TEXT NOT NULL,mtime_ns INTEGER NOT NULL,
                    size INTEGER NOT NULL,last_hash TEXT NOT NULL,PRIMARY KEY(worktree,path));
                CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
                CREATE TABLE blobs(hash TEXT PRIMARY KEY,stored_size INTEGER NOT NULL);
                CREATE TABLE tracked_cache(worktree TEXT NOT NULL,path TEXT NOT NULL,fingerprint TEXT NOT NULL,PRIMARY KEY(worktree,path));
                INSERT INTO meta VALUES('blob_bytes','0');
                INSERT INTO schema_version VALUES(2); COMMIT;")?,
            Some(1) => index.execute_batch("BEGIN IMMEDIATE; ALTER TABLE loops ADD COLUMN deleted INTEGER NOT NULL DEFAULT 0; ALTER TABLE loops ADD COLUMN mode INTEGER; CREATE TABLE operation_pins(id INTEGER PRIMARY KEY REFERENCES loops(id) ON DELETE CASCADE); UPDATE schema_version SET version=2; COMMIT;")?,
            Some(2) => {}
            Some(3) => {}
            Some(v) => anyhow::bail!("unsupported loop store schema version {v}"),
        }
        if version != Some(3) {
            // Rebuild the CHECK constraint atomically; existing safety/deletion
            // history and operation-pin IDs survive the schema upgrade.
            index.execute_batch("PRAGMA foreign_keys=OFF;")?;
            let migration = index.execute_batch("BEGIN IMMEDIATE;
                CREATE TEMP TABLE paradox_sequence AS SELECT seq FROM sqlite_sequence WHERE name='loops';
                CREATE TABLE loops_v3(id INTEGER PRIMARY KEY AUTOINCREMENT,worktree TEXT NOT NULL,path TEXT NOT NULL,
                    blob_hash TEXT NOT NULL,ts INTEGER NOT NULL,message TEXT NOT NULL,auto_label INTEGER NOT NULL,
                    head_sha TEXT NOT NULL,pinned INTEGER NOT NULL DEFAULT 0,size INTEGER NOT NULL,kind TEXT NOT NULL
                    CHECK(kind IN ('save','scan','safety','deleted')),deleted INTEGER NOT NULL DEFAULT 0,mode INTEGER);
                INSERT INTO loops_v3 SELECT * FROM loops;
                DROP TABLE loops;
                ALTER TABLE loops_v3 RENAME TO loops;
                UPDATE sqlite_sequence SET seq=MAX(seq,COALESCE((SELECT seq FROM paradox_sequence),0)) WHERE name='loops';
                DROP TABLE paradox_sequence;
                UPDATE loops SET blob_hash='',size=0 WHERE deleted=1;
                CREATE INDEX loops_path_ts ON loops(worktree,path,ts);
                CREATE INDEX loops_head ON loops(head_sha);
                CREATE INDEX loops_blob ON loops(blob_hash);
                UPDATE schema_version SET version=3; COMMIT;");
            if migration.is_err() {
                let _ = index.execute_batch("ROLLBACK;");
            }
            index.execute_batch("PRAGMA foreign_keys=ON;")?;
            migration?;
        }
        // Other names a copy is known by, after its file was renamed.
        index.execute_batch(
            "CREATE TABLE IF NOT EXISTS loop_names(path TEXT NOT NULL,id INTEGER NOT NULL REFERENCES loops(id) ON DELETE CASCADE,at INTEGER NOT NULL,PRIMARY KEY(path,id)) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS loop_names_id ON loop_names(id);",
        )?;
        // Before this was noted down, files with changes that Git was told to
        // hide counted as unchanged. Look at them anew.
        if !index.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta WHERE key='hidden_changes')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            index.execute_batch("BEGIN IMMEDIATE; DELETE FROM stat_cache WHERE last_hash=''; DELETE FROM meta WHERE key LIKE 'tracked_scan/%'; INSERT INTO meta VALUES('hidden_changes','1'); COMMIT;")?;
        }
        // The exclusive repository lock proves any remaining operation leases
        // came from a terminated process. Permanent user pins are not in here.
        if index.query_row("SELECT EXISTS(SELECT 1 FROM operation_pins)", [], |row| {
            row.get::<_, bool>(0)
        })? {
            index.execute_batch("BEGIN IMMEDIATE; UPDATE loops SET pinned=0 WHERE id IN (SELECT id FROM operation_pins); DELETE FROM operation_pins; COMMIT;")?;
        }
        let denylist = config.denylist()?;
        let blobs = LocalStore::new(repo.store.join("blobs"), config.size_limit_bytes)?;
        let store = Self {
            repo,
            config,
            blobs,
            index,
            denylist,
            pending_stats: Vec::new(),
            checked_dirs: HashSet::new(),
            fresh: HashMap::new(),
            named: HashSet::new(),
            _lock: lock,
        };
        if let Err(error) = crate::moved::adopt(&store) {
            store.log(&format!("moved project: {error:#}"));
        }
        if let Err(error) = store.recover_writing_marker() {
            store.log(&format!("writing marker recovery: {error:#}"));
        }
        Ok(store)
    }

    pub(crate) fn denied(&self, path: &str) -> bool {
        self.repo.root.join(path).starts_with(&self.repo.common)
            || path
                .split('/')
                .any(|part| matches!(part, ".git" | ".paradox") || self.denylist.is_match(part))
            || self.denylist.is_match(path)
    }

    pub fn loops(&self, path: &str) -> Result<Vec<Loop>> {
        let mut statement = self.index.prepare("SELECT id,path,blob_hash,ts,message,auto_label,head_sha,pinned,size,kind,deleted,mode FROM loops WHERE worktree=?1 AND (path=?2 OR id IN (SELECT id FROM loop_names WHERE path=?2)) ORDER BY id DESC")?;
        Ok(statement
            .query_map(params![self.repo.worktree, path], |r| {
                Ok(Loop {
                    id: r.get(0)?,
                    path: path.to_owned(),
                    blob_hash: r.get(2)?,
                    ts: r.get(3)?,
                    message: r.get(4)?,
                    auto_label: r.get(5)?,
                    head_sha: r.get(6)?,
                    pinned: r.get(7)?,
                    size: sql_size(r, 8)?,
                    kind: r.get(9)?,
                    deleted: r.get(10)?,
                    mode: r.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    fn cache(&self, path: &str) -> Result<Option<(i64, u64, String)>> {
        Ok(self
            .index
            .prepare_cached(
                "SELECT mtime_ns,size,last_hash FROM stat_cache WHERE worktree=?1 AND path=?2",
            )?
            .query_row(params![self.repo.worktree, path], |r| {
                Ok((r.get(0)?, sql_size(r, 1)?, r.get(2)?))
            })
            .optional()?)
    }

    pub(crate) fn cache_write(&self, path: &str, state: (i64, u64), hash: &str) -> Result<()> {
        // USB sticks and older Mac disks note times so roughly that the next
        // save can look the same. Then remember a time that never fits, and the
        // file is read again.
        let mut state = state;
        if let Ok(meta) = fs::symlink_metadata(self.repo.root.join(path))
            && roughly_now(&meta)
        {
            state.0 ^= i64::MIN;
        }
        self.index.execute("INSERT INTO stat_cache VALUES(?1,?2,?3,?4,?5) ON CONFLICT(worktree,path) DO UPDATE SET mtime_ns=excluded.mtime_ns,size=excluded.size,last_hash=excluded.last_hash",
            params![self.repo.worktree,path,state.0,i64::try_from(state.1)?,hash])?;
        Ok(())
    }

    /// Explicit files are checked against Git using literal pathspecs; no tree scan.
    /// An empty selection scans only Git's tracked set, never new directories.
    pub fn capture(&mut self, inputs: &[std::path::PathBuf]) -> Result<CaptureReport> {
        self.named = inputs
            .iter()
            .filter_map(|input| self.repo.relative(input).ok())
            .collect();
        let result = self.capture_inner(inputs, None);
        self.named.clear();
        result
    }

    /// What Git calls changed, and files it was told not to look at.
    fn dirty(&self) -> Result<HashSet<String>> {
        let mut dirty = self.repo.dirty()?;
        dirty.extend(self.repo.hidden()?);
        Ok(dirty)
    }

    /// Say which of the files named by a person have no copy, and why. A silent
    /// success would make them, or their AI, believe the file is safe.
    pub fn not_kept(
        &self,
        inputs: &[std::path::PathBuf],
        report: &CaptureReport,
    ) -> Result<Vec<String>> {
        const SHOWN: usize = 5;
        let mut notes: Vec<_> = report
            .reasons
            .iter()
            .take(SHOWN)
            .map(|(path, reason)| format!("{path} was not saved: {reason}"))
            .collect();
        if report.reasons.len() > SHOWN {
            notes.push(format!(
                "{} more files were not saved",
                report.reasons.len() - SHOWN
            ));
        }
        // One folder stands for many files, so the numbers say nothing then.
        let folders = inputs.iter().any(|input| {
            let path = self.repo.root.join(&self.repo.prefix).join(input);
            path.is_dir()
        });
        if !folders && report.saved + report.unchanged >= inputs.len() {
            return Ok(notes);
        }
        let paths = inputs
            .iter()
            .map(|path| self.repo.relative(path))
            .collect::<Result<Vec<_>>>()?;
        let tracked = self.repo.tracked(&paths)?;
        for path in paths {
            if report.reasons.iter().any(|(failed, _)| *failed == path) {
                continue;
            }
            let path = if tracked.contains(&path) {
                path
            } else {
                self.repo.spelled(path, &tracked)?
            };
            let full = self.repo.root.join(&path);
            let meta = fs::symlink_metadata(&full).ok();
            let inner = Path::new(&path)
                .ancestors()
                .skip(1)
                .find(|folder| {
                    !folder.as_os_str().is_empty()
                        && self.repo.root.join(folder).join(".git").exists()
                })
                .map(Path::to_path_buf);
            if meta.as_ref().is_some_and(fs::Metadata::is_dir) {
                continue;
            }
            let reason = if self.denied(&path) {
                "its name looks like it holds passwords or keys".to_owned()
            } else if !tracked.contains(&path) {
                match meta {
                    None => "there is no such file".to_owned(),
                    Some(_) if inner.is_some() => format!(
                        "it belongs to the project inside {}; run Paradox in there",
                        inner.unwrap_or_default().display()
                    ),
                    Some(_) => format!("Git does not track it yet; run `paradox track {path}`"),
                }
            } else if let Some(meta) = meta {
                let start = File::open(&full).and_then(|file| {
                    let mut start = Vec::new();
                    file.take(8192).read_to_end(&mut start).map(|_| start)
                });
                if !meta.is_file() {
                    "it is a link, not a normal file".to_owned()
                } else if meta.len() > self.config.size_limit_bytes {
                    "it is larger than the size limit".to_owned()
                } else if start.is_ok_and(|start| start.contains(&0)) {
                    "it is not a text file".to_owned()
                } else if inputs.len() == 1 {
                    "it changed or could not be read just now; run this again".to_owned()
                } else {
                    continue;
                }
            } else {
                continue;
            };
            notes.push(format!("{path} was not saved: {reason}"));
        }
        Ok(notes)
    }

    /// Watch uses the ordinary locked capture path, including dedup and skips.
    pub fn capture_watch(
        &mut self,
        inputs: &[std::path::PathBuf],
        bulk: bool,
    ) -> Result<WatchCapture> {
        // The repository lock spans both reads and capture, so this range can
        // contain only rows inserted by this watcher call, never other agents.
        let before: i64 =
            self.index
                .query_row("SELECT COALESCE(MAX(id),0) FROM loops", [], |r| r.get(0))?;
        let result = self.capture_inner(inputs, bulk.then_some("bulk change"));
        let created: Vec<(i64, String)> = self
            .index
            .prepare("SELECT id,path FROM loops WHERE id>?1 AND worktree=?2 ORDER BY id")?
            .query_map(params![before, self.repo.worktree], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let report = match result {
            Ok(report) => report,
            Err(error) => {
                // Retain ownership even if a final checkpoint/GC failed after
                // some durable insertions; the running watcher must not lose
                // the ability to classify its own surviving rows.
                self.log(&format!("watch capture: {error:#}"));
                CaptureReport {
                    saved: created.len(),
                    missed: inputs
                        .iter()
                        .filter_map(|path| self.repo.relative(path).ok())
                        .collect(),
                    ..CaptureReport::default()
                }
            }
        };
        Ok(WatchCapture { report, created })
    }

    /// Which of these files differ from what was last seen of them.
    pub(crate) fn changed_unseen(&self, paths: &[&str]) -> Result<Vec<String>> {
        let mut changed = Vec::new();
        let mut unknown = Vec::new();
        let mut checked = HashSet::new();
        for &path in paths {
            if self.denied(path) {
                continue;
            }
            let Ok(meta) = self.repo.regular_file_cached(path, &mut checked) else {
                continue;
            };
            match (meta, self.cache(path)?) {
                (None, None) => {}
                (None, Some(_)) => changed.push(path.to_owned()),
                (Some(meta), Some(seen)) if (seen.0, seen.1) == stamp(&meta)? => {}
                (Some(_), Some(seen)) if !seen.2.is_empty() => {
                    changed.push(path.to_owned());
                }
                // An empty hash means: as in Git when last seen.
                (Some(meta), _) => unknown.push((path.to_owned(), stamp(&meta)?)),
            }
        }
        if !unknown.is_empty() {
            let dirty = self.dirty()?;
            self.index.execute_batch("BEGIN IMMEDIATE")?;
            for (path, state) in unknown {
                if dirty.contains(&path) {
                    changed.push(path);
                } else if let Err(error) = self.cache_write(&path, state, "") {
                    self.index.execute_batch("ROLLBACK")?;
                    return Err(error);
                }
            }
            self.index.execute_batch("COMMIT")?;
        }
        Ok(changed)
    }

    /// Classify only IDs proven to have been inserted by this watcher. Pins and
    /// rows from editor/agent captures are never deleted by bulk coalescing.
    pub(crate) fn classify_watch_bulk(
        &mut self,
        owned: &[(i64, String)],
        collapse: bool,
    ) -> Result<()> {
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            let mut latest: HashMap<&str, i64> = HashMap::new();
            for (id, path) in owned {
                if self.index.execute("UPDATE loops SET kind=CASE WHEN deleted=1 THEN 'deleted' ELSE 'scan' END,message='bulk change',auto_label=1 WHERE id=?1 AND worktree=?2 AND path=?3 AND pinned=0", params![id,self.repo.worktree,path])? != 0 {
                    latest.entry(path).and_modify(|last| *last=(*last).max(*id)).or_insert(*id);
                }
            }
            if collapse {
                for (id, path) in owned {
                    if latest.get(path.as_str()).is_some_and(|last| last != id) {
                        self.index.execute("DELETE FROM loops WHERE id=?1 AND worktree=?2 AND path=?3 AND pinned=0", params![id,self.repo.worktree,path])?;
                    }
                }
            }
            Ok(())
        })();
        match result {
            Ok(()) => self
                .index
                .execute_batch("COMMIT; PRAGMA wal_checkpoint(TRUNCATE);")?,
            Err(error) => {
                self.index.execute_batch("ROLLBACK")?;
                return Err(error);
            }
        }
        Ok(())
    }

    /// Many files at once wait for the disk once, at the checkpoint that ends
    /// the capture, instead of once for each file. After a power cut before
    /// that, their rows and what was last seen of them go back together, so the
    /// next look finds those files again.
    fn capture_inner(
        &mut self,
        inputs: &[std::path::PathBuf],
        message: Option<&str>,
    ) -> Result<CaptureReport> {
        let several = inputs.len() != 1;
        if several {
            self.index.execute_batch("PRAGMA synchronous=NORMAL;")?;
        }
        let result = self.capture_files(inputs, message);
        self.fresh.clear();
        if several {
            self.index.execute_batch("PRAGMA synchronous=FULL;")?;
        }
        let report = result?;
        if self.bytes()? > self.config.store_cap_bytes {
            self.gc()?;
        }
        Ok(report)
    }

    /// Writing a copy waits for the disk. Several at once share that wait. What
    /// fails here is simply done again, one by one, by the ordinary pass.
    fn write_ahead(&mut self, files: &[(String, fs::Metadata)]) {
        let fresh = std::sync::Mutex::new(HashMap::new());
        let next = std::sync::atomic::AtomicUsize::new(0);
        let (root, blobs, limit) = (&self.repo.root, &self.blobs, self.config.size_limit_bytes);
        std::thread::scope(|scope| {
            for _ in 0..files.len().min(8) {
                scope.spawn(|| {
                    while let Some((path, meta)) =
                        files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                    {
                        let mut bytes = Vec::new();
                        let read = File::open(root.join(path))
                            .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes));
                        if read.is_ok()
                            && bytes.len() as u64 == meta.len()
                            && !bytes.iter().take(8192).any(|byte| *byte == 0)
                        {
                            let hash = blake3::hash(&bytes).to_hex().to_string();
                            if let Ok(size) = blobs.write(&hash, &bytes, false)
                                && let Ok(mut fresh) = fresh.lock()
                            {
                                fresh.insert(hash, size);
                            }
                        }
                    }
                });
            }
        });
        // Only what is surely on the disk may be named in the list.
        match self.blobs.settle() {
            Ok(()) => self.fresh = fresh.into_inner().unwrap_or_default(),
            Err(error) => self.log(&format!(
                "waiting for the disk failed, saving one by one: {error:#}"
            )),
        }
    }

    fn capture_files(
        &mut self,
        inputs: &[std::path::PathBuf],
        message: Option<&str>,
    ) -> Result<CaptureReport> {
        let started = std::time::Instant::now();
        let profile = std::env::var_os("PARADOX_PROFILE_CAPTURE").is_some();
        self.checked_dirs.clear();
        let selected = inputs
            .iter()
            .map(|p| self.repo.relative(p))
            .collect::<Result<Vec<_>>>()?;
        let signature = self.repo.index_signature();
        let cached = !selected.is_empty()
            && signature.as_ref().is_some_and(|signature| {
                selected.iter().all(|path| {
                    self.index
                    .query_row(
                        "SELECT fingerprint=?3 FROM tracked_cache WHERE worktree=?1 AND path=?2",
                        params![self.repo.worktree, path, signature],
                        |r| r.get::<_, bool>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    == Some(true)
                })
            });
        let mut tracked: Vec<_> = if cached {
            selected.clone()
        } else {
            self.repo.tracked(&selected)?.into_iter().collect()
        };
        if !cached
            && !selected.is_empty()
            && let Some(signature) = signature
        {
            for path in &tracked {
                self.index.execute("INSERT INTO tracked_cache VALUES(?1,?2,?3) ON CONFLICT(worktree,path) DO UPDATE SET fingerprint=excluded.fingerprint",params![self.repo.worktree,path,signature])?;
            }
        }
        tracked.sort();
        if profile {
            eprintln!("capture profile: tracked {:?}", started.elapsed());
        }
        let all = inputs.is_empty();
        if !all && !cached {
            self.refresh_staged_renames()?;
        }
        // Only a stat-changed file without a prior captured hash needs Git's
        // dirty set to distinguish its HEAD baseline. Warm scans avoid a second
        // full filesystem walk by Git.
        let mut dirty = if all {
            let mut dirty = self.refresh_git_changes()?;
            if let Some(dirty) = &mut dirty {
                dirty.extend(self.repo.hidden()?);
            }
            dirty
        } else {
            None
        };
        let cache_map: Option<HashMap<String, (i64, u64, String)>> = if all {
            Some(
                self.index
                    .prepare(
                        "SELECT path,mtime_ns,size,last_hash FROM stat_cache WHERE worktree=?1",
                    )?
                    .query_map([&self.repo.worktree], |r| {
                        Ok((r.get(0)?, (r.get(1)?, sql_size(r, 2)?, r.get(3)?)))
                    })?
                    .collect::<rusqlite::Result<_>>()?,
            )
        } else {
            None
        };
        let metadata = if all {
            self.repo.scan_metadata(&tracked)?
        } else {
            tracked
                .iter()
                .map(|path| self.repo.regular_file_cached(path, &mut self.checked_dirs))
                .collect()
        };
        if profile {
            eprintln!("capture profile: metadata {:?}", started.elapsed());
        }
        let mut report = CaptureReport::default();
        // Files that Git leaves out of the folder on purpose are not deleted.
        let left_out = if metadata.iter().any(|meta| matches!(meta, Ok(None))) {
            self.repo.left_out()?
        } else {
            HashSet::new()
        };
        if tracked.len() > 1 {
            let mut changed = Vec::new();
            for (path, meta) in tracked.iter().zip(&metadata) {
                let Ok(Some(meta)) = meta else { continue };
                let seen = match &cache_map {
                    Some(map) => map.get(path).cloned(),
                    None => self.cache(path)?,
                };
                if meta.len() > self.config.size_limit_bytes
                    || self.denied(path)
                    || seen.as_ref().map(|seen| (seen.0, seen.1)) == Some(stamp(meta)?)
                {
                    continue;
                }
                if all && seen.is_none_or(|seen| seen.2.is_empty()) {
                    if dirty.is_none() {
                        dirty = Some(self.dirty()?);
                    }
                    if dirty.as_ref().is_some_and(|set| !set.contains(path)) {
                        continue;
                    }
                }
                changed.push((path.clone(), meta.clone()));
            }
            // Measured: on Windows a look at everything gains nothing from it.
            if changed.len() > 1 && !(all && cfg!(windows)) {
                self.write_ahead(&changed);
            }
        }
        for (path, meta) in tracked.into_iter().zip(metadata) {
            if matches!(meta, Ok(None)) && left_out.contains(&path) {
                report.unchanged += 1;
                continue;
            }
            let cache = match &cache_map {
                Some(map) => map.get(&path).cloned(),
                None => self.cache(&path)?,
            };
            match self.capture_one(
                &path,
                (
                    if all || message.is_some() {
                        "scan"
                    } else {
                        "save"
                    },
                    message,
                ),
                all,
                &mut dirty,
                cache,
                meta,
            ) {
                Ok((saved, hashed, skipped)) => {
                    report.saved += usize::from(saved);
                    report.hashed += usize::from(hashed);
                    report.skipped += usize::from(skipped);
                    if skipped {
                        report.left.push(path.clone());
                    }
                    report.unchanged += usize::from(!saved && !skipped);
                }
                Err(error) => {
                    self.log(&format!("capture {path}: {error:#}"));
                    report.skipped += 1;
                    report.reasons.push((path.clone(), format!("{error:#}")));
                    report.missed.push(path);
                }
            }
        }
        if !self.pending_stats.is_empty() {
            self.index.execute_batch("BEGIN IMMEDIATE")?;
            let pending = std::mem::take(&mut self.pending_stats);
            for (path, state) in pending {
                if let Err(error) = self.cache_write(&path, state, "") {
                    self.index.execute_batch("ROLLBACK")?;
                    return Err(error);
                }
            }
            self.index.execute_batch("COMMIT")?;
        }
        if profile {
            eprintln!("capture profile: files {:?}", started.elapsed());
        }
        // Bound the WAL after each short-lived command. Blob bytes are durable
        // before references are committed; orphan cleanup can always run later.
        let busy: i64 = self
            .index
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        if busy != 0 {
            // Somebody reads the list, so it stays in its journal for now.
            fs::OpenOptions::new()
                .write(true)
                .open(self.repo.store.join("index.sqlite3-wal"))?
                .sync_all()?;
        }
        if profile {
            eprintln!("capture profile: durable {:?}", started.elapsed());
        }
        Ok(report)
    }

    /// The newest copy: its contents, whether the file was gone, and whether a
    /// rewind put something else in its place right after.
    fn newest(&self, path: &str) -> Result<Option<(String, bool, bool)>> {
        Ok(self
            .index
            .query_row(
                "SELECT blob_hash,deleted,EXISTS(SELECT 1 FROM meta WHERE key='restored/'||loops.id) FROM loops WHERE worktree=?1 AND path=?2 ORDER BY +id DESC LIMIT 1",
                params![self.repo.worktree, path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?)
    }

    fn capture_one(
        &mut self,
        path: &str,
        kind: (&str, Option<&str>),
        all: bool,
        dirty: &mut Option<HashSet<String>>,
        cache: Option<(i64, u64, String)>,
        meta: Result<Option<fs::Metadata>>,
    ) -> Result<(bool, bool, bool)> {
        if self.denied(path) {
            return Ok((false, false, true));
        }
        let Some(meta) = meta? else {
            match fs::symlink_metadata(self.repo.root.join(path)) {
                Ok(_) => return Ok((false, false, true)), // Existing links/directories are skipped, not deletions.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            let latest = self.newest(path)?;
            if latest
                .as_ref()
                .is_some_and(|(_, deleted, replaced)| *deleted && !replaced)
            {
                return Ok((false, false, false));
            }
            if latest.is_none() {
                let tracked = self
                    .repo
                    .command(&[
                        "--literal-pathspecs",
                        "ls-files",
                        "--error-unmatch",
                        "--",
                        path,
                    ])
                    .output()?;
                if !tracked.status.success() {
                    return Ok((false, false, true));
                }
            }
            self.save_loop(NewLoop {
                path,
                bytes: &[],
                hash: "",
                state: None,
                kind: "deleted",
                message: "file deleted",
                auto_label: true,
                deleted: true,
                pinned: false,
                mode: None,
            })?;
            return Ok((true, false, false));
        };
        if meta.len() > self.config.size_limit_bytes {
            return Ok((false, false, true));
        }
        let state = stamp(&meta)?;
        // A file named on purpose is not skipped because Git called it unchanged:
        // Git can be told to hide changes.
        if cache
            .as_ref()
            .is_some_and(|c| (c.0, c.1) == state && !(c.2.is_empty() && self.named.contains(path)))
        {
            return Ok((false, false, false));
        }
        if all && cache.as_ref().is_none_or(|c| c.2.is_empty()) {
            if dirty.is_none() {
                *dirty = Some(self.dirty()?);
            }
            if dirty.as_ref().is_some_and(|set| !set.contains(path)) {
                self.pending_stats.push((path.into(), state));
                return Ok((false, false, false));
            }
        }
        let mut bytes = Vec::new();
        File::open(self.repo.root.join(path))?
            .take(self.config.size_limit_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > self.config.size_limit_bytes
            || bytes.iter().take(8192).any(|b| *b == 0)
        {
            return Ok((false, false, true));
        }
        let after = self
            .repo
            .regular_file(path)?
            .context("file changed type during capture")?;
        ensure!(
            stamp(&after)? == state && bytes.len() as u64 == state.1,
            "file changed during capture; next save will retry"
        );
        let hash = blake3::hash(&bytes).to_hex().to_string();
        let latest = self.newest(path)?;
        if latest
            .as_ref()
            .is_some_and(|(old, deleted, replaced)| !deleted && !replaced && old == &hash)
            && self.blobs.get(&hash).is_ok()
        {
            self.cache_write(path, state, &hash)?;
            return Ok((false, true, false));
        }
        let previous = match latest {
            // Only for the label. A damaged copy must not stop later saves.
            Some((old, false, _)) => self.blobs.get(&old).unwrap_or_default(),
            _ => Vec::new(),
        };
        let (message, auto_label) = match kind.1 {
            Some(message) => (message.to_string(), true),
            None => crate::message::label(Path::new(path), &bytes, &previous),
        };
        self.save_loop(NewLoop {
            path,
            bytes: &bytes,
            hash: &hash,
            state: Some(state),
            kind: kind.0,
            message: &message,
            auto_label,
            deleted: false,
            pinned: false,
            mode: file_mode(&after),
        })?;
        Ok((true, true, false))
    }

    /// The only blob/reference insertion path, shared by saves and safety loops.
    pub(crate) fn save_loop(&mut self, input: NewLoop<'_>) -> Result<i64> {
        let NewLoop {
            path,
            bytes,
            hash,
            state,
            kind,
            message,
            auto_label,
            deleted,
            pinned,
            mode,
        } = input;
        let hash = if deleted { "" } else { hash };
        let stored_size = if deleted {
            0
        } else {
            // Just written and flushed by this very capture, under the same lock.
            i64::try_from(match self.fresh.get(hash) {
                Some(size) => *size,
                None => self.blobs.put(hash, bytes)?,
            })?
        };
        crate::fault("after_blob");
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<(i64, Vec<String>)> {
            if !deleted
                && self.index.execute(
                    "INSERT OR IGNORE INTO blobs VALUES(?1,?2)",
                    params![hash, stored_size],
                )? > 0
            {
                self.index.execute(
                    "UPDATE meta SET value=CAST(value AS INTEGER)+?1 WHERE key='blob_bytes'",
                    [stored_size],
                )?;
            }
            self.index.execute("INSERT INTO loops(worktree,path,blob_hash,ts,message,auto_label,head_sha,pinned,size,kind,deleted,mode) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![self.repo.worktree,path,hash,now()?,message,auto_label,self.repo.head,pinned,i64::try_from(bytes.len())?,kind,deleted,mode])?;
            let id = self.index.last_insert_rowid();
            if pinned {
                self.index
                    .execute("INSERT INTO operation_pins VALUES(?1)", [id])?;
            }
            crate::fault("after_index_insert");
            if let Some(state) = state {
                self.cache_write(path, state, hash)?;
            } else {
                self.index.execute(
                    "DELETE FROM stat_cache WHERE worktree=?1 AND path=?2",
                    params![self.repo.worktree, path],
                )?;
            }
            let deleted = self.evict()?;
            ensure!(
                self.index.query_row(
                    "SELECT EXISTS(SELECT 1 FROM loops WHERE id=?1)",
                    [id],
                    |r| r.get::<_, bool>(0)
                )?,
                "store cap cannot retain this loop; pinned loops were preserved"
            );
            Ok((id, deleted))
        })();
        match result {
            Ok((id, deleted)) => {
                let compact = !deleted.is_empty();
                self.index.execute_batch("COMMIT")?;
                crate::fault("after_gc_commit");
                if compact {
                    // On the disk before any file goes, even within a group.
                    self.index
                        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
                }
                for hash in deleted {
                    self.fresh.remove(&hash);
                    self.blobs.delete(&hash)?;
                }
                if compact {
                    self.index.execute_batch("VACUUM;")?;
                }
                Ok(id)
            }
            Err(error) => {
                self.index.execute_batch("ROLLBACK")?;
                // This reference was never committed. Remove only unreferenced data.
                if !self.index.query_row(
                    "SELECT EXISTS(SELECT 1 FROM blobs WHERE hash=?1)",
                    [hash],
                    |r| r.get::<_, bool>(0),
                )? {
                    self.fresh.remove(hash);
                    self.blobs.delete(hash)?;
                }
                Err(error)
            }
        }
    }

    fn metadata_bytes(&self) -> Result<u64> {
        Ok(self.index_bytes()? + self.side_file_bytes()?)
    }

    fn index_bytes(&self) -> Result<u64> {
        // WAL is short-lived and truncated on successful command completion.
        let pages: u64 = self
            .index
            .query_row("PRAGMA page_count", [], |r| sql_size(r, 0))?;
        let free: u64 = self
            .index
            .query_row("PRAGMA freelist_count", [], |r| sql_size(r, 0))?;
        let page_size: u64 = self
            .index
            .query_row("PRAGMA page_size", [], |r| sql_size(r, 0))?;
        Ok(pages.saturating_sub(free) * page_size)
    }

    fn side_file_bytes(&self) -> Result<u64> {
        let other: u64 = [
            "index.sqlite3-shm",
            "lock",
            "log",
            "config.toml",
            "tracked.toml",
        ]
        .iter()
        .filter_map(|p| fs::metadata(self.repo.store.join(p)).ok())
        .map(|m| m.len())
        .sum();
        let pending: u64 = fs::read_dir(self.repo.store.join("pending"))
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .filter_map(|entry| entry.metadata().ok())
            .map(|meta| meta.len().max(4096))
            .sum();
        let mut markers = 0;
        for entry in fs::read_dir(&self.repo.store)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if ((name.starts_with("writing-") && name.ends_with(".toml"))
                || (name.starts_with("setup-") && name.ends_with(".json"))
                || matches!(
                    name.as_ref(),
                    "watch.json" | "watch.stop" | "safety_enabled"
                ))
                && entry.file_type()?.is_file()
            {
                markers += entry.metadata()?.len().max(4096);
            }
        }
        Ok(other + markers + pending + 8192)
    }

    pub fn bytes(&self) -> Result<u64> {
        let blobs: u64 = self.index.query_row(
            "SELECT CAST(value AS INTEGER) FROM meta WHERE key='blob_bytes'",
            [],
            |r| sql_size(r, 0),
        )?;
        Ok(blobs + self.metadata_bytes()?)
    }

    fn evict(&self) -> Result<Vec<String>> {
        let mut garbage = Vec::new();
        if self.bytes()? <= self.config.store_cap_bytes {
            return Ok(garbage);
        }
        let target = (self.config.store_cap_bytes as u128 * 9 / 10) as u64;
        // One ordered list, one look at the other files: a full store holds
        // tens of thousands of copies and everybody waits for this.
        let side_files = self.side_file_bytes()?;
        let mut oldest = self
            .index
            .prepare(
                "SELECT id,blob_hash FROM loops WHERE pinned=0 AND id NOT IN (SELECT MAX(id) FROM loops GROUP BY worktree,path) ORDER BY id IN (SELECT MAX(id) FROM loops WHERE deleted=0 GROUP BY worktree,path),id",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(i64, String)>>>()?
            .into_iter();
        let used = |store: &Self| -> Result<u64> {
            let blobs: u64 = store.index.query_row(
                "SELECT CAST(value AS INTEGER) FROM meta WHERE key='blob_bytes'",
                [],
                |r| sql_size(r, 0),
            )?;
            Ok(blobs + store.index_bytes()? + side_files)
        };
        while used(self)? > target {
            let Some((id, hash)) = oldest.next() else {
                self.log("Storage cap cannot be met without removing pinned or newest per-file loops; retained those loops");
                eprintln!(
                    "paradox: storage cap exceeded; pinned and newest per-file loops were retained"
                );
                break;
            };
            self.index.execute("DELETE FROM loops WHERE id=?1", [id])?;
            if !hash.is_empty()
                && !self.index.query_row(
                    "SELECT EXISTS(SELECT 1 FROM loops WHERE blob_hash=?1)",
                    [&hash],
                    |r| r.get::<_, bool>(0),
                )?
            {
                let removed: i64 = self.index.query_row(
                    "SELECT stored_size FROM blobs WHERE hash=?1",
                    [&hash],
                    |r| r.get(0),
                )?;
                self.index
                    .execute("DELETE FROM blobs WHERE hash=?1", [&hash])?;
                self.index.execute(
                    "UPDATE meta SET value=CAST(value AS INTEGER)-?1 WHERE key='blob_bytes'",
                    [removed],
                )?;
                garbage.push(hash);
            }
            crate::fault("during_gc");
        }
        Ok(garbage)
    }

    /// Commit reference deletion before removing files; crashes leave only orphans.
    pub fn gc(&mut self) -> Result<()> {
        // These are disposable accelerators, not history. Reclaim them before
        // evicting content when metadata itself is putting pressure on the cap.
        if self.bytes()? > self.config.store_cap_bytes
            && !self
                .index
                .query_row("SELECT EXISTS(SELECT 1 FROM operation_pins)", [], |row| {
                    row.get::<_, bool>(0)
                })?
        {
            self.index.execute_batch("DELETE FROM stat_cache; DELETE FROM tracked_cache; PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        }
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        // Bulk classification can remove only loop references while keeping
        // orphan blobs conservatively charged. Reclaim those references here;
        // the durable commit still precedes orphan-file cleanup below.
        let garbage = match (|| -> Result<Vec<String>> {
            self.index.execute(
                "DELETE FROM blobs WHERE hash NOT IN (SELECT blob_hash FROM loops)",
                [],
            )?;
            self.index.execute("UPDATE meta SET value=(SELECT COALESCE(SUM(stored_size),0) FROM blobs) WHERE key='blob_bytes'", [])?;
            self.index.execute(
                "DELETE FROM meta WHERE key LIKE 'restored/%' AND CAST(substr(key,10) AS INTEGER) NOT IN (SELECT id FROM loops)",
                [],
            )?;
            self.evict()
        })() {
            Ok(g) => g,
            Err(e) => {
                self.index.execute_batch("ROLLBACK")?;
                return Err(e);
            }
        };
        self.index.execute_batch("COMMIT")?;
        crate::fault("after_gc_commit");
        for hash in garbage {
            self.blobs.delete(&hash)?;
        }
        let referenced: HashSet<String> = self
            .index
            .prepare("SELECT hash FROM blobs")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for prefix in fs::read_dir(&self.blobs.root)? {
            let prefix = prefix?;
            if !prefix.file_type()?.is_dir() {
                continue;
            }
            for entry in fs::read_dir(prefix.path())? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let hash = format!("{}{}", prefix.file_name().to_string_lossy(), name);
                if name.starts_with(".pending-")
                    || (hash.len() == 64 && !referenced.contains(&hash))
                {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        for entry in fs::read_dir(&self.repo.store)? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry.file_name().to_string_lossy().starts_with(".pending-")
            {
                fs::remove_file(entry.path())?;
            }
        }
        self.index.execute_batch(
            "PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);",
        )?;
        Ok(())
    }

    pub fn log(&self, message: &str) {
        log_at(&self.repo.store, message);
    }
}

/// The list is on the disk before anything relies on it. On macOS only
/// `fullfsync` waits for the drive itself; elsewhere it changes nothing.
pub(crate) const SAFE: &str = "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
    PRAGMA fullfsync=ON; PRAGMA checkpoint_fullfsync=ON; PRAGMA foreign_keys=ON;";

/// A commit goes on when no copies could be made before it, but not silently.
/// That another command is busy for a moment is no news.
pub fn tell_unkept(root: &Path, error: &anyhow::Error) {
    log_at(root, &format!("fallback scan: {error:#}"));
    if !format!("{error:#}").contains("is busy") {
        eprintln!("paradox: no copies could be kept before this commit: {error:#}");
    }
}

pub fn log_at(root: &Path, message: &str) {
    // Store opening may have failed because this directory is a link. Logging
    // that failure must not follow it and write outside the repository.
    if !fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
    {
        return;
    }
    let path = root.join("log");
    if reject_link(&path).is_err() {
        return;
    }
    if fs::metadata(&path).is_ok_and(|m| m.len() > 4096) {
        let _ = fs::write(&path, b"");
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let message = crate::address::hide_passwords(message);
        let message: String = message.chars().take(1024).collect();
        let _ = writeln!(file, "{} {message}", now().unwrap_or_default());
    }
}

#[cfg(test)]
mod watch_bulk_tests {
    use super::*;
    use std::process::Command;

    fn git(root: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("absent-global"))
            .env("GIT_AUTHOR_NAME", "Paradox Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Paradox Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn watch_save(store: &mut LoopStore, bytes: &[u8]) -> i64 {
        let path = store.repo.root.join("a.ts");
        fs::write(&path, bytes).unwrap();
        let capture = store.capture_watch(&[path], false).unwrap();
        assert_eq!(capture.created.len(), 1);
        assert_eq!(capture.report.saved, 1);
        capture.created[0].0
    }

    #[test]
    fn bulk_classification_preserves_pins_and_other_writers_then_gc_reclaims_only_orphans() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        git(root, &["init", "-q", "--initial-branch=main"]);
        git(root, &["config", "core.hooksPath", "no-hooks"]);
        git(root, &["config", "core.autocrlf", "false"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("a.ts"), "base\n").unwrap();
        git(root, &["add", "a.ts"]);
        git(root, &["commit", "-qm", "base"]);
        let repo = Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap();
        let mut store = LoopStore::open(repo).unwrap();
        let pinned = watch_save(&mut store, b"//> pinned watcher\npinned state\n");
        store.pin_loop(pinned, true).unwrap();
        let old = watch_save(&mut store, b"//> old watcher\nold\n");
        let old_hash = store.loops("a.ts").unwrap()[0].blob_hash.clone();
        fs::write(
            root.join("a.ts"),
            "//> independent editor\nindependent editor state\n",
        )
        .unwrap();
        assert_eq!(store.capture(&[root.join("a.ts")]).unwrap().saved, 1);
        let editor = store.loops("a.ts").unwrap()[0].clone();
        let latest_bytes = b"//> newest watcher\nlatest state must survive bulk collapse\n";
        let latest = watch_save(&mut store, latest_bytes);
        let owned = vec![
            (pinned, "a.ts".into()),
            (old, "a.ts".into()),
            (latest, "a.ts".into()),
        ];
        store.classify_watch_bulk(&owned, false).unwrap();
        let promoted = store.loops("a.ts").unwrap();
        for id in [old, latest] {
            let row = promoted.iter().find(|row| row.id == id).unwrap();
            assert_eq!((&*row.kind, &*row.message), ("scan", "bulk change"));
        }
        store.classify_watch_bulk(&owned, true).unwrap();
        let retained = store.loops("a.ts").unwrap();
        assert_eq!(retained.len(), 3);
        assert!(!retained.iter().any(|row| row.id == old));
        let pin = retained.iter().find(|row| row.id == pinned).unwrap();
        assert!(pin.pinned);
        assert_eq!((&*pin.kind, &*pin.message), ("save", "pinned watcher"));
        let untouched = retained.iter().find(|row| row.id == editor.id).unwrap();
        assert_eq!(
            (&untouched.kind, &untouched.message, &untouched.blob_hash),
            (&editor.kind, &editor.message, &editor.blob_hash)
        );
        let newest = retained.iter().find(|row| row.id == latest).unwrap();
        assert_eq!(store.blobs.get(&newest.blob_hash).unwrap(), latest_bytes);
        assert!(store.blobs.exists(&old_hash).unwrap());
        store.gc().unwrap();
        assert!(!store.blobs.exists(&old_hash).unwrap());
        assert_eq!(
            store
                .index
                .query_row(
                    "SELECT COUNT(*) FROM blobs WHERE hash NOT IN (SELECT blob_hash FROM loops)",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .index
                .query_row(
                    "SELECT COUNT(*) FROM loops WHERE blob_hash NOT IN (SELECT hash FROM blobs)",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .index
                .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        for row in store.loops("a.ts").unwrap() {
            assert!(store.blobs.exists(&row.blob_hash).unwrap());
        }
    }
}
