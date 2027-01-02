//! Saved versions for the browser: list, compare, go back, keep, and an honest
//! answer to "are my saves being kept?". Reads never save anything themselves.
use crate::{
    history::Version,
    repo::Repo,
    store::{LoopStore, stamp},
    ui_git::ActionError,
};
use anyhow::{Context, Result, ensure};
use chrono::{Local, NaiveTime, TimeZone};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

const FILE_LIMIT: usize = 500;
const VERSION_LIMIT: usize = 200;
/// A save hook or the watcher needs a moment before a change counts as missed.
const GRACE_MS: u128 = 15_000;

fn open(repo: Repo) -> Result<LoopStore> {
    LoopStore::try_open(repo.refreshed_head()?, Duration::from_millis(1500))?.ok_or_else(|| {
        ActionError {
            code: "operation_busy",
            message: "Paradox is busy saving; try again in a moment".into(),
            commands: vec![],
        }
        .into()
    })
}

fn path(repo: &Repo, path: &str) -> Result<String> {
    let normalized = repo.relative(&repo.root.join(path))?;
    ensure!(
        normalized == path,
        "path must be relative to the repository root"
    );
    Ok(normalized)
}

/// The page may name only an exact saved version or the last commit.
fn version(store: &LoopStore, path: &str, selector: &str) -> Result<Version> {
    ensure!(
        selector == "HEAD"
            || !selector.is_empty() && selector.bytes().all(|byte| byte.is_ascii_digit()),
        "choose a saved version"
    );
    store.resolve(path, selector)
}

fn binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|byte| *byte == 0)
}

