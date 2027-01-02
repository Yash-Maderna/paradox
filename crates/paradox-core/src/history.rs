use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, Local, NaiveTime, TimeZone, Utc};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::blob::{BlobStore, atomic_write, reject_link, remove_expected, replace_expected};
use crate::store::{Loop, LoopStore, NewLoop, file_mode, now, stamp};

#[derive(Clone, Debug)]
enum Source {
    Loop(String),
    Git(String),
    Working,
    Absent,
}

#[derive(Clone, Debug)]
pub struct Version {
    path: String,
    source: Source,
    pub id: Option<i64>,
    pub ts: i64,
    pub label: String,
    pub deleted: bool,
    mode: Option<u32>,
}

impl Version {
    pub fn mode(&self) -> Option<u32> {
        self.mode
    }
    fn from_loop(record: Loop) -> Self {
        Self {
            path: record.path,
            source: Source::Loop(record.blob_hash),
            id: Some(record.id),
            ts: record.ts,
            label: format!("version {}", record.id),
            deleted: record.deleted,
            mode: record.mode,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RewindPlan {
    pub path: String,
    pub version: Version,
}

#[derive(Default)]
pub struct RewindPreview {
    pub plans: Vec<RewindPlan>,
    pub skipped: Vec<(String, String)>,
}

struct Working {
    bytes: Vec<u8>,
    state: Option<(i64, u64)>,
    mode: Option<u32>,
    deleted: bool,
}

#[derive(Deserialize, Serialize)]
struct WritingMarker {
    worktree: String,
    pid: u32,
    path: String,
    expected_hash: String,
    deleted: bool,
    started_ms: i64,
    /// The half-written file beside the real one, if the program was killed.
    #[serde(default)]
    temp: String,
    /// The safety copy made before, and what was put in its place.
    #[serde(default)]
    restored: Option<(i64, String)>,
}

pub fn absolute_time(ts: i64) -> String {
    // Local, as `rewind --at` takes it.
    DateTime::<Utc>::from_timestamp_millis(ts)
        .map(|value| {
            let value = value.with_timezone(&Local);
            value.format("%Y-%m-%d %H:%M:%S").to_string()
        })
        .unwrap_or_else(|| format!("{ts} ms Unix"))
}

/// How long ago, for a column that is headed so.
pub fn age(ts: i64) -> String {
    let seconds = (Utc::now().timestamp_millis().saturating_sub(ts) / 1000).max(0);
    match seconds {
        0..60 => format!("{seconds} sec"),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h", seconds / 3600),
        86400..172_800 => "1 day".into(),
        _ => format!("{} days", seconds / 86400),
    }
}

/// Most recent local occurrence of HH:MM. Ambiguous/nonexistent DST times fail.
pub fn clock_time(value: &str) -> Result<i64> {
    ensure!(
        value.len() == 5 && value.as_bytes()[2] == b':',
        "use HH:MM in local time"
    );
    let time = NaiveTime::parse_from_str(value, "%H:%M").context("invalid HH:MM")?;
    let current = Local::now();
    let mut date = current.date_naive();
    let mut target = Local
        .from_local_datetime(&date.and_time(time))
        .single()
        .context("ambiguous or nonexistent local time; choose a version number instead")?;
    if target > current {
        date = date.pred_opt().context("date out of range")?;
        target = Local
            .from_local_datetime(&date.and_time(time))
            .single()
            .context("ambiguous or nonexistent local time; choose a version number instead")?;
    }
    Ok(target.timestamp_millis())
}

fn relative_target(value: &str) -> Result<Option<i64>> {
    let Some((unit, digits)) = value
        .chars()
        .next_back()
        .map(|last| (last, &value[..value.len() - last.len_utf8()]))
    else {
        return Ok(None);
    };
    let multiplier: i64 = match unit {
        's' => 1000,
        'm' => 60000,
        'h' => 3600000,
        'd' => 86400000,
        _ => return Ok(None),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(None);
    }
    let amount = digits
        .parse::<i64>()
        .context("relative time is too large")?;
    let age = amount
        .checked_mul(multiplier)
        .context("relative time is too large")?;
    Ok(Some(
        now()?
            .checked_sub(age)
            .context("relative time is out of range")?,
    ))
}

impl LoopStore {
    fn marker_path(&self) -> PathBuf {
        self.repo
            .store
            .join(format!("writing-{}.toml", self.repo.worktree))
    }

    pub(crate) fn remove_writing_marker(&self) -> Result<()> {
        let path = self.marker_path();
        reject_link(&path)?;
        match fs::remove_file(path) {
            Ok(()) => {
                #[cfg(unix)]
                File::open(&self.repo.store)?.sync_all()?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn recover_writing_marker(&self) -> Result<()> {
        let path = self.marker_path();
        reject_link(&path)?;
        if let Ok(meta) = fs::metadata(&path) {
            ensure!(meta.len() <= 65536, "writing marker exceeds its size limit");
        }
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let marker: WritingMarker = toml::from_str(&text)?;
        if marker.worktree != self.repo.worktree {
            return Ok(());
        }
        ensure!(
            !self.denied(&marker.path)
                && marker.expected_hash.len() == 64
                && marker
                    .expected_hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit()),
            "invalid writing marker"
        );
        let result = (|| -> Result<()> {
            let exists = self.valid_target(&marker.path)?;
            self.remove_leftover(&marker)?;
            if marker.deleted {
                if !exists {
                    self.note_restored(&marker.restored)?;
                    self.index.execute(
                        "DELETE FROM stat_cache WHERE worktree=?1 AND path=?2",
                        params![self.repo.worktree, marker.path],
                    )?;
                }
                return Ok(());
            }
            if !exists {
                return Ok(());
            }
            let meta = self
                .repo
                .regular_file(&marker.path)?
                .context("file changed type")?;
            let state = stamp(&meta)?;
            let cached: Option<(i64, i64, String)> = self
                .index
                .query_row(
                    "SELECT mtime_ns,size,last_hash FROM stat_cache WHERE worktree=?1 AND path=?2",
                    params![self.repo.worktree, marker.path],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            if cached.is_some_and(|(mtime, size, hash)| {
                mtime == state.0
                    && size >= 0
                    && size as u64 == state.1
                    && hash == marker.expected_hash
            }) {
                self.note_restored(&marker.restored)?;
                return Ok(());
            }
            let current = self.read_working(&marker.path)?;
            if !current.deleted
                && blake3::hash(&current.bytes).to_hex().as_str() == marker.expected_hash
            {
                self.cache_write(
                    &marker.path,
                    current.state.context("missing file state")?,
                    &marker.expected_hash,
                )?;
                self.note_restored(&marker.restored)?;
            }
            Ok(())
        })();
        // A marker is a one-shot recovery record. Keeping it indefinitely would
        // wrongly suppress a later external edit back to the same bytes.
        self.remove_writing_marker()?;
        result
    }

    fn note_restored(&self, restored: &Option<(i64, String)>) -> Result<()> {
        if let Some((id, version)) = restored {
            self.index.execute(
                "INSERT INTO meta VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![format!("restored/{id}"), version],
            )?;
        }
        Ok(())
    }

    fn remove_leftover(&self, marker: &WritingMarker) -> Result<()> {
        if !marker.temp.starts_with(".pending-") || marker.temp.contains(['/', '\\']) {
            return Ok(());
        }
        let target = self.repo.root.join(&marker.path);
        let leftover = target.with_file_name(&marker.temp);
        if !fs::symlink_metadata(&leftover).is_ok_and(|meta| meta.is_file()) {
            return Ok(());
        }
        let hash = |path: &Path| {
            fs::read(path)
                .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
                .unwrap_or_default()
        };
        // After the swap it holds what was in the file before. Keep that if it
        // is a save made at that very moment, which has no copy yet.
        let swapped = if marker.deleted {
            !target.exists()
        } else {
            hash(&target) == marker.expected_hash
        };
        let old = hash(&leftover);
        if swapped && old != marker.expected_hash {
            let known: bool = self.index.query_row(
                "SELECT EXISTS(SELECT 1 FROM blobs WHERE hash=?1)",
                [&old],
                |row| row.get(0),
            )?;
            if !known {
                self.log(&format!(
                    "an interrupted rewind left a newer version in {}",
                    leftover.display()
                ));
                return Ok(());
            }
        }
        fs::remove_file(leftover)?;
        Ok(())
    }

    fn commit_time(&self, commit: &str) -> Result<i64> {
        let output = self.repo.git(&[
            "show",
            "-s",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--format=%ct",
            commit,
        ])?;
        let seconds = std::str::from_utf8(&output.stdout)?.trim().parse::<i64>()?;
        seconds
            .checked_mul(1000)
            .context("commit time is out of range")
    }

    fn known_rewind_path(&self, path: &str, version: &Version) -> Result<bool> {
        if version.id.is_some() || matches!(version.source, Source::Git(_)) {
            return Ok(true);
        }
        if self.index.query_row(
            "SELECT EXISTS(SELECT 1 FROM loops WHERE worktree=?1 AND (path=?2 OR id IN (SELECT id FROM loop_names WHERE path=?2)))",
            params![self.repo.worktree, path],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(true);
        }
        if self.repo.tracked(&[path.to_owned()])?.contains(path) {
            return Ok(true);
        }
        if version.label == "HEAD" || self.repo.head.is_empty() {
            return Ok(false);
        }
        Ok(!self.head_version(path)?.deleted)
    }

    fn git_version(&self, path: &str, commit: &str, ts: i64, label: &str) -> Result<Version> {
        if commit.is_empty() {
            return Ok(Version {
                path: path.into(),
                source: Source::Absent,
                id: None,
                ts,
                label: label.into(),
                deleted: true,
                mode: None,
            });
        }
        let mut lookup = path.to_owned();
        let mut output =
            self.repo
                .git(&["--literal-pathspecs", "ls-tree", "-z", commit, "--", path])?;
        if output.stdout.is_empty() {
            let previous = self.repo.previous_path(path, commit)?;
            if previous != path {
                lookup = previous;
                output = self.repo.git(&[
                    "--literal-pathspecs",
                    "ls-tree",
                    "-z",
                    commit,
                    "--",
                    &lookup,
                ])?;
            }
        }
        let entry = output
            .stdout
            .split(|byte| *byte == 0)
            .find(|entry| !entry.is_empty());
        let Some(entry) = entry else {
            return Ok(Version {
                path: path.into(),
                source: Source::Absent,
                id: None,
                ts,
                label: label.into(),
                deleted: true,
                mode: None,
            });
        };
        let tab = entry
            .iter()
            .position(|byte| *byte == b'\t')
            .context("invalid Git tree record")?;
        ensure!(
            &entry[tab + 1..] == lookup.as_bytes(),
            "Git returned a different file"
        );
        let fields: Vec<_> = std::str::from_utf8(&entry[..tab])?.split(' ').collect();
        ensure!(
            fields.len() == 3 && fields[1] == "blob" && matches!(fields[0], "100644" | "100755"),
            "only regular files can be compared or rewound"
        );
        ensure!(
            matches!(fields[2].len(), 40 | 64)
                && fields[2].bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid Git object ID"
        );
        Ok(Version {
            path: path.into(),
            source: Source::Git(fields[2].into()),
            id: None,
            ts,
            label: label.into(),
            deleted: false,
            mode: Some(if fields[0] == "100755" { 0o755 } else { 0o644 }),
        })
    }

    pub fn head_version(&self, path: &str) -> Result<Version> {
        let ts = if self.repo.head.is_empty() {
            0
        } else {
            self.commit_time(&self.repo.head)?
        };
        self.git_version(path, &self.repo.head, ts, "HEAD")
    }

    fn commit_before(&self, at: i64) -> Result<Option<(String, i64)>> {
        if self.repo.head.is_empty() {
            return Ok(None);
        }
        let time = DateTime::<Utc>::from_timestamp_millis(at)
            .context("time is out of range")?
            .to_rfc3339();
        let before = format!("--before={time}");
        // What this branch held then, not what a later merged branch held.
        let output = self
            .repo
            .git(&["rev-list", "-1", "--first-parent", &before, "HEAD", "--"])?;
        let commit = std::str::from_utf8(&output.stdout)?.trim();
        if commit.is_empty() {
            return Ok(None);
        }
        Ok(Some((commit.into(), self.commit_time(commit)?)))
    }

    /// When `path` last changed up to `commit`. A merge counts at its own time,
    /// because that is when the other branch's change arrived here.
    fn last_change(&self, path: &str, commit: &str) -> Result<Option<i64>> {
        let changed = |path: &str| -> Result<Option<i64>> {
            let output = self.repo.git_offline(&[
                "--literal-pathspecs",
                "log",
                "-1",
                "--first-parent",
                "--no-show-signature",
                "--no-notes",
                "--no-decorate",
                "--no-patch",
                "--no-color",
                "--format=%ct",
                commit,
                "--",
                path,
            ])?;
            let seconds = std::str::from_utf8(&output.stdout)?.trim();
            if seconds.is_empty() {
                return Ok(None);
            }
            seconds
                .parse::<i64>()?
                .checked_mul(1000)
                .map(Some)
                .context("commit time is out of range")
        };
        if let Some(time) = changed(path)? {
            return Ok(Some(time));
        }
        let previous = self.repo.previous_path(path, commit)?;
        if previous == path {
            return Ok(None);
        }
        changed(&previous)
    }

    fn at_time(&self, path: &str, at: i64, commit: &Option<(String, i64)>) -> Result<Version> {
        let record = self.loops(path)?.into_iter().find(|record| record.ts <= at);
        if let Some(record) = record {
            // Only a commit that changed this file can be newer than its save.
            let newer = match commit {
                Some((commit, ts)) if record.ts < *ts => self
                    .last_change(path, commit)?
                    .is_some_and(|changed| record.ts < changed),
                _ => false,
            };
            if !newer {
                return self.after_rewind(path, record);
            }
        }
        if let Some((commit, ts)) = commit {
            return self.git_version(
                path,
                commit,
                *ts,
                &format!("commit {}", &commit[..commit.len().min(12)]),
            );
        }
        bail!(
            "{path:?} has no saved version from that time or earlier; `paradox loops` shows what there is"
        )
    }

    /// The versions as a person reads them. The first one was named without
    /// anything to compare it with, so it is compared with the commit it was
    /// made on. Nothing in the store changes, and a failure keeps the old name.
    pub fn listed(&self, path: &str) -> Result<Vec<Loop>> {
        let mut records = self.loops(path)?;
        if let Some(first) = records.last_mut()
            && let Ok(Some(better)) = self.first_label(path, first)
        {
            first.message = better;
        }
        Ok(records)
    }

    fn first_label(&self, path: &str, record: &Loop) -> Result<Option<String>> {
        if record.deleted || !record.auto_label || !record.message.starts_with('+') {
            return Ok(None);
        }
        let name = Path::new(path);
        let bytes = self.blobs.get(&record.blob_hash)?;
        if crate::message::label(name, &bytes, b"") != (record.message.clone(), true) {
            return Ok(None);
        }
        // Renamed since: that commit may hold another file under this name. And
        // with these attributes Git holds something else than the file, as for
        // Git LFS.
        let renamed: bool = self.index.query_row(
            "SELECT EXISTS(SELECT 1 FROM loop_names WHERE id=?1 AND path<>?2)",
            params![record.id, path],
            |row| row.get(0),
        )?;
        let attributes = self
            .repo
            .git(&[
                "check-attr",
                "-z",
                "filter",
                "ident",
                "working-tree-encoding",
                "--",
                path,
            ])?
            .stdout;
        let fields: Vec<_> = attributes.split(|byte| *byte == 0).collect();
        let plain_file = fields
            .as_chunks::<3>()
            .0
            .iter()
            .all(|row| matches!(row[2], b"unspecified" | b"unset"));
        if renamed || !plain_file {
            return Ok(None);
        }
        let commit = self.git_version(path, &record.head_sha, record.ts, "")?;
        let Source::Git(oid) = &commit.source else {
            return Ok(None);
        };
        let size = self.repo.git_offline(&["cat-file", "-s", oid])?.stdout;
        if std::str::from_utf8(&size)?.trim().parse::<u64>()? > self.config.size_limit_bytes {
            return Ok(None);
        }
        let committed = self.repo.git_offline(&["cat-file", "blob", oid])?.stdout;
        // Git may keep other line endings than the file has.
        let plain = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
        let (label, automatic) =
            crate::message::label(name, plain(&bytes).as_bytes(), plain(&committed).as_bytes());
        Ok(automatic.then_some(label))
    }

    /// What was put in place right after the copy `id` was made.
    pub fn went_back_to(&self, id: i64) -> Result<Option<String>> {
        let restored: Option<String> = self
            .index
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                [format!("restored/{id}")],
                |row| row.get(0),
            )
            .optional()?;
        Ok(restored.map(|restored| match restored.as_str() {
            "absent" => "a time without this file".into(),
            git if git.starts_with("git ") => "a committed version".into(),
            number => format!("version {number}"),
        }))
    }

    /// A safety copy holds what was there before going back. From that moment on
    /// the file held the version that was put back.
    fn after_rewind(&self, path: &str, record: Loop) -> Result<Version> {
        let restored: Option<String> = self
            .index
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                [format!("restored/{}", record.id)],
                |row| row.get(0),
            )
            .optional()?;
        let Some(restored) = restored else {
            return Ok(Version::from_loop(record));
        };
        if restored == "absent" {
            return Ok(Version {
                path: path.into(),
                source: Source::Absent,
                id: None,
                ts: record.ts,
                label: "deleted".into(),
                deleted: true,
                mode: None,
            });
        }
        if let Some(rest) = restored.strip_prefix("git ") {
            let (mode, oid) = rest.split_once(' ').context("invalid restored version")?;
            return Ok(Version {
                path: path.into(),
                source: Source::Git(oid.into()),
                id: None,
                ts: record.ts,
                label: "commit".into(),
                deleted: false,
                mode: mode.parse().ok(),
            });
        }
        let id = restored
            .parse::<i64>()
            .context("invalid restored version")?;
        self.loops(path)?
            .into_iter()
            .find(|record| record.id == id)
            .map(Version::from_loop)
            .with_context(|| format!("the version {path} held at that time is no longer kept"))
    }

    pub fn resolve(&self, path: &str, selector: &str) -> Result<Version> {
        ensure!(!selector.is_empty(), "empty version selector");
        if selector == "HEAD" {
            return self.head_version(path);
        }
        if selector == "working" {
            let current = self.read_working(path)?;
            return Ok(Version {
                path: path.into(),
                source: Source::Working,
                id: None,
                ts: now()?,
                label: "working".into(),
                deleted: current.deleted,
                mode: current.mode,
            });
        }
        if let Some(at) = relative_target(selector)? {
            return self.at_time(path, at, &self.commit_before(at)?);
        }
        let loops = self.loops(path)?;
        if selector == "undo" {
            // The newest by number: the clock may have been set back. A copy equal
            // to the file is no step back.
            let mut safety: Vec<_> = loops
                .into_iter()
                .filter(|record| record.kind == "safety")
                .collect();
            safety.sort_by_key(|record| std::cmp::Reverse(record.id));
            let current = self.read_working(path).ok();
            // A new file can have the name that another one had before. It must
            // not turn into that other file.
            let own: HashSet<i64> = self
                .index
                .prepare("SELECT id FROM loops WHERE worktree=?1 AND path=?2 AND kind='safety'")?
                .query_map([self.repo.worktree.as_str(), path], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            if !own.is_empty() || current.as_ref().is_some_and(|current| !current.deleted) {
                safety.retain(|record| own.contains(&record.id));
            }
            let differs = |record: &Loop| {
                current.as_ref().is_none_or(|current| {
                    record.deleted != current.deleted
                        || !record.deleted
                            && record.blob_hash != blake3::hash(&current.bytes).to_hex().as_str()
                })
            };
            let at = safety.iter().position(differs).unwrap_or(0);
            return safety
                .into_iter()
                .nth(at)
                .map(Version::from_loop)
                .context("nothing to undo: this file has not been rewound");
        }
        if !selector.is_empty() && selector.bytes().all(|byte| byte.is_ascii_digit()) {
            let id = selector
                .parse::<i64>()
                .context("the version number is out of range")?;
            return loops
                .into_iter()
                .find(|record| record.id == id)
                .map(Version::from_loop)
                .with_context(|| {
                    format!("{path:?} has no version {id}; `paradox loops` shows its versions")
                });
        }
        // By the names that the list shows.
        let mut matches = self
            .listed(path)?
            .into_iter()
            .filter(|record| record.message.contains(selector));
        let record = matches.next().with_context(|| {
            format!(
                "{selector:?} is not a version of this file; use a number from `paradox loops`, a time ago such as 10m or 2h, or HEAD"
            )
        })?;
        ensure!(
            matches.next().is_none(),
            "several versions have that message; choose a number from `paradox loops`"
        );
        Ok(Version::from_loop(record))
    }

    pub fn latest_version(&self, path: &str) -> Result<Version> {
        match self.loops(path)?.into_iter().next() {
            Some(record) => Ok(Version::from_loop(record)),
            None => self.head_version(path),
        }
    }

    fn valid_target(&self, path: &str) -> Result<bool> {
        ensure!(
            self.repo.relative(&self.repo.root.join(path))? == path,
            "invalid file path"
        );
        let mut current = self.repo.root.clone();
        let parts: Vec<_> = Path::new(path).components().collect();
        for (index, part) in parts.iter().enumerate() {
            ensure!(matches!(part, Component::Normal(_)), "invalid file path");
            current.push(part.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(meta) => {
                    ensure!(
                        !meta.file_type().is_symlink(),
                        "refusing a linked file or directory"
                    );
                    if index + 1 == parts.len() {
                        ensure!(meta.is_file(), "path is not a regular file");
                        return Ok(true);
                    }
                    ensure!(meta.is_dir(), "path parent is not a directory");
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e.into()),
            }
        }
        bail!("empty file path")
    }

    fn read_working(&self, path: &str) -> Result<Working> {
        ensure!(
            !self.denied(path),
            "Paradox never saves this file, because its name looks like it holds passwords or keys"
        );
        if !self.valid_target(path)? {
            return Ok(Working {
                bytes: Vec::new(),
                state: None,
                mode: None,
                deleted: true,
            });
        }
        let before = self.repo.regular_file(path)?.context("file changed type")?;
        ensure!(
            before.len() <= self.config.size_limit_bytes,
            "the file is larger than the size limit"
        );
        let mut bytes = Vec::new();
        File::open(self.repo.root.join(path))?
            .take(self.config.size_limit_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        let after = self.repo.regular_file(path)?.context("file changed type")?;
        ensure!(
            stamp(&before)? == stamp(&after)? && bytes.len() as u64 == after.len(),
            "file changed while reading; retry"
        );
        Ok(Working {
            bytes,
            state: Some(stamp(&after)?),
            mode: file_mode(&after),
            deleted: false,
        })
    }

    pub fn version_bytes(&self, path: &str, version: &Version) -> Result<Vec<u8>> {
        ensure!(
            version.path == path && !self.denied(path),
            "Paradox never saves this file, because its name looks like it holds passwords or keys"
        );
        if version.deleted {
            return Ok(Vec::new());
        }
        match &version.source {
            Source::Loop(hash) => self.blobs.get(hash),
            Source::Working => Ok(self.read_working(path)?.bytes),
            Source::Absent => Ok(Vec::new()),
            Source::Git(oid) => {
                let size = self.repo.git(&["cat-file", "-s", oid])?;
                let size = std::str::from_utf8(&size.stdout)?.trim().parse::<u64>()?;
                ensure!(
                    size <= self.config.size_limit_bytes,
                    "the committed version is larger than the limit for saved files"
                );
                // The form Git itself would check out: line endings and filters.
                let output =
                    self.repo
                        .git(&["cat-file", "--filters", &format!("--path={path}"), oid])?;
                ensure!(
                    output.stdout.len() as u64 <= self.config.size_limit_bytes,
                    "the committed version is larger than the limit for saved files"
                );
                Ok(output.stdout)
            }
        }
    }

    pub fn compare(&self, path: &str, a: &Version, b: &Version) -> Result<String> {
        let old = self.version_bytes(path, a)?;
        let new = self.version_bytes(path, b)?;
        if old == new && a.deleted != b.deleted {
            return Ok(format!(
                "Empty file state: {} -> {}\n",
                if a.deleted { "absent" } else { "present" },
                if b.deleted { "absent" } else { "present" }
            ));
        }
        if old.iter().take(8192).any(|byte| *byte == 0)
            || new.iter().take(8192).any(|byte| *byte == 0)
        {
            return Ok(if old == new {
                String::new()
            } else {
                "Binary versions differ\n".into()
            });
        }
        let old_text = String::from_utf8_lossy(&old);
        let new_text = String::from_utf8_lossy(&new);
        let safe_path: String = path
            .chars()
            .flat_map(|c| {
                if c.is_control() {
                    c.escape_default().collect::<Vec<_>>()
                } else {
                    vec![c]
                }
            })
            .collect();
        // Two very different long files would take minutes to match perfectly.
        let text = similar::TextDiff::configure()
            .timeout(std::time::Duration::from_secs(1))
            .diff_lines(old_text.as_ref(), new_text.as_ref())
            .unified_diff()
            .context_radius(3)
            .header(
                &format!("a/{safe_path} ({})", a.label),
                &format!("b/{safe_path} ({})", b.label),
            )
            .to_string();
        Ok(if text.is_empty() && old != new {
            "The versions differ in characters that cannot be shown here\n".into()
        } else {
            text
        })
    }

    pub fn pin_loop(&self, id: i64, pinned: bool) -> Result<()> {
        ensure!(
            self.index.execute(
                "UPDATE loops SET pinned=?1 WHERE id=?2 AND worktree=?3",
                params![pinned, id, self.repo.worktree]
            )? == 1,
            "there is no version with that number in this project"
        );
        Ok(())
    }

    fn temporary_pin(&self, id: i64) -> Result<bool> {
        let pinned: bool = self
            .index
            .query_row(
                "SELECT pinned FROM loops WHERE id=?1 AND worktree=?2",
                params![id, self.repo.worktree],
                |row| row.get(0),
            )
            .context("target expired since preview; run the preview again")?;
        if pinned {
            return Ok(false);
        }
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            self.pin_loop(id, true)?;
            self.index
                .execute("INSERT INTO operation_pins VALUES(?1)", [id])?;
            Ok(())
        })();
        match result {
            Ok(()) => self.index.execute_batch("COMMIT")?,
            Err(error) => {
                self.index.execute_batch("ROLLBACK")?;
                return Err(error);
            }
        }
        Ok(true)
    }

    fn release_temporary_pin(&self, id: i64) -> Result<()> {
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            self.index.execute("UPDATE loops SET pinned=0 WHERE id=?1 AND worktree=?2 AND id IN (SELECT id FROM operation_pins)", params![id, self.repo.worktree])?;
            self.index
                .execute("DELETE FROM operation_pins WHERE id=?1", [id])?;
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

    pub fn preview_at(&mut self, at: i64) -> Result<RewindPreview> {
        self.capture(&[])?;
        let commit = self.commit_before(at)?;
        let left_out = self.repo.left_out()?;
        let mut paths: Vec<_> = self
            .repo
            .tracked(&[])?
            .into_iter()
            .filter(|path| !left_out.contains(path) || self.repo.root.join(path).exists())
            .collect();
        paths.sort();
        let mut preview = RewindPreview::default();
        for path in paths {
            let result = (|| -> Result<Option<RewindPlan>> {
                let current = self.read_working(&path)?;
                ensure!(
                    !current.bytes.iter().take(8192).any(|byte| *byte == 0),
                    "it is not a text file"
                );
                let version = self.at_time(&path, at, &commit)?;
                let target = self.version_bytes(&path, &version)?;
                ensure!(
                    !target.iter().take(8192).any(|byte| *byte == 0),
                    "the version from then is not text"
                );
                if current.deleted == version.deleted && current.bytes == target {
                    return Ok(None);
                }
                Ok(Some(RewindPlan {
                    path: path.clone(),
                    version,
                }))
            })();
            match result {
                Ok(Some(plan)) => preview.plans.push(plan),
                Ok(None) => {}
                Err(error) => preview.skipped.push((path, format!("{error:#}"))),
            }
        }
        Ok(preview)
    }

    /// Returns the name that the half-written file has to use.
    pub(crate) fn writing_marker(
        &mut self,
        path: &str,
        hash: &str,
        deleted: bool,
        restored: Option<(i64, String)>,
    ) -> Result<String> {
        let temp = format!(".pending-{}-{}", std::process::id(), now()?);
        let marker = toml::to_string(&WritingMarker {
            worktree: self.repo.worktree.clone(),
            pid: std::process::id(),
            path: path.into(),
            expected_hash: hash.into(),
            deleted,
            started_ms: now()?,
            temp: temp.clone(),
            restored,
        })?;
        ensure!(
            marker.len() <= 65536,
            "path exceeds the recoverable writing-marker limit"
        );
        let file = self.marker_path();
        let previous = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        let reserve = marker.len() as u64 + 8192;
        if self
            .bytes()?
            .saturating_sub(previous)
            .saturating_add(reserve)
            > self.config.store_cap_bytes
        {
            let cap = self.config.store_cap_bytes;
            self.config.store_cap_bytes = cap
                .checked_sub(reserve)
                .context("store cap cannot fit a writing marker")?;
            let result = self.gc();
            self.config.store_cap_bytes = cap;
            result?;
        }
        atomic_write(&file, marker.as_bytes())?;
        Ok(temp)
    }

    /// All target versions and all safety loops are protected before any write.
    /// Memory stays bounded by one file at a time. A failed batch can be partial;
    /// each completed file has its own safety loop and remains undoable.
    pub fn apply_rewinds(&mut self, plans: &[RewindPlan]) -> Result<Vec<(String, i64)>> {
        let mut unique = HashSet::new();
        for plan in plans {
            ensure!(unique.insert(&plan.path), "duplicate file in rewind plan");
            ensure!(plan.path == plan.version.path, "version/path mismatch");
            ensure!(
                !self.denied(&plan.path),
                "nothing was changed: Paradox never saves this file, because its name looks like it holds passwords or keys"
            );
            ensure!(
                self.known_rewind_path(&plan.path, &plan.version)?,
                "{:?} has no saved version yet; `paradox track` adds a file that Git does not track",
                plan.path
            );
            ensure!(
                !matches!(plan.version.source, Source::Working),
                "choose a stored version to rewind to"
            );
        }
        let mut protected = Vec::new();
        let mut safety = Vec::new();
        let mut started = false;
        let result = (|| -> Result<Vec<(String, i64)>> {
            for plan in plans {
                if let Some(id) = plan.version.id {
                    let known: bool = self
                        .index
                        .query_row(
                            "SELECT path=?3 OR id IN (SELECT id FROM loop_names WHERE path=?3) FROM loops WHERE id=?1 AND worktree=?2",
                            params![id, self.repo.worktree, plan.path],
                            |row| row.get(0),
                        )
                        .context("target expired since preview; run the preview again")?;
                    ensure!(known, "version/path mismatch");
                    if self.temporary_pin(id)? {
                        protected.push(id);
                    }
                }
                let target = self.version_bytes(&plan.path, &plan.version)?;
                ensure!(
                    !target.iter().take(8192).any(|byte| *byte == 0),
                    "that version is not text, so going back could not be undone"
                );
                let _ = self.read_working(&plan.path)?;
            }
            for plan in plans {
                let current = self.read_working(&plan.path)?;
                ensure!(
                    !current.bytes.iter().take(8192).any(|byte| *byte == 0),
                    "the file is not text, so Paradox cannot keep a copy of it first"
                );
                let hash = blake3::hash(&current.bytes).to_hex().to_string();
                let id = self.save_loop(NewLoop {
                    path: &plan.path,
                    bytes: &current.bytes,
                    hash: &hash,
                    state: current.state,
                    kind: "safety",
                    message: "before rewind",
                    auto_label: false,
                    deleted: current.deleted,
                    pinned: true,
                    mode: current.mode,
                })?;
                protected.push(id);
                safety.push((id, hash, current.deleted));
            }
            crate::fault("after_rewind_safety");
            let mut completed = Vec::new();
            for (plan, (id, previous_hash, previous_deleted)) in plans.iter().zip(&safety) {
                let target = self.version_bytes(&plan.path, &plan.version)?;
                let current = self.read_working(&plan.path)?;
                ensure!(
                    current.deleted == *previous_deleted
                        && blake3::hash(&current.bytes).to_hex().as_str() == previous_hash,
                    "file changed after its safety copy; rewind stopped"
                );
                let hash = blake3::hash(&target).to_hex().to_string();
                let same = current.deleted == plan.version.deleted && *previous_hash == hash;
                let restored = (!same).then(|| {
                    let version = match (&plan.version.source, plan.version.id) {
                        (_, Some(id)) => id.to_string(),
                        (Source::Git(oid), _) => {
                            format!("git {} {oid}", plan.version.mode.unwrap_or(0o644))
                        }
                        _ => "absent".to_owned(),
                    };
                    (*id, version)
                });
                let temp =
                    self.writing_marker(&plan.path, &hash, plan.version.deleted, restored.clone())?;
                started = true;
                crate::fault("before_rewind_write");
                let destination = self.repo.root.join(&plan.path);
                let existed = self.valid_target(&plan.path)?;
                if plan.version.deleted {
                    if existed {
                        remove_expected(&destination, &temp, &current.bytes)?;
                    }
                    self.index.execute(
                        "DELETE FROM stat_cache WHERE worktree=?1 AND path=?2",
                        params![self.repo.worktree, plan.path],
                    )?;
                } else {
                    replace_expected(
                        &destination,
                        &temp,
                        &target,
                        plan.version.mode,
                        (!current.deleted).then_some(current.bytes.as_slice()),
                    )?;
                    crate::fault("after_rewind_write");
                    let written = self.read_working(&plan.path)?;
                    ensure!(
                        !written.deleted && blake3::hash(&written.bytes).to_hex().as_str() == hash,
                        "file changed after rewind; stopped before caching another tool's edit"
                    );
                    self.cache_write(
                        &plan.path,
                        written.state.context("rewritten file is absent")?,
                        &hash,
                    )?;
                }
                self.note_restored(&restored)?;
                self.remove_writing_marker()?;
                completed.push((plan.path.clone(), *id));
            }
            Ok(completed)
        })();
        for id in protected {
            if let Err(error) = self.release_temporary_pin(id) {
                self.log(&format!("could not release temporary pin {id}: {error:#}"));
            }
        }
        self.index
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        if result.is_err() {
            self.log("rewind stopped; each changed file retains a safety copy from before");
        }
        result.context(if started {
            "rewind stopped; each completed file has a safety copy (use rewind <file> undo)"
        } else {
            "nothing was changed"
        })
    }

    pub fn rewind_file(&mut self, input: &Path, selector: &str) -> Result<i64> {
        ensure!(
            selector != "working",
            "choose a stored version to rewind to"
        );
        let path = self.repo.git_name(self.repo.relative(input)?)?;
        self.refresh_git_changes()?;
        // Resolve immutable targets before a fallback scan can evict old data.
        let version = self.resolve(&path, selector)?;
        let was_pinned = if let Some(id) = version.id {
            Some((id, self.temporary_pin(id)?))
        } else {
            None
        };
        let result = (|| {
            self.capture(&[])?;
            self.apply_rewinds(&[RewindPlan { path, version }])?
                .first()
                .map(|(_, id)| *id)
                .context("no file rewound")
        })();
        if let Some((id, true)) = was_pinned {
            let _ = self.release_temporary_pin(id);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn invalid_clocks_and_overflowing_relative_times_are_errors() {
        for value in ["", "25:00", "12:60", "1:23", "aa:bb"] {
            assert!(clock_time(value).is_err());
        }
        assert!(relative_target("999999999999999999999h").is_err());
        assert!(relative_target("9223372036854775807d").is_err());
        assert_eq!(relative_target("a message").unwrap(), None);
    }

    proptest! {
        #[test]
        fn time_parsers_never_panic(value in ".{0,300}") {
            let _ = relative_target(&value);
            let _ = clock_time(&value);
        }
    }
}
