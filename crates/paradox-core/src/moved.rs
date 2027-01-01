//! Saved copies belong to a folder's path. Follow the folder when it is renamed,
//! moved or copied, so its earlier copies do not seem to vanish.
use crate::{blob::atomic_write, store::LoopStore};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use std::{fs, path::Path};

/// Another worktree can stand at the old place after a move. Only one with the
/// same Git folder is the original of a copy.
fn uses_git_dir(root: &Path, git_dir: &Path) -> bool {
    let Ok(text) = fs::read_to_string(root.join(".git")) else {
        return false;
    };
    let Some(path) = text.trim_end().strip_prefix("gitdir: ") else {
        return false;
    };
    match (fs::canonicalize(root.join(path)), fs::canonicalize(git_dir)) {
        (Ok(theirs), Ok(ours)) => theirs == ours,
        _ => false,
    }
}

/// Copies are kept by folder. If a folder was moved away and this is a new one
/// at its old place, put the copies aside until Paradox runs in the moved one.
fn put_aside(store: &LoopStore, key: &str) -> Result<()> {
    let repo = &store.repo;
    let others: Vec<String> = store
        .index
        .prepare("SELECT key FROM meta WHERE key LIKE 'place/%' AND key<>?1 AND value=?2")?
        .query_map(params![key, repo.worktree], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for other in others {
        let place = other.trim_start_matches("place/");
        // A removed one has no folder any more and will not come back.
        if repo.common.join(place).is_dir() {
            let waiting = blake3::hash(format!("moved from {other} {}", repo.worktree).as_bytes())
                .to_hex()
                .to_string();
            hand_over(store, Some(&repo.worktree), &waiting, &other)?;
        }
    }
    Ok(())
}

pub(crate) fn adopt(store: &LoopStore) -> Result<()> {
    let repo = &store.repo;
    // Only an ordinary checkout is known by its Git folder. With a separate
    // work tree given by hand, one Git folder can serve several places.
    if !repo.root.join(".git").exists() {
        return Ok(());
    }
    let place = repo.git_dir.strip_prefix(&repo.common).map_or_else(
        |_| repo.git_dir.to_string_lossy().into_owned(),
        |path| path.to_string_lossy().replace('\\', "/"),
    );
    let key = format!("place/{place}");
    let previous: Option<String> = store
        .index
        .query_row("SELECT value FROM meta WHERE key=?1", [&key], |row| {
            row.get(0)
        })
        .optional()?;
    // Git reuses the folder of a removed worktree for a new one with the same
    // name. It deletes our note in there first, so a new one has none.
    let note = (!place.is_empty()).then(|| repo.git_dir.join("paradox-place"));
    let here = repo.root.to_string_lossy().into_owned();
    let mut previous = previous;
    if let Some(note) = &note {
        crate::blob::reject_link(note)?;
        match fs::read_to_string(note) {
            // A copied worktree. The original still works with its own copies.
            Ok(old)
                if old != here
                    && uses_git_dir(Path::new(&old), &repo.git_dir)
                    && previous.as_deref() != Some(repo.worktree.as_str()) =>
            {
                return Ok(());
            }
            Ok(old) if old == here => {}
            known => {
                if known.is_err() && previous.as_deref() != Some(repo.worktree.as_str()) {
                    previous = None;
                }
                fs::write(note, &here)?;
            }
        }
    }
    if previous.as_deref() == Some(repo.worktree.as_str()) {
        return Ok(());
    }
    put_aside(store, &key)?;
    hand_over(store, previous.as_deref(), &repo.worktree, &key)
}

fn hand_over(store: &LoopStore, previous: Option<&str>, new: &str, key: &str) -> Result<()> {
    let repo = &store.repo;
    if let Some(old) = previous {
        // The files first: repeating them after a crash is harmless.
        for name in ["setup-hooks.json", "tracked.toml"] {
            let path = repo.store.join(name);
            crate::blob::reject_link(&path)?;
            if let Ok(text) = fs::read_to_string(&path)
                && text.contains(old)
                && !text.contains(new)
            {
                atomic_write(&path, text.replace(old, new).as_bytes())?;
            }
        }
        // A rewind that was interrupted before the move.
        let writing = |id: &str| repo.store.join(format!("writing-{id}.toml"));
        if let Ok(text) = fs::read_to_string(writing(old)) {
            atomic_write(&writing(new), text.replace(old, new).as_bytes())?;
            fs::remove_file(writing(old))?;
        }
        let setup = |id: &str| repo.store.join(format!("setup-{id}.json"));
        if setup(old).is_file() && !setup(new).exists() {
            fs::rename(setup(old), setup(new))?;
        }
    }
    store.index.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> Result<()> {
        if let Some(old) = previous {
            store.index.execute(
                "UPDATE loops SET worktree=?1 WHERE worktree=?2",
                params![new, old],
            )?;
            for table in ["stat_cache", "tracked_cache"] {
                store.index.execute(
                    &format!("DELETE FROM {table} WHERE worktree IN (?1,?2)"),
                    params![new, old],
                )?;
            }
            for id in [old, new] {
                store.index.execute(
                    "DELETE FROM meta WHERE key IN (?1,?2)",
                    params![format!("rename_index/{id}"), format!("tracked_scan/{id}")],
                )?;
            }
        }
        store.index.execute(
            "INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, new],
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(store.index.execute_batch("COMMIT")?),
        Err(error) => {
            store.index.execute_batch("ROLLBACK")?;
            Err(error)
        }
    }
}
