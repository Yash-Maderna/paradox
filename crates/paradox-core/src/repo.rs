use anyhow::{Context, Result, bail, ensure};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Output;

#[derive(Clone, Debug)]
pub struct Repo {
    pub globals: Vec<OsString>,
    pub root: PathBuf,
    pub common: PathBuf,
    pub git_dir: PathBuf,
    pub store: PathBuf,
    pub prefix: PathBuf,
    pub worktree: String,
    pub head: String,
    /// Read this folder's own index, whatever a running commit hook says.
    pub(crate) own_index: bool,
}

pub struct Changes {
    pub dirty: HashSet<String>,
    pub renames: Vec<(String, String)>,
}

fn rename_records(output: &[u8]) -> Result<Vec<(String, String)>> {
    let mut entries = output.split(|byte| *byte == 0);
    let mut renames = Vec::new();
    while let Some(status) = entries.next() {
        let status = status.trim_ascii();
        if status.is_empty() {
            continue;
        }
        let from = entries.next().context("invalid Git name-status record")?;
        if matches!(status.first(), Some(b'R' | b'C')) {
            let to = entries.next().context("invalid Git rename record")?;
            if status.first() == Some(&b'R') {
                renames.push((
                    std::str::from_utf8(from)?.into(),
                    std::str::from_utf8(to)?.into(),
                ));
            }
        }
    }
    Ok(renames)
}

/// Disks that see no difference between `Foo.ts` and `foo.ts`, or between two
/// ways to write an accent. Git keeps the name it first saw.
#[derive(Clone, Copy)]
pub(crate) struct Loose {
    case: bool,
    accents: bool,
}

impl Loose {
    /// Compares two keys, for plain names without making them first.
    pub(crate) fn order(self, one: &str, other: &str) -> std::cmp::Ordering {
        if self.case && one.is_ascii() && other.is_ascii() {
            let small = |byte: u8| byte.to_ascii_lowercase();
            return one.bytes().map(small).cmp(other.bytes().map(small));
        }
        self.key(one).cmp(&self.key(other))
    }

    /// The same for all spellings of one file.
    pub(crate) fn key(self, path: &str) -> String {
        let path = if self.accents {
            icu_normalizer::ComposingNormalizerBorrowed::new_nfc().normalize(path)
        } else {
            path.into()
        };
        if self.case {
            path.to_lowercase()
        } else {
            path.into_owned()
        }
    }
}

/// Whether the disk leads to one and the same place by both names. The
/// second may also be a file inside the folder that the first one names.
pub(crate) fn same_place(root: &Path, path: &str, name: &str) -> bool {
    let depth = path.split('/').count();
    let name = name.split('/').take(depth).collect::<Vec<_>>().join("/");
    let (one, other) = (root.join(path), root.join(name));
    #[cfg(unix)]
    let place = |path: &Path| {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()))
    };
    #[cfg(not(unix))]
    let place = |path: &Path| std::fs::canonicalize(path).ok();
    // Both gone: a deleted file, asked for by its other name.
    place(&one) == place(&other)
}

impl Repo {
    /// Refresh mutable HEAD for a long-lived UI session, retaining the rooted
    /// repository/worktree identity and without consulting process cwd anew.
    pub fn refreshed_head(mut self) -> Result<Self> {
        let output = crate::git::output_bounded(
            self.command(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]),
            None,
            65_536,
        )?;
        if output.status.code() == Some(1) {
            self.head.clear();
        } else {
            ensure!(
                output.status.success(),
                "Cannot refresh current repository HEAD: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            self.head = std::str::from_utf8(&output.stdout)?.trim().to_owned();
        }
        Ok(self)
    }

