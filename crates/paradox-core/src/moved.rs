//! Saved copies belong to a folder's path. Follow the folder when it is renamed,
//! moved or copied, so its earlier copies do not seem to vanish.
use crate::{blob::atomic_write, store::LoopStore};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use std::fs;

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
    if previous.as_deref() == Some(repo.worktree.as_str()) {
        return Ok(());
    }
    if let Some(old) = &previous {
        // The files first: repeating them after a crash is harmless.
        for name in ["setup-hooks.json", "tracked.toml"] {
            let path = repo.store.join(name);
            crate::blob::reject_link(&path)?;
            if let Ok(text) = fs::read_to_string(&path)
                && text.contains(old.as_str())
                && !text.contains(repo.worktree.as_str())
            {
                atomic_write(&path, text.replace(old.as_str(), &repo.worktree).as_bytes())?;
            }
        }
        let setup = |id: &str| repo.store.join(format!("setup-{id}.json"));
        if setup(old).is_file() && !setup(&repo.worktree).exists() {
            fs::rename(setup(old), setup(&repo.worktree))?;
        }
    }
    store.index.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> Result<()> {
        if let Some(old) = &previous {
            store.index.execute(
                "UPDATE loops SET worktree=?1 WHERE worktree=?2",
                params![repo.worktree, old],
            )?;
            for table in ["stat_cache", "tracked_cache"] {
                store.index.execute(
                    &format!("DELETE FROM {table} WHERE worktree IN (?1,?2)"),
                    params![repo.worktree, old],
                )?;
            }
            for id in [old, &repo.worktree] {
                store.index.execute(
                    "DELETE FROM meta WHERE key IN (?1,?2)",
                    params![format!("rename_index/{id}"), format!("tracked_scan/{id}")],
                )?;
            }
        }
        if let Some(old) = &previous {
            store.index.execute(
                "UPDATE OR REPLACE meta SET key='alias/'||?1||substr(key,?3) WHERE substr(key,1,?3-1)='alias/'||?2",
                params![repo.worktree, old, i64::try_from(7 + old.len())?],
            )?;
        }
        store.index.execute(
            "INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, repo.worktree],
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
