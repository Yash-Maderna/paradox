//! Contended save handoff. Markers contain paths, never file contents.
use crate::{
    blob::{atomic_write, reject_link},
    repo::Repo,
    store::LoopStore,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const LARGEST: usize = 65_536;
/// A waiting save that fails is tried again at each later use. It is given up
/// after both so many tries and so long a time.
const TRIES: u32 = 20;
const PATIENCE_MS: i64 = 10 * 60 * 1000;
static NEXT: AtomicU64 = AtomicU64::new(0);
fn unique() -> String {
    format!(
        "{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}
#[derive(Serialize, Deserialize)]
struct Pending {
    root: PathBuf,
    git_dir: PathBuf,
    files: Vec<PathBuf>,
    #[serde(default)]
    tries: u32,
    /// When it first failed.
    #[serde(default)]
    since: Option<i64>,
}

pub fn enqueue(repo: &Repo, files: &[PathBuf]) -> Result<()> {
    let mut selected = Vec::new();
    for file in files {
        let path = if file.is_absolute() {
            file.clone()
        } else {
            repo.root.join(&repo.prefix).join(file)
        };
        selected.push(PathBuf::from(repo.relative(&path)?));
    }
    let pending = repo.store.join("pending");
    // atomic_write creates and validates its parent; avoid doing it twice in
    // every simultaneous publisher.
    let mut marker = Pending {
        root: repo.root.clone(),
        git_dir: repo.git_dir.clone(),
        files: selected,
        tries: 0,
        since: None,
    };
    let mut bytes = serde_json::to_vec(&marker)?;
    if bytes.len() > LARGEST {
        // No names at all mean every file of the project.
        marker.files.clear();
        bytes = serde_json::to_vec(&marker)?;
    }
    atomic_write(&pending.join(format!("{}.json", unique())), &bytes)?;
    Ok(())
}
fn available(store: &Path) -> Result<bool> {
    let pending = store.join("pending");
    reject_link(&pending)?;
    if !pending.is_dir() {
        return Ok(false);
    }
    Ok(fs::read_dir(pending)?.any(|entry| {
        entry.is_ok_and(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry.path().extension().is_some_and(|ext| ext == "json")
        })
    }))
}
fn drain(store: &mut LoopStore) -> Result<bool> {
    if !available(&store.repo.store)? {
        return Ok(false);
    }
    let pending = store.repo.store.join("pending");
    let mut groups =
        std::collections::BTreeMap::<(PathBuf, PathBuf, u32), (Vec<PathBuf>, Option<i64>)>::new();
    let mut claimed = Vec::new();
    for entry in fs::read_dir(&pending)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || entry.path().extension().is_none_or(|ext| ext != "json")
        {
            continue;
        }
        let target = pending.join(format!("processing-{}.json", unique()));
        match fs::rename(entry.path(), &target) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let parsed = (|| -> Result<Pending> {
            ensure!(
                fs::metadata(&target)?.len() <= LARGEST as u64,
                "pending path marker is too large"
            );
            Ok(serde_json::from_slice(&fs::read(&target)?)?)
        })();
        match parsed {
            Ok(marker) => {
                // Apart by number of tries: a file that always fails must not
                // use up the patience for a new one.
                let (files, since) = groups
                    .entry((marker.root, marker.git_dir, marker.tries))
                    .or_default();
                *since = (*since).into_iter().chain(marker.since).min();
                // Empty means a requested tracked-set scan; never narrow it later.
                if marker.files.is_empty() {
                    files.clear();
                    files.push(PathBuf::new());
                } else if !files.iter().any(|file| file.as_os_str().is_empty()) {
                    files.extend(marker.files);
                }
            }
            Err(error) => store.log(&format!("invalid pending marker: {error:#}")),
        }
        claimed.push(target);
    }
    let original = store.repo.clone();
    for ((root, git_dir, tries), (mut files, since)) in groups {
        let wanted = files.clone();
        let result = (|| -> Result<Vec<PathBuf>> {
            let mut repo = Repo::discover(&[
                "-C".into(),
                root.as_os_str().to_owned(),
                format!("--git-dir={}", git_dir.display()).into(),
                format!("--work-tree={}", root.display()).into(),
            ])?;
            ensure!(
                repo.store == original.store,
                "pending marker points outside the shared store"
            );
            // A commit hook is told which index to use. That one can belong to
            // another worktree, or hold only the files of this one commit.
            repo.own_index = true;
            for file in &files {
                if !file.as_os_str().is_empty() {
                    ensure!(
                        !file.is_absolute()
                            && repo.relative(&repo.root.join(file))? == file.to_string_lossy(),
                        "invalid pending path"
                    );
                }
            }
            if files.iter().any(|file| file.as_os_str().is_empty()) {
                files.clear();
            }
            files.sort();
            files.dedup();
            store.repo = repo;
            let report = store.capture(&files)?;
            Ok(report.missed.into_iter().map(PathBuf::from).collect())
        })();
        let left = match result {
            Ok(missed) => missed,
            Err(error) => {
                store.log(&format!("pending capture: {error:#}"));
                wanted
            }
        };
        // What could not be saved waits for the next use of the store. A
        // folder that is gone has nothing left to save.
        let now = crate::store::now()?;
        let since = since.unwrap_or(now);
        let patient = tries < TRIES || now.saturating_sub(since) < PATIENCE_MS;
        if !left.is_empty() && patient && root.exists() {
            let mut later = Pending {
                root,
                git_dir,
                files: if left.iter().any(|file| file.as_os_str().is_empty()) {
                    Vec::new()
                } else {
                    left
                },
                tries: tries + 1,
                since: Some(since),
            };
            let mut bytes = serde_json::to_vec(&later)?;
            if bytes.len() > LARGEST {
                later.files.clear();
                bytes = serde_json::to_vec(&later)?;
            }
            atomic_write(&pending.join(format!("{}.later", unique())), &bytes)?;
        }
    }
    store.repo = original;
    for path in &claimed {
        fs::remove_file(path)?;
    }
    #[cfg(unix)]
    fs::File::open(&pending)?.sync_all()?;
    Ok(!claimed.is_empty())
}

/// Saves that failed earlier get another try, once for each use of the store.
fn wake(store: &Path) -> Result<()> {
    let pending = store.join("pending");
    reject_link(&pending)?;
    if !pending.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(pending)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "later") {
            fs::rename(&path, path.with_extension("json"))?;
        }
    }
    Ok(())
}