    pub fn discover(globals: &[OsString]) -> Result<Self> {
        let mut args = globals.to_vec();
        args.extend(
            [
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--show-prefix",
                "--absolute-git-dir",
                "HEAD",
            ]
            .map(OsString::from),
        );
        let output = crate::git::command(&args)
            .env("LC_ALL", "C")
            .output()
            .map_err(crate::git::cannot_start)?;
        let text = std::str::from_utf8(&output.stdout)
            .context("repository paths must be UTF-8 for loop storage")?;
        let lines: Vec<_> = text.lines().collect();
        if lines.is_empty() {
            let said = String::from_utf8_lossy(&output.stderr);
            let said = said.trim();
            if said.contains("not a git repository (or any") {
                bail!(
                    "this folder is not inside a Git project. Go into your project, or run `paradox init` here to make this folder one. Git says: {said}"
                );
            }
            bail!("Git cannot open this project. Git says: {said}");
        }
        ensure!(
            !lines[0].starts_with("--path-format"),
            "Paradox needs Git 2.31 or newer"
        );
        ensure!(
            matches!(lines.len(), 4 | 5),
            "loops require unambiguous Git repository paths without line breaks"
        );
        let root = PathBuf::from(lines[0]);
        let common = PathBuf::from(lines[1]);
        ensure!(
            root.is_absolute()
                && common.is_absolute()
                && common.is_dir()
                && Path::new(lines[3]).is_absolute(),
            "Git returned invalid repository paths"
        );
        let store = common.join("paradox");
        let worktree = blake3::hash(root.as_os_str().as_encoded_bytes())
            .to_hex()
            .to_string();
        let head = lines
            .get(4)
            .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .copied()
            .unwrap_or_default()
            .to_string();
        Ok(Self {
            globals: globals.to_vec(),
            root,
            common,
            git_dir: PathBuf::from(lines[3]),
            store,
            prefix: PathBuf::from(lines[2]),
            worktree,
            head,
            own_index: false,
        })
    }

    pub fn command(&self, args: &[&str]) -> std::process::Command {
        // -C was already applied during discovery. Run relative to the root and
        // retain other Git options (including -c) using a final absolute -C.
        let mut all = self.globals.clone();
        all.extend([OsString::from("-C"), self.root.as_os_str().to_owned()]);
        all.push(format!("--git-dir={}", self.git_dir.display()).into());
        all.push(format!("--work-tree={}", self.root.display()).into());
        all.extend(args.iter().map(OsString::from));
        let mut command = crate::git::command(&all);
        if self.own_index {
            command.env_remove("GIT_INDEX_FILE");
        }
        command
    }

    pub fn git(&self, args: &[&str]) -> Result<Output> {
        Self::finish(self.background(args))
    }

    /// Paradox's own look at the repository. `git status` would otherwise
    /// briefly lock the index and make a simultaneous `git add` or commit fail.
    pub(crate) fn background(&self, args: &[&str]) -> std::process::Command {
        let mut command = self.command(args);
        command.env("GIT_OPTIONAL_LOCKS", "0");
        command
    }

    /// Read history without downloading missing parts of a partial clone.
    /// Git before 2.45 rejects the matching option but ignores this variable.
    pub(crate) fn git_offline(&self, args: &[&str]) -> Result<Output> {
        let mut command = self.background(args);
        command.env("GIT_NO_LAZY_FETCH", "1");
        Self::finish(command)
    }

    fn finish(mut command: std::process::Command) -> Result<Output> {
        let result = command.output()?;
        ensure!(
            result.status.success(),
            "Git operation failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(result)
    }

    pub fn index_signature(&self) -> Option<String> {
        if !self.own_index && std::env::var_os("GIT_INDEX_FILE").is_some() {
            return None;
        }
        let meta = std::fs::metadata(self.git_dir.join("index")).ok()?;
        let time = meta
            .modified()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos();
        let extra = match std::fs::symlink_metadata(self.store.join("tracked.toml")) {
            Ok(meta) if meta.is_file() => format!(
                "{}:{}",
                meta.modified()
                    .ok()?
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_nanos(),
                meta.len()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "none".into(),
            _ => return None,
        };
        Some(format!("{time}:{}:{extra}", meta.len()))
    }

    pub fn relative(&self, input: &Path) -> Result<String> {
        let path = if input.is_absolute() {
            if let Ok(relative) = input.strip_prefix(&self.root) {
                relative.to_path_buf()
            } else {
                // Editors may spell the same root through /var vs /private/var
                // or Windows short names. Resolve only the root alias; preserve
                // every component below it so symlink-file guards still apply.
                let canonical = std::fs::canonicalize(&self.root)?;
                let alias = input
                    .ancestors()
                    .skip(1)
                    .filter(|ancestor| {
                        std::fs::canonicalize(ancestor).is_ok_and(|p| p == canonical)
                    })
                    .last()
                    .context("file is outside this working tree")?;
                input.strip_prefix(alias)?.to_path_buf()
            }
        } else {
            self.prefix.join(input)
        };
        let mut clean = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(p) => clean.push(p),
                Component::CurDir => {}
                Component::ParentDir => ensure!(clean.pop(), "file is outside this working tree"),
                _ => bail!("invalid file path"),
            }
        }
        let path = clean
            .to_str()
            .context("loop paths must be UTF-8")?
            .to_owned();
        #[cfg(windows)]
        let path = path.replace('\\', "/");
        ensure!(
            !path.is_empty() && !path.contains('\0'),
            "name one file, not a folder"
        );
        Ok(path)
    }