/// Changed tracked files whose current contents were never saved. Files that
/// Paradox skips on purpose are not counted as missed.
pub fn missed(store: &LoopStore) -> Result<usize> {
    let mut count = 0;
    for path in store.repo.dirty()? {
        if store.denied(&path) {
            continue;
        }
        let Ok(Some(meta)) = store.repo.regular_file(&path) else {
            continue;
        };
        let state = stamp(&meta)?;
        let settled = meta
            .modified()?
            .elapsed()
            .is_ok_and(|age| age.as_millis() >= GRACE_MS);
        if meta.len() > store.config.size_limit_bytes || !settled {
            continue;
        }
        let known: Option<(i64, i64, String)> = store
            .index
            .query_row(
                "SELECT mtime_ns,size,last_hash FROM stat_cache WHERE worktree=?1 AND path=?2",
                params![store.repo.worktree, path],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if known.is_some_and(|(time, size, hash)| {
            !hash.is_empty() && time == state.0 && u64::try_from(size).is_ok_and(|s| s == state.1)
        }) {
            continue;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(store.repo.root.join(&path))?
            .take(store.config.size_limit_bytes)
            .read_to_end(&mut bytes)?;
        if binary(&bytes) {
            continue;
        }
        let latest: Option<String> = store
            .index
            .query_row(
                "SELECT blob_hash FROM loops WHERE worktree=?1 AND path=?2 ORDER BY +id DESC LIMIT 1",
                params![store.repo.worktree, path],
                |row| row.get(0),
            )
            .optional()?;
        if latest.as_deref() != Some(blake3::hash(&bytes).to_hex().as_str()) {
            count += 1;
        }
    }
    Ok(count)
}

fn midnight() -> i64 {
    Local
        .from_local_datetime(&Local::now().date_naive().and_time(NaiveTime::MIN))
        .earliest()
        .map_or(0, |time| time.timestamp_millis())
}

/// Files with saved versions, newest first, and whether saves are being kept.
pub fn overview(repo: Repo) -> Result<Value> {
    if !repo.store.join("index.sqlite3").is_file() {
        // Looking at the page must not set Paradox up in this project.
        return Ok(json!({
            "protection": {"state": "off", "missed": 0, "uncovered": 0, "last_saved": null, "today": 0},
            "files": [], "commands": []
        }));
    }
    let session = crate::watch::status(&repo)?.filter(|state| state.covers(&repo));
    let watching = session.is_some();
    // Folders the system refused to watch: saves in them may go unnoticed.
    let uncovered = session.map_or(0, |state| state.uncovered);
    let store = open(repo)?;
    let installed = store
        .repo
        .store
        .join(format!("setup-{}.json", store.repo.worktree))
        .is_file();
    let missed = missed(&store)?;
    let (last_saved, today): (Option<i64>, i64) = store.index.query_row(
        "SELECT MAX(ts),COALESCE(SUM(ts>=?2),0) FROM loops WHERE worktree=?1 AND deleted=0",
        params![store.repo.worktree, midnight()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let state = if missed > 0 {
        "missed"
    } else if watching {
        "watching"
    } else if installed {
        "hooks"
    } else {
        "off"
    };
    let files = store
        .index
        .prepare(
            "SELECT path,COUNT(*),MAX(ts) FROM loops WHERE worktree=?1 GROUP BY path ORDER BY MAX(ts) DESC,path LIMIT ?2",
        )?
        .query_map(
            params![store.repo.worktree, i64::try_from(FILE_LIMIT)?],
            |row| {
                Ok(json!({
                    "path": row.get::<_, String>(0)?,
                    "versions": row.get::<_, i64>(1)?,
                    "last_saved": row.get::<_, i64>(2)?
                }))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({
        "protection": {"state": state, "missed": missed, "uncovered": uncovered, "last_saved": last_saved, "today": today},
        "files": files, "commands": []
    }))
}

fn commits(repo: &Repo, path: &str) -> Result<Vec<Value>> {
    if repo.head.is_empty() {
        return Ok(Vec::new());
    }
    let output = repo.git(&[
        "--literal-pathspecs",
        "log",
        "--no-show-signature",
        "--no-notes",
        "--no-decorate",
        "--no-color",
        "--max-count=50",
        "-z",
        "--format=%H%x00%ct%x00%s",
        "HEAD",
        "--",
        path,
    ])?;
    let mut fields: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
    if fields.last().is_some_and(|last| last.is_empty()) {
        fields.pop();
    }
    ensure!(
        fields.len().is_multiple_of(3),
        "invalid Git history records"
    );
    fields
        .as_chunks::<3>()
        .0
        .iter()
        .map(|row| {
            Ok(json!({
                "sha": std::str::from_utf8(row[0])?,
                "time": std::str::from_utf8(row[1])?
                    .trim()
                    .parse::<i64>()?
                    .saturating_mul(1000),
                "subject": String::from_utf8_lossy(row[2])
            }))
        })
        .collect()
}

/// One file's saved versions, newest first, with the commits around them.
pub fn versions(repo: Repo, name: &str) -> Result<Value> {
    let store = open(repo)?;
    let path = path(&store.repo, name)?;
    let current = store
        .resolve(&path, "working")
        .and_then(|working| {
            let bytes = store.version_bytes(&path, &working)?;
            Ok((working.deleted, blake3::hash(&bytes).to_hex().to_string()))
        })
        .ok();
    let loops = store.listed(&path)?;
    let total = loops.len();
    let rows: Vec<_> = loops
        .into_iter()
        .take(VERSION_LIMIT)
        .map(|row| {
            let same = current.as_ref().is_some_and(|(deleted, hash)| {
                *deleted == row.deleted && (row.deleted || *hash == row.blob_hash)
            });
            json!({
                "id": row.id, "time": row.ts, "message": row.message, "kind": row.kind,
                "pinned": row.pinned, "deleted": row.deleted, "current": same
            })
        })
        .collect();
    let committed = store
        .head_version(&path)
        .is_ok_and(|version| !version.deleted);
    Ok(json!({
        "path": path, "versions": rows, "total": total, "committed": committed,
        "commits": commits(&store.repo, &path)?, "commands": []
    }))
}

/// A saved version beside the file as it is now, or beside another version.
pub fn compare(repo: Repo, name: &str, left: &str, right: Option<&str>) -> Result<Value> {
    let store = open(repo)?;
    let path = path(&store.repo, name)?;
    let old = version(&store, &path, left)?;
    let new = match right {
        Some(selector) => version(&store, &path, selector)?,
        None => store.resolve(&path, "working")?,
    };
    let old_bytes = store.version_bytes(&path, &old)?;
    let new_bytes = store.version_bytes(&path, &new)?;
    let binary = binary(&old_bytes) || binary(&new_bytes);
    let show = |bytes: &[u8]| {
        if binary {
            String::new()
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        }
    };
    Ok(json!({
        "path": path, "old_text": show(&old_bytes), "new_text": show(&new_bytes),
        "old_present": !old.deleted, "new_present": !new.deleted, "binary": binary,
        "identical": old.deleted == new.deleted && old_bytes == new_bytes, "commands": []
    }))
}

#[derive(Deserialize)]
pub struct RewindRequest {
    pub path: String,
    pub version: String,
}

/// The same operation as `paradox rewind`; the current file is saved first.
pub fn rewind(repo: Repo, request: &RewindRequest) -> Result<Value> {
    let mut store = open(repo)?;
    let path = path(&store.repo, &request.path)?;
    version(&store, &path, &request.version)?;
    let absolute = store.repo.root.join(&path);
    let undo = store.rewind_file(&absolute, &request.version)?;
    Ok(json!({"path": path, "undo": undo, "commands": []}))
}

#[derive(Deserialize)]
pub struct KeepRequest {
    pub path: String,
    pub id: i64,
    pub keep: bool,
}

pub fn keep(repo: Repo, request: &KeepRequest) -> Result<Value> {
    let store = open(repo)?;
    let path = path(&store.repo, &request.path)?;
    version(&store, &path, &request.id.to_string())?;
    store.pin_loop(request.id, request.keep)?;
    Ok(json!({"changed": true, "commands": []}))
}

/// Save what was missed, then start the ordinary session watcher. It is only
/// ever started by the person's own click and keeps its usual idle stop.
pub fn protect(repo: Repo, executable: &std::path::Path) -> Result<Value> {
    let repo = repo.refreshed_head()?;
    {
        // The first store in a project may take longer than a normal read.
        let mut store = LoopStore::open(repo.clone())?;
        store.capture(&[])?;
    }
    let session = crate::watch::status(&repo)?;
    if let Some(other) = session.as_ref().filter(|state| !state.covers(&repo)) {
        anyhow::bail!(
            "Paradox is already watching another worktree of this repository: {}. Stop it there first",
            other.root.display()
        );
    }
    if session.is_none() {
        let mut command = std::process::Command::new(executable);
        command
            .arg("-C")
            .arg(&repo.root)
            .args(["watch", "--background"])
            .stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let output = command.output().context("could not start saving")?;
        ensure!(
            output.status.success(),
            "Paradox could not start saving: {}",
            String::from_utf8_lossy(&output.stderr)
                .chars()
                .take(400)
                .collect::<String>()
                .trim()
        );
    }
    overview(repo)
}