pub(crate) fn finish(store: &mut LoopStore) {
    let result = (|| -> Result<()> {
        wake(&store.repo.store)?;
        loop {
            while drain(store)? {}
            // SQLite may delete its WAL/SHM files while its last connection
            // closes. Finish that work while still owning the store lock;
            // otherwise a Windows successor can see pending-delete files and
            // fail to open the store with AccessDenied.
            let index =
                std::mem::replace(&mut store.index, rusqlite::Connection::open_in_memory()?);
            index.close().map_err(|(_, error)| error)?;
            fs2::FileExt::unlock(&store._lock)?;
            // A writer publishes before its final nonblocking lock attempt.
            // Check again AFTER unlocking to close the empty-queue/release race.
            if !available(&store.repo.store)? {
                return Ok(());
            }
            match fs2::FileExt::try_lock_exclusive(&store._lock) {
                Ok(()) => {
                    for name in ["index.sqlite3", "index.sqlite3-wal", "index.sqlite3-shm"] {
                        reject_link(&store.repo.store.join(name))?;
                    }
                    let index = rusqlite::Connection::open(store.repo.store.join("index.sqlite3"))?;
                    index.busy_timeout(std::time::Duration::from_secs(5))?;
                    index.execute_batch(
                        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
                    )?;
                    store.index = index;
                }
                Err(error)
                    if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() =>
                {
                    return Ok(());
                } // The successor owns draining.
                Err(error) => return Err(error.into()),
            }
        }
    })();
    if let Err(error) = result {
        store.log(&format!("pending handoff: {error:#}"));
        let _ = fs2::FileExt::unlock(&store._lock);
    }
}