    pub fn tracked(&self, selected: &[String]) -> Result<HashSet<String>> {
        let mut tracked = self.git_tracked(selected)?;
        tracked.extend(self.extra_tracked()?.into_iter().filter(|path| {
            selected.is_empty()
                || selected
                    .iter()
                    .any(|input| path == input || path.starts_with(&format!("{input}/")))
        }));
        Ok(tracked)
    }

    /// Files that a partial (sparse) checkout leaves out of the folder.
    pub(crate) fn left_out(&self) -> Result<HashSet<String>> {
        if !self.git_dir.join("info/sparse-checkout").exists() {
            return Ok(HashSet::new());
        }
        let output = self.git(&["ls-files", "--cached", "-v", "-z"])?;
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|line| {
                line.strip_prefix(b"S ")
                    .or_else(|| line.strip_prefix(b"s "))
            })
            .filter_map(|path| std::str::from_utf8(path).ok())
            .map(str::to_owned)
            .collect())
    }

    /// Files named by a person. `None` means the whole project.
    pub fn named_files(&self, inputs: &[PathBuf]) -> (Option<Vec<PathBuf>>, Vec<String>) {
        let root = std::fs::canonicalize(&self.root).ok();
        let (mut files, mut notes) = (Vec::new(), Vec::new());
        for input in inputs {
            let full = self.root.join(&self.prefix).join(input);
            if root.is_some() && std::fs::canonicalize(&full).ok() == root {
                return (None, notes);
            }
            if self.relative(input).is_ok() {
                files.push(input.clone());
            } else {
                notes.push(format!(
                    "{} was not saved: it is outside this project",
                    input.display()
                ));
            }
        }
        (Some(files), notes)
    }

    fn git_tracked(&self, selected: &[String]) -> Result<HashSet<String>> {
        let mut args = vec!["--literal-pathspecs", "ls-files", "--cached", "-z", "--"];
        // Systems limit how long a command can be, Windows to about 32,000
        // characters. Above that, list everything and choose here.
        let long = selected.iter().map(|path| path.len() + 3).sum::<usize>() > 20_000;
        if !long {
            args.extend(selected.iter().map(String::as_str));
        }
        let output = self.git(&args)?;
        let chosen: HashSet<&str> = selected.iter().map(String::as_str).collect();
        let wanted = |path: &str| {
            !long
                || chosen.contains(path)
                || path
                    .match_indices('/')
                    .any(|(at, _)| chosen.contains(&path[..at]))
        };
        let mut tracked: HashSet<String> = output
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .filter_map(|p| std::str::from_utf8(p).ok())
            .filter(|path| wanted(path))
            .map(str::to_owned)
            .collect();
        // What Git does not know by this spelling it may know by another.
        let missing: Vec<_> = selected
            .iter()
            .filter(|path| {
                !tracked.contains(*path)
                    && !(self.root.join(path).is_dir() && {
                        let inside = format!("{path}/");
                        tracked.iter().any(|name| name.starts_with(&inside))
                    })
            })
            .collect();
        if !missing.is_empty()
            && let Some(loose) = self.loose()?
        {
            let keys: std::collections::HashMap<_, _> = missing
                .iter()
                .map(|path| (loose.key(path), path.as_str()))
                .collect();
            let folders: Vec<_> = missing
                .iter()
                .filter(|path| self.root.join(path).is_dir())
                .map(|path| (format!("{}/", loose.key(path)), path.as_str()))
                .collect();
            let all = self.git(&["ls-files", "--cached", "-z"])?;
            for name in all
                .stdout
                .split(|byte| *byte == 0)
                .filter_map(|name| std::str::from_utf8(name).ok())
                .filter(|name| !name.is_empty())
            {
                let key = loose.key(name);
                let meant = keys.get(&key).copied().or_else(|| {
                    folders
                        .iter()
                        .find(|(folder, _)| key.starts_with(folder))
                        .map(|(_, path)| *path)
                });
                if meant.is_some_and(|path| same_place(&self.root, path, name)) {
                    tracked.insert(name.to_owned());
                }
            }
        }
        Ok(tracked)
    }

    /// How names are compared on this project's disk, `None` when exactly.
    /// What this finds still has to be the same place.
    pub(crate) fn loose(&self) -> Result<Option<Loose>> {
        if cfg!(any(windows, target_os = "macos")) {
            return Ok(Some(Loose {
                case: true,
                accents: cfg!(target_os = "macos"),
            }));
        }
        let output = self
            .background(&["config", "--type=bool", "--get", "core.ignorecase"])
            .output()?;
        Ok((output.stdout.trim_ascii() == b"true").then_some(Loose {
            case: true,
            accents: false,
        }))
    }

    /// The name Git knows a file by, when the disk spells it differently.
    pub fn git_name(&self, path: String) -> Result<String> {
        let found = self.git_tracked(std::slice::from_ref(&path))?;
        self.spelled(path, &found)
    }

    /// The same, from a list that is already there.
    pub(crate) fn spelled(&self, path: String, found: &HashSet<String>) -> Result<String> {
        if found.is_empty() || found.contains(&path) {
            return Ok(path);
        }
        let Some(loose) = self.loose()? else {
            return Ok(path);
        };
        let key = loose.key(&path);
        Ok(found
            .iter()
            .find(|name| loose.key(name) == key)
            .cloned()
            .unwrap_or(path))
    }

    /// Projects inside this one that Git only points to, and how many tracked
    /// files have names that cannot be read as text.
    pub(crate) fn inner_projects(&self) -> Result<(Vec<String>, usize)> {
        let output = self.git(&["ls-files", "--cached", "--stage", "-z"])?;
        let mut inner = Vec::new();
        let mut unreadable = 0;
        for line in output.stdout.split(|byte| *byte == 0) {
            match std::str::from_utf8(line) {
                Err(_) => unreadable += 1,
                Ok(line) if line.starts_with("160000 ") => {
                    inner.extend(line.split_once('\t').map(|(_, path)| path.to_owned()));
                }
                Ok(_) => {}
            }
        }
        Ok((inner, unreadable))
    }

    /// Files that go through a program of the owner on their way into Git. It
    /// can take changes out, and Git then calls the file unchanged.
    fn filtered(&self) -> Result<Vec<String>> {
        let output = self
            .background(&[
                "config",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(clean|process)$",
            ])
            .output()?;
        let text = String::from_utf8_lossy(&output.stdout);
        let names: BTreeSet<_> = text
            .lines()
            .filter_map(|line| Some(line.strip_prefix("filter.")?.rsplit_once('.')?.0))
            // These two keep everything.
            .filter(|name| !matches!(*name, "lfs" | "git-crypt"))
            .filter(|name| {
                name.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
            })
            .map(|name| format!(":(attr:filter={name})"))
            .collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec!["ls-files", "--cached", "-z", "--"];
        args.extend(names.iter().map(String::as_str));
        Ok(self
            .git(&args)?
            .stdout
            .split(|byte| *byte == 0)
            .filter_map(|path| std::str::from_utf8(path).ok())
            .filter(|path| !path.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// Files whose changes Git does not tell.
    pub(crate) fn hidden(&self) -> Result<Vec<String>> {
        let output = self.git(&["ls-files", "--cached", "-v", "-z"])?;
        let mut hidden = self.filtered()?;
        hidden.extend(
            output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|line| {
                    line.first()
                        .is_some_and(|mark| mark.is_ascii_lowercase() || *mark == b'S')
                })
                .filter_map(|line| std::str::from_utf8(line.get(2..)?).ok())
                .map(str::to_owned),
        );
        Ok(hidden)
    }

    /// Root-relative tracked candidates, without discovering untracked files.
    pub fn timeline_paths(&self) -> Result<Vec<String>> {
        let mut paths: BTreeSet<_> = self.git_changes()?.dirty.into_iter().collect();
        let cached = self.git_tracked(&[])?;
        paths.extend(
            self.extra_tracked()?
                .into_iter()
                .filter(|path| !cached.contains(path)),
        );

        // Read current HEAD rather than the discovery snapshot: a Repo may be
        // reused after a native Git commit. Unborn repositories have no diff.
        let head = self
            .command(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
            .output()?;
        if head.status.code() == Some(1) {
            return Ok(paths.into_iter().collect());
        }
        ensure!(
            head.status.success(),
            "Git HEAD lookup failed: {}",
            String::from_utf8_lossy(&head.stderr)
        );
        let head = std::str::from_utf8(&head.stdout)?.trim();
        let commits = self.git_offline(&["rev-list", "--first-parent", "--max-count=4", head])?;
        let boundary = std::str::from_utf8(&commits.stdout)?
            .lines()
            .last()
            .context("missing timeline boundary")?;
        let changed = self.git_offline(&[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            boundary,
            "--",
        ])?;
        paths.extend(
            changed
                .stdout
                .split(|byte| *byte == 0)
                .filter(|path| !path.is_empty())
                .filter_map(|path| std::str::from_utf8(path).ok().map(str::to_owned)),
        );
        Ok(paths.into_iter().collect())
    }

    pub fn dirty(&self) -> Result<HashSet<String>> {
        Ok(self.changes()?.dirty)
    }

    /// Index/HEAD comparison only; never a working-tree stat scan on saves.
    pub fn staged_renames(&self) -> Result<Vec<(String, String)>> {
        let output = self.git_offline(&[
            "diff",
            "--cached",
            "--name-status",
            "-z",
            "--find-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--",
        ])?;
        rename_records(&output.stdout)
    }

    /// Renames that were committed since `seen`, a commit this branch grew from.
    /// Another branch is none of that: its files keep their own copies.
    pub(crate) fn committed_renames(&self, seen: &str) -> Result<Vec<(String, String)>> {
        let grown = self
            .background(&["merge-base", "--is-ancestor", seen, &self.head])
            .output()?;
        if !grown.status.success() {
            return Ok(Vec::new());
        }
        // Commit by commit, oldest first: a file that was rewritten and then
        // renamed has nothing in common with the one at the start any more.
        // After a very long time away only the newest commits are looked at.
        let range = format!("{seen}..{}", self.head);
        let output = self.git_offline(&[
            "log",
            "--reverse",
            "--topo-order",
            "--max-count=200",
            "--no-show-signature",
            "--no-notes",
            "--no-decorate",
            "--format=",
            "--name-status",
            "-z",
            "--find-renames",
            "--diff-filter=R",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            &range,
            "--",
        ])?;
        let mut whole: Vec<(String, String)> = Vec::new();
        for (old, new) in rename_records(&output.stdout)? {
            // Renamed twice: only the first and the newest name count.
            match whole.iter_mut().find(|(_, now)| *now == old) {
                Some((_, now)) => *now = new,
                None => whole.push((old, new)),
            }
        }
        Ok(whole)
    }

    pub fn previous_path(&self, path: &str, commit: &str) -> Result<String> {
        let mut path = path.to_owned();
        for (old, new) in self.staged_renames()? {
            if new == path {
                path = old;
            }
        }
        if commit != self.head {
            let range = format!("{commit}..HEAD");
            let output = self.git_offline(&[
                "--literal-pathspecs",
                "log",
                "--follow",
                "--no-show-signature",
                "--no-notes",
                "--no-decorate",
                "--format=",
                "--name-status",
                "-z",
                "--find-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                &range,
                "--",
                &path,
            ])?;
            for (old, new) in rename_records(&output.stdout)? {
                if new == path {
                    path = old;
                }
            }
        }
        Ok(path)
    }

    pub fn changes(&self) -> Result<Changes> {
        let mut changes = self.git_changes()?;
        changes.dirty.extend(self.extra_tracked()?);
        Ok(changes)
    }

    fn git_changes(&self) -> Result<Changes> {
        let output = self.git(&["status", "--porcelain=v2", "-z", "--untracked-files=no"])?;
        let mut dirty = HashSet::new();
        let mut renames = Vec::new();
        let mut entries = output.stdout.split(|b| *b == 0);
        while let Some(entry) = entries.next() {
            let fields = match entry.first() {
                Some(b'1') => 9,
                Some(b'2') => 10,
                Some(b'u') => 11,
                _ => continue,
            };
            if let Some(path) = entry
                .splitn(fields, |b| *b == b' ')
                .nth(fields - 1)
                .and_then(|p| std::str::from_utf8(p).ok())
            {
                dirty.insert(path.to_string());
            }
            if entry.first() == Some(&b'2')
                && let Some(old) = entries.next()
                && entry
                    .splitn(10, |byte| *byte == b' ')
                    .nth(8)
                    .is_some_and(|score| score.starts_with(b"R"))
                && let (Ok(old), Some(new)) = (
                    std::str::from_utf8(old),
                    entry
                        .splitn(10, |byte| *byte == b' ')
                        .nth(9)
                        .and_then(|path| std::str::from_utf8(path).ok()),
                )
            {
                renames.push((old.into(), new.into()));
            }
        }
        Ok(Changes { dirty, renames })
    }

    /// Refuse symlinks in any component, including directory links outside Git.
    pub fn regular_file(&self, path: &str) -> Result<Option<std::fs::Metadata>> {
        self.regular_file_cached(path, &mut HashSet::new())
    }

    /// Stat only supplied tracked paths. Windows and macOS metadata calls benefit
    /// from bounded I/O concurrency; every worker verifies directory components.
    pub fn scan_metadata(
        &self,
        paths: &[String],
    ) -> Result<Vec<Result<Option<std::fs::Metadata>>>> {
        let workers = if cfg!(windows) && paths.len() >= 512 {
            8
        } else if cfg!(target_os = "macos") && paths.len() >= 512 {
            4
        } else {
            1
        };
        let chunk_size = paths.len().div_ceil(workers).max(1);
        std::thread::scope(|scope| {
            let handles: Vec<_> = paths
                .chunks(chunk_size)
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut checked = HashSet::new();
                        chunk
                            .iter()
                            .map(|path| self.regular_file_cached(path, &mut checked))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            let mut metadata = Vec::with_capacity(paths.len());
            for handle in handles {
                metadata.extend(
                    handle
                        .join()
                        .map_err(|_| anyhow::anyhow!("stat worker failed"))?,
                );
            }
            Ok(metadata)
        })
    }

    pub fn regular_file_cached(
        &self,
        path: &str,
        checked_dirs: &mut HashSet<PathBuf>,
    ) -> Result<Option<std::fs::Metadata>> {
        let mut file = self.root.clone();
        let parts: Vec<_> = Path::new(path).components().collect();
        for (index, part) in parts.iter().enumerate() {
            ensure!(
                matches!(part, Component::Normal(_)),
                "invalid stored file path"
            );
            file.push(part.as_os_str());
            if index < parts.len() - 1 && checked_dirs.contains(&file) {
                continue;
            }
            match std::fs::symlink_metadata(&file) {
                Ok(m) => {
                    if m.file_type().is_symlink() {
                        return Ok(None);
                    }
                    if index == parts.len() - 1 {
                        return Ok(m.is_file().then_some(m));
                    }
                    if !m.is_dir() {
                        return Ok(None);
                    }
                    checked_dirs.insert(file.clone());
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(None)
    }
}
