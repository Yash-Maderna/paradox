use anyhow::{Result, ensure};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;

use crate::blob::{atomic_write, reject_link};
use crate::repo::Repo;
use crate::store::LoopStore;

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct TrackedPaths {
    worktrees: BTreeMap<String, Vec<String>>,
}

impl Repo {
    fn track_list(&self) -> Result<TrackedPaths> {
        reject_link(&self.store)?;
        let path = self.store.join("tracked.toml");
        reject_link(&path)?;
        match fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(TrackedPaths::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn extra_tracked(&self) -> Result<HashSet<String>> {
        let paths = self
            .track_list()?
            .worktrees
            .remove(&self.worktree)
            .unwrap_or_default();
        // Treat the list as untrusted input, including after a manual edit.
        for path in &paths {
            ensure!(
                self.relative(&self.root.join(path))? == *path,
                "invalid tracked-list path"
            );
        }
        Ok(paths.into_iter().collect())
    }
}

impl LoopStore {
    /// A rename that was undone, or that the current branch does not have: the
    /// copies belong to the name that exists now.
    fn follow_undone_renames(&self) -> Result<()> {
        let pairs: Vec<(String, String)> = self
            .index
            .prepare(
                "SELECT l.path,n.path FROM loops l JOIN loop_names n ON n.id=l.id WHERE l.worktree=?1 AND n.path<>l.path GROUP BY l.path,n.path ORDER BY MAX(n.at) DESC",
            )?
            .query_map([&self.repo.worktree], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if pairs.is_empty() {
            return Ok(());
        }
        let asked: HashSet<String> = pairs
            .iter()
            .flat_map(|(now, other)| [now.clone(), other.clone()])
            .collect();
        let present = self.repo.tracked(&asked.into_iter().collect::<Vec<_>>())?;
        let back: Vec<_> = pairs
            .into_iter()
            .filter(|(now, other)| !present.contains(now) && present.contains(other))
            .collect();
        self.move_copies(&back, true)
    }

    /// A rename can be committed by plain Git before Paradox looks. Compare the
    /// last commit seen here with the current one.
    fn follow_committed_renames(&self) -> Result<()> {
        if self.repo.head.is_empty() {
            return Ok(());
        }
        let key = format!("seen_head/{}", self.repo.worktree);
        let seen: Option<String> = self
            .index
            .query_row("SELECT value FROM meta WHERE key=?1", [&key], |row| {
                row.get(0)
            })
            .optional()?;
        if seen.as_deref() == Some(self.repo.head.as_str()) {
            return Ok(());
        }
        if let Some(seen) = &seen {
            match self.repo.committed_renames(seen) {
                Ok(renames) => {
                    let names: Vec<_> = renames
                        .iter()
                        .flat_map(|(old, new)| [old.clone(), new.clone()])
                        .collect();
                    if !names.is_empty() {
                        let present = self.repo.tracked(&names)?;
                        let moved: Vec<_> = renames
                            .into_iter()
                            .filter(|(old, new)| !present.contains(old) && present.contains(new))
                            .collect();
                        self.move_copies(&moved, false)?;
                    }
                }
                Err(error) => self.log(&format!("committed rename detection skipped: {error:#}")),
            }
        }
        self.index.execute(
            "INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![key, self.repo.head],
        )?;
        Ok(())
    }

    fn apply_git_renames(&self, renames: &[(String, String)]) -> Result<()> {
        let mut all = renames.to_vec();
        // Git compares with the last commit: after a second rename it names the
        // first and the newest name, but the copies are under the one between.
        for (old, new) in renames {
            let between: Vec<String> = self
                .index
                .prepare("SELECT DISTINCT l.path FROM loops l JOIN loop_names n ON n.id=l.id WHERE l.worktree=?1 AND n.path=?2 AND l.path NOT IN (?2,?3)")?
                .query_map([&self.repo.worktree, old, new], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if between.is_empty() {
                continue;
            }
            let present = self.repo.tracked(&between)?;
            all.extend(
                between
                    .into_iter()
                    .filter(|name| {
                        !present.contains(name)
                            && fs::symlink_metadata(self.repo.root.join(name)).is_err()
                    })
                    .map(|name| (name, new.clone())),
            );
        }
        self.move_copies(&all, false)
    }

    /// Every copy remembers the names it had, so it is found under all of them,
    /// even if Git took two different files for a rename. Going `back`, a copy
    /// returns only to a name it had; one made under the newer name follows.
    fn move_copies(&self, renames: &[(String, String)], back: bool) -> Result<()> {
        if renames.is_empty() {
            return Ok(());
        }
        // A new file under the old name has copies of its own.
        let registered = self.repo.extra_tracked()?;
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            for (old, new) in renames {
                ensure!(
                    self.repo.relative(&self.repo.root.join(old))? == *old
                        && self.repo.relative(&self.repo.root.join(new))? == *new,
                    "invalid Git rename paths"
                );
                if self.denied(old)
                    || self.denied(new)
                    || old == new
                    || !back && registered.contains(old)
                {
                    continue;
                }
                let chosen = if back {
                    " AND (id IN (SELECT id FROM loop_names WHERE path=?3) OR id NOT IN (SELECT id FROM loop_names))"
                } else {
                    " AND ?3<>''"
                };
                self.index.execute(
                    &format!("INSERT OR REPLACE INTO loop_names SELECT path,id,?4 FROM loops WHERE worktree=?1 AND path=?2{chosen}"),
                    rusqlite::params![self.repo.worktree, old, new, crate::store::now()?],
                )?;
                // Those copies now carry the old name too, so look for both.
                let chosen = if back {
                    " AND (id IN (SELECT id FROM loop_names WHERE path=?3) OR id NOT IN (SELECT id FROM loop_names WHERE path<>?2))"
                } else {
                    ""
                };
                self.index.execute(
                    &format!("UPDATE loops SET path=?3 WHERE worktree=?1 AND path=?2{chosen}"),
                    rusqlite::params![self.repo.worktree, old, new],
                )?;
                self.index.execute(
                    "DELETE FROM stat_cache WHERE worktree=?1 AND path IN (?2,?3)",
                    rusqlite::params![self.repo.worktree, old, new],
                )?;
                self.index.execute(
                    "DELETE FROM tracked_cache WHERE worktree=?1 AND path=?2",
                    rusqlite::params![self.repo.worktree, old],
                )?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.index.execute_batch("COMMIT")?,
            Err(error) => {
                self.index.execute_batch("ROLLBACK")?;
                return Err(error);
            }
        }
        Ok(())
    }

    pub(crate) fn refresh_staged_renames(&self) -> Result<()> {
        let key = format!("rename_index/{}", self.repo.worktree);
        let signature = self.repo.index_signature();
        if let Some(signature) = &signature {
            let previous =
                self.index
                    .query_row("SELECT value FROM meta WHERE key=?1", [&key], |row| {
                        row.get::<_, String>(0)
                    });
            if previous.is_ok_and(|previous| previous == *signature) {
                return Ok(());
            }
        }
        match self.repo.staged_renames() {
            Ok(renames) => self.apply_git_renames(&renames)?,
            Err(error) => self.log(&format!("staged rename detection skipped: {error:#}")),
        }
        self.follow_committed_renames()?;
        self.follow_undone_renames()?;
        if let Some(signature) = self.repo.index_signature() {
            self.index.execute("INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![key, signature])?;
        }
        Ok(())
    }

    pub fn refresh_git_changes(&mut self) -> Result<Option<HashSet<String>>> {
        let key = format!("tracked_scan/{}", self.repo.worktree);
        let signature = self.repo.index_signature();
        let previous = self
            .index
            .query_row("SELECT value FROM meta WHERE key=?1", [&key], |row| {
                row.get::<_, String>(0)
            });
        if let (Some(signature), Ok(previous)) = (&signature, previous)
            && *signature == previous
        {
            return Ok(None);
        }
        let changes = self.repo.changes()?;
        self.apply_git_renames(&changes.renames)?;
        self.follow_committed_renames()?;
        self.follow_undone_renames()?;
        if let Some(signature) = self.repo.index_signature() {
            self.index.execute("INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![key, signature])?;
            self.index.execute("INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", rusqlite::params![format!("rename_index/{}", self.repo.worktree), signature])?;
        }
        Ok(Some(changes.dirty))
    }

    /// Why named files are not watched over after `track`.
    pub fn not_added(&self, inputs: &[PathBuf]) -> Result<Vec<String>> {
        let mut notes = Vec::new();
        for input in inputs {
            let Ok(path) = self.repo.relative(input) else {
                continue;
            };
            let full = self.repo.root.join(&path);
            let why = match fs::symlink_metadata(&full) {
                Ok(meta) if meta.is_dir() => continue,
                _ if self
                    .repo
                    .tracked(std::slice::from_ref(&path))?
                    .contains(&path) =>
                {
                    continue;
                }
                Err(_) => "there is no such file",
                Ok(meta) if !meta.is_file() => "it is a link, not a normal file",
                Ok(_) if self.denied(&path) => "its name looks like it holds passwords or keys",
                Ok(_) if self.repo.git(&["check-ignore", "-q", "--", &path]).is_ok() => {
                    "a .gitignore rule leaves it out"
                }
                Ok(_) => "Git does not list it as a new file here",
            };
            notes.push(format!("{path} was not added: {why}"));
        }
        Ok(notes)
    }

    pub fn track_paths(&mut self, inputs: &[PathBuf], remove: bool) -> Result<usize> {
        ensure!(!inputs.is_empty(), "provide at least one path");
        let selected = inputs
            .iter()
            .map(|path| {
                if path == &self.repo.root
                    || (path.as_os_str() == "." && self.repo.prefix.as_os_str().is_empty())
                {
                    Ok(".".to_string())
                } else {
                    self.repo.relative(path)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let mut list = self.repo.track_list()?;
        let mut paths: HashSet<String> = list
            .worktrees
            .remove(&self.repo.worktree)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let before = paths.len();
        if remove {
            paths.retain(|path| {
                !selected.iter().any(|input| {
                    input == "." || path == input || path.starts_with(&format!("{input}/"))
                })
            });
        } else {
            // Git enumerates only explicitly selected paths and honors ignore
            // rules. New directories elsewhere in the tree are never walked.
            let mut args = vec![
                "--literal-pathspecs",
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
            ];
            args.extend(selected.iter().map(String::as_str));
            let out = self.repo.git(&args)?;
            for path in out.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
                let path = std::str::from_utf8(path)?;
                if !self.denied(path) && self.repo.regular_file(path)?.is_some() {
                    paths.insert(path.into());
                }
            }
        }
        let changed = paths.len().abs_diff(before);
        let mut paths: Vec<_> = paths.into_iter().collect();
        paths.sort();
        list.worktrees.insert(self.repo.worktree.clone(), paths);
        let bytes = toml::to_string(&list)?;
        let path = self.repo.store.join("tracked.toml");
        let old_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        ensure!(
            self.bytes()?
                .saturating_sub(old_size)
                .saturating_add(bytes.len() as u64 + 4096)
                <= self.config.store_cap_bytes,
            "tracked list would exceed the store cap"
        );
        atomic_write(&path, bytes.as_bytes())?;
        self.index.execute(
            "DELETE FROM tracked_cache WHERE worktree=?1",
            [&self.repo.worktree],
        )?;
        Ok(changed)
    }
}
