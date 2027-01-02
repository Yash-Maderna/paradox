use crate::repo::Repo;
use crate::store::LoopStore;
use anyhow::{Context, Result, ensure};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

pub enum StagePolicy {
    Auto {
        paths: Vec<std::ffi::OsString>,
        options: Vec<std::ffi::OsString>,
    },
    ExistingIndex,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct CommandRecord {
    #[serde(serialize_with = "crate::address::many")]
    pub argv: Vec<String>,
    pub exit_code: i32,
    #[serde(serialize_with = "crate::address::one")]
    pub stdout: String,
    #[serde(serialize_with = "crate::address::one")]
    pub stderr: String,
}

impl CommandRecord {
    /// Git's own reason for stopping, short enough for one message.
    pub fn reason(&self) -> String {
        let mut lines = Vec::new();
        let mut belongs = false;
        for line in self.stderr.lines() {
            belongs = ["error:", "fatal:", "paradox: commit stopped:", " ! ["]
                .iter()
                .any(|start| line.starts_with(start))
                || belongs && line.starts_with(['\t', ' ']);
            if belongs {
                lines.push(line.trim());
            }
        }
        if lines.is_empty() {
            // A merge with conflicts says so here.
            let last = |text: &str| {
                let line = text.lines().rfind(|line| !line.trim().is_empty());
                line.map(|line| line.trim().to_owned())
            };
            return last(&self.stdout)
                .or_else(|| last(&self.stderr))
                .unwrap_or_else(|| format!("Git stopped with code {}", self.exit_code));
        }
        let more = lines.len().saturating_sub(8);
        lines.truncate(8);
        let text = lines.join(" ");
        if more > 0 {
            format!("{text} and {more} more")
        } else {
            text
        }
    }
}

pub struct CommitOutcome {
    pub code: i32,
    pub commands: Vec<CommandRecord>,
}

fn commit_command(mut command: std::process::Command, capture: bool) -> Result<CommandRecord> {
    let argv = std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if capture {
        let output = crate::git::output_bounded(command, None, 8_388_608)?;
        Ok(CommandRecord {
            argv,
            exit_code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    } else {
        let status = command.status()?;
        Ok(CommandRecord {
            argv,
            exit_code: status.code().unwrap_or(1),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

/// New files with secret-looking names, in the whole project or some folders.
pub(crate) fn new_secrets(repo: &Repo, inside: &[String]) -> Result<Vec<String>> {
    let mut args = vec![
        "--literal-pathspecs",
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--",
    ];
    args.extend(inside.iter().map(String::as_str));
    let output = repo.git(&args)?;
    let untracked = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    crate::config::Config::load(&repo.store)
        .unwrap_or_default()
        .secret_looking(untracked)
}

/// Automatic staging must not publish a new password or key file by surprise.
/// A file the user staged on purpose is no longer untracked and passes.
fn refuse_new_secrets(
    repo: &Repo,
    paths: &[std::ffi::OsString],
    options: &[std::ffi::OsString],
) -> Result<()> {
    let mut secrets = new_secrets(repo, &[])?;
    if secrets.is_empty() {
        return Ok(());
    }
    // Ask Git which of them this commit would really add.
    let mut preview = repo.globals.clone();
    preview.extend(["add", "-A", "--dry-run"].map(std::ffi::OsString::from));
    preview.extend(options.iter().cloned());
    if !paths.is_empty() {
        preview.push("--".into());
        preview.extend(paths.iter().cloned());
    }
    let output = crate::git::command(&preview).output()?;
    let added = String::from_utf8_lossy(&output.stdout);
    // A name can hold a line break, so do not compare line by line.
    let added = format!("\n{added}");
    secrets.retain(|path| added.contains(&format!("\nadd '{path}'\n")));
    anyhow::ensure!(
        secrets.is_empty(),
        "nothing was committed: these new files look like they hold passwords or keys:\n  {}\nTo keep them out, add them to .gitignore. To commit one anyway, run `git add <file>` first.",
        secrets.join("\n  ")
    );
    Ok(())
}

/// Git's own `commit -a` leaves the staged selection alone when no commit is
/// made. Automatic staging happens earlier here, so it has to be taken back.
struct StagedSelection {
    path: PathBuf,
    before: Option<Vec<u8>>,
}
impl StagedSelection {
    fn remember(repo: &Repo) -> Result<Self> {
        let path = index_path(repo)?;
        let before = match fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self { path, before })
    }

    fn restore(&self) -> Result<()> {
        if fs::read(&self.path).ok() == self.before {
            return Ok(());
        }
        let lock_path = PathBuf::from(format!("{}.lock", self.path.display()));
        // After Ctrl+C one of our hooks may need a moment to let go of it.
        let started = std::time::Instant::now();
        let mut lock = loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Err(error)
                    if (error.kind() == std::io::ErrorKind::AlreadyExists
                        // Windows, while the lock is just being removed.
                        || cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied)
                        && started.elapsed().as_secs() < 5 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                lock => break lock,
            }
        }
        .context("Git is busy, so the earlier staged selection was not put back")?;
        let result = (|| -> Result<()> {
            match &self.before {
                Some(bytes) => {
                    if let Ok(meta) = fs::metadata(&self.path) {
                        lock.set_permissions(meta.permissions())?;
                    }
                    lock.write_all(bytes)?;
                    lock.sync_all()?;
                    drop(lock);
                    fs::rename(&lock_path, &self.path)?;
                }
                None => {
                    drop(lock);
                    fs::remove_file(&self.path)?;
                    fs::remove_file(&lock_path)?;
                }
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&lock_path);
        }
        result
    }
}

/// Options before `--`, with short ones taken apart: `-pm x` gives p and m.
fn has_option(args: &[std::ffi::OsString], short: Option<char>, long: &[&str]) -> bool {
    let mut value = false;
    for arg in args {
        let text = arg.to_string_lossy();
        if std::mem::take(&mut value) {
            continue;
        }
        if text == "--" {
            break;
        }
        if text.starts_with("--") {
            let name = text.split('=').next().unwrap_or_default();
            if long.contains(&name) {
                return true;
            }
            value = matches!(
                text.as_ref(),
                "--message" | "--file" | "--author" | "--date" | "--template" | "--trailer"
            );
        } else if let Some(flags) = text.strip_prefix('-') {
            for (at, flag) in flags.char_indices() {
                if Some(flag) == short {
                    return true;
                }
                if matches!(flag, 'm' | 'F' | 'C' | 'c' | 't' | 'S' | 'u') {
                    value = !matches!(flag, 'S' | 'u') && at + 1 == flags.len();
                    break;
                }
            }
        }
    }
    false
}

/// Automatic staging would mark a conflict as solved with its markers inside.
fn refuse_open_conflicts(repo: &Repo) -> Result<()> {
    let output = repo.git(&["diff", "--name-only", "--diff-filter=U", "-z"])?;
    for name in output.stdout.split(|byte| *byte == 0) {
        if name.is_empty() {
            continue;
        }
        let name = String::from_utf8_lossy(name);
        let bytes = fs::read(repo.root.join(name.as_ref())).unwrap_or_default();
        let has = |marker: &[u8]| bytes.split(|b| *b == b'\n').any(|l| l.starts_with(marker));
        ensure!(
            !(has(b"<<<<<<< ") && has(b">>>>>>> ")),
            "nothing was committed: {name} still has unsolved conflict lines (<<<<<<< and >>>>>>>)"
        );
    }
    Ok(())
}

/// Shared CLI/UI commit orchestration. ExistingIndex never stages unrelated
/// work: Git constructs its index, then mandatory hooks strip marker bytes.
pub fn execute_commit(
    repo: Repo,
    executable: &Path,
    args: Vec<std::ffi::OsString>,
    stage: StagePolicy,
    no_verify: bool,
    capture_output: bool,
) -> Result<CommitOutcome> {
    use std::ffi::OsString;
    let mut commands = Vec::new();
    let log = repo.store.clone();
    if let Err(error) = LoopStore::try_open(repo.clone(), std::time::Duration::from_secs(5))
        .and_then(|store| store.context("another Paradox command is busy"))
        .and_then(|mut store| store.capture(&[]).map(|_| ()))
    {
        crate::store::tell_unkept(&log, &error);
    }
    let existing_index = matches!(stage, StagePolicy::ExistingIndex);
    let may_be_empty = has_option(&args, None, &["--amend", "--allow-empty"]);
    let preview = has_option(
        &args,
        None,
        &[
            "--dr",
            "--dry",
            "--dry-",
            "--dry-r",
            "--dry-ru",
            "--dry-run",
            "--short",
            "--porcelain",
            "--long",
        ],
    );
    // With -p and --interactive the person picks the changes themselves.
    let picking = has_option(&args, Some('p'), &["--patch", "--interactive"]);
    // Before anything is staged: without hooks there will be no commit.
    let temporary = mandatory_hooks(&repo, executable, no_verify)?;
    let before_editor = temporary.path().join("staged-before-editor");
    let mut selection = None;
    if let StagePolicy::Auto { paths, options } = stage
        && !picking
    {
        if std::env::var_os("GIT_INDEX_FILE").is_none() {
            note_staged(&temporary.path().join("prepare-commit-msg"), &before_editor)?;
        }
        refuse_open_conflicts(&repo)?;
        refuse_new_secrets(&repo, &paths, &options)?;
        // Ctrl+C reaches Git as well. Stay until it has ended, to put the
        // person's own staging back.
        crate::git::outlive_ctrl_c();
        let staged = selection.insert(StagedSelection::remember(&repo)?);
        let mut add = repo.globals.clone();
        add.extend([OsString::from("add"), OsString::from("-A")]);
        add.extend(options);
        if !paths.is_empty() {
            add.push("--".into());
            add.extend(paths);
        }
        let record = commit_command(crate::git::command(&add), capture_output)?;
        let code = record.exit_code;
        commands.push(record);
        if code != 0 || crate::git::ctrl_c_pressed() {
            staged.restore()?;
            return Ok(CommitOutcome {
                code: if code == 0 { 130 } else { code },
                commands,
            });
        }
    }
    let hook_option = format!("core.hooksPath={}", temporary.path().display());
    let mut command = if existing_index {
        let mut command = repo.command(&["-c", &hook_option, "commit"]);
        command.args(args);
        command
    } else {
        let mut all = repo.globals.clone();
        all.extend([
            OsString::from("-c"),
            hook_option.into(),
            OsString::from("commit"),
        ]);
        all.extend(args);
        crate::git::command(&all)
    };
    if may_be_empty {
        command.env(MAY_BE_EMPTY, "1");
    }
    let record = if crate::git::ctrl_c_pressed() {
        Err(anyhow::anyhow!("stopped before the commit"))
    } else {
        commit_command(command, capture_output)
    };
    // Git can also be stopped after it made the commit, in a hook after it.
    // What was staged then belongs to the commit and must not come back.
    let committed = selection.is_some()
        && match settled(|| repo.clone().refreshed_head()) {
            Ok(now) => now.head != repo.head,
            Err(error) => {
                eprintln!(
                    "paradox: could not see whether the commit was made, so what is staged stays: {error:#}"
                );
                true
            }
        };
    if !committed
        && (preview || !record.as_ref().is_ok_and(|record| record.exit_code == 0))
        && let Some(selection) = &selection
    {
        // While the editor was open the person may have staged something in
        // another window. Taking our staging back would take theirs along.
        let theirs = match fs::read(&before_editor) {
            Ok(before) => settled(|| repo.git(&["ls-files", "--stage", "-z"]))
                .is_ok_and(|now| now.stdout != before),
            Err(_) => false,
        };
        if theirs {
            crate::store::log_at(
                &log,
                "the commit was given up, but other changes were staged meanwhile; all stay staged",
            );
        } else {
            selection.restore()?;
        }
    }
    let record = record?;
    let code = record.exit_code;
    commands.push(record);
    if code == 0
        && !preview
        && let Ok(updated) = Repo::discover(&repo.globals)
        && let Err(error) = LoopStore::try_open(updated, std::time::Duration::from_secs(3))
            .and_then(|store| store.context("another Paradox command is busy"))
            .and_then(|mut store| store.purge().map(|_| ()))
    {
        crate::store::log_at(&log, &format!("post-commit purge: {error:#}"));
    }
    Ok(CommitOutcome { code, commands })
}

/// A second Ctrl+C stops the Git that is asked here too. Ask again then.
fn settled<T>(ask: impl Fn() -> Result<T>) -> Result<T> {
    for _ in 0..3 {
        if let Ok(answer) = ask() {
            return Ok(answer);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    ask()
}

/// Let the last hook before the editor write down what is staged. Git may use
/// an index of its own for the commit; the person's `git add` uses the real one.
fn note_staged(hook: &Path, into: &Path) -> Result<()> {
    let into = into
        .to_str()
        .context("temporary path must be UTF-8")?
        .replace('\\', "/");
    let note = format!(
        "#!/bin/sh\n(unset GIT_INDEX_FILE; cd \"$(git rev-parse --show-toplevel)\" && git ls-files --stage -z) > {0}.part 2>/dev/null && mv {0}.part {0}\n",
        crate::setup::shell_quote(&into)
    );
    let script = fs::read_to_string(hook)?;
    let rest = script
        .strip_prefix("#!/bin/sh\n")
        .context("unexpected commit hook")?;
    fs::write(hook, note + rest)?;
    Ok(())
}

pub struct MisplacedNote {
    /// Inside the project, with `/` between folders.
    pub path: String,
    pub used: &'static str,
    pub right: &'static str,
}

/// Notes that the newest commit brought in because they were written the wrong
/// way for their kind of file. A line that was there before is not one.
pub fn misplaced_notes(repo: &Repo) -> Result<Vec<MisplacedNote>> {
    let output = repo.git(&[
        "diff-tree",
        "--root",
        "--no-commit-id",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--find-renames",
        "--diff-filter=AMR",
        "HEAD",
    ])?;
    let blob = |oid: &str| repo.git(&["cat-file", "blob", oid]).map(|o| o.stdout);
    let mut found = Vec::new();
    let mut records = output.stdout.split(|byte| *byte == 0);
    while let Some(header) = records.next() {
        if header.is_empty() {
            continue;
        }
        let header = std::str::from_utf8(header)?;
        let fields: Vec<_> = header.split_ascii_whitespace().collect();
        ensure!(fields.len() == 5, "invalid Git record");
        let mut name = records.next().context("invalid Git record")?;
        if fields[4].starts_with('R') {
            name = records.next().context("invalid Git record")?;
        }
        let (Ok(name), true) = (std::str::from_utf8(name), fields[1].starts_with("100")) else {
            continue;
        };
        // The file in the folder tells cheaply that there is nothing to see.
        let path = Path::new(name);
        let on_disk = repo.root.join(path);
        if !fs::symlink_metadata(&on_disk).is_ok_and(|meta| meta.is_file()) {
            continue;
        }
        let mut start = Vec::new();
        let Ok(file) = fs::File::open(on_disk) else {
            continue;
        };
        file.take(4096).read_to_end(&mut start)?;
        if crate::message::misplaced(path, &start).is_none() {
            continue;
        }
        let committed = blob(fields[3])?;
        let Some((used, right)) = crate::message::misplaced(path, &committed) else {
            continue;
        };
        if !fields[2].bytes().all(|digit| digit == b'0')
            && crate::message::misplaced(path, &blob(fields[2])?).is_some()
        {
            continue;
        }
        found.push(MisplacedNote {
            path: name.into(),
            used,
            right,
        });
    }
    Ok(found)
}

const MAY_BE_EMPTY: &str = "PARADOX_MAY_BE_EMPTY";

/// Git decides that there is something to commit before the notes are taken
/// out. When notes were all there was, an empty commit would be left over.
pub fn only_notes_were_staged(repo: &Repo) -> Result<bool> {
    let busy = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ];
    if std::env::var_os(MAY_BE_EMPTY).is_some()
        || repo.head.is_empty()
        || busy.iter().any(|name| repo.git_dir.join(name).exists())
    {
        return Ok(false);
    }
    let status = repo
        .background(&[
            "diff",
            "--cached",
            "--quiet",
            "--no-ext-diff",
            "--ignore-submodules=none",
            "HEAD",
        ])
        .status()?;
    Ok(status.success())
}

/// Keep the returned directory alive until Git and its sequencer children exit.
/// Each native commit hook runs its original first, then mandatory index-only
/// stripping. prepare-commit-msg also covers sequencer commits using no-verify.
pub fn mandatory_hooks(
    repo: &Repo,
    executable: &Path,
    no_verify: bool,
) -> Result<tempfile::TempDir> {
    build_mandatory_hooks(repo, executable, no_verify, false)
}

/// A sequencer can select its tree before prepare-commit-msg runs.
pub fn mandatory_rebase_hooks(repo: &Repo, executable: &Path) -> Result<tempfile::TempDir> {
    build_mandatory_hooks(repo, executable, false, true)
}

/// A folder whose programs may run. Some computers forbid that for temporary
/// folders; Git then skips all hooks and would commit private notes.
fn hook_folder(places: &[PathBuf]) -> Result<tempfile::TempDir> {
    for place in places {
        let Ok(folder) = tempfile::Builder::new()
            .prefix("paradox-commit-hooks-")
            .tempdir_in(place)
        else {
            continue;
        };
        if programs_run_in(folder.path())? {
            return Ok(folder);
        }
    }
    anyhow::bail!(
        "nothing was committed: no folder was found in which Git hooks can run, so private notes could not be kept out"
    )
}

#[cfg(unix)]
fn programs_run_in(folder: &Path) -> Result<bool> {
    let probe = folder.join("probe");
    fs::write(&probe, "#!/bin/sh\nexit 0\n")?;
    crate::setup::executable(&probe)?;
    let mut ran = false;
    for _ in 0..20 {
        match std::process::Command::new(&probe).status() {
            // Another thread is just starting a program and still holds the file.
            Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => {
                ran = result.is_ok_and(|status| status.success());
                break;
            }
        }
    }
    fs::remove_file(probe)?;
    Ok(ran)
}
#[cfg(not(unix))]
fn programs_run_in(_folder: &Path) -> Result<bool> {
    Ok(true)
}

fn build_mandatory_hooks(
    repo: &Repo,
    executable: &Path,
    no_verify: bool,
    rebase: bool,
) -> Result<tempfile::TempDir> {
    let temporary = hook_folder(&[std::env::temp_dir(), repo.git_dir.clone()])?;
    let hooks = crate::setup::hooks_dir(repo)?;
    if hooks.is_dir() {
        for entry in fs::read_dir(&hooks)? {
            let entry = entry?;
            if !crate::setup::runnable(&entry.path()) {
                continue;
            }
            let name = entry.file_name();
            if name == "pre-commit"
                || name == "post-commit"
                || name == "commit-msg"
                || name == "prepare-commit-msg"
            {
                continue;
            }
            let script = crate::setup::hook_script(executable, Some(&entry.path()), None)?;
            let path = temporary.path().join(name);
            fs::write(&path, script)?;
            crate::setup::executable(&path)?;
        }
    }
    for event in [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
    ] {
        let previous = hooks.join(event);
        let previous = crate::setup::runnable(&previous).then_some(previous);
        let previous = if no_verify && matches!(event, "pre-commit" | "commit-msg") {
            None
        } else {
            previous.as_deref()
        };
        let mandatory_event = if event == "post-commit" {
            "post-commit"
        } else {
            "pre-commit"
        };
        let script = if rebase && event == "prepare-commit-msg" {
            let strip = format!(
                "{} loop --hook pre-commit",
                crate::setup::shell_quote(
                    executable.to_str().context("binary path must be UTF-8")?
                )
            );
            let original = crate::setup::hook_script(executable, previous, None)?;
            let reject = "echo 'paradox: rebase prepare hook changed the staged tree; stopped before committing. The hook may have changed the index; inspect git diff --cached and resolve in the terminal.' >&2; exit 1";
            format!(
                "#!/bin/sh\nparadox_tree=$(git write-tree) || exit $?\n{strip} || exit $?\n[ \"$paradox_tree\" = \"$(git write-tree)\" ] || {{ {reject}; }}\n{original}\n[ \"$paradox_tree\" = \"$(git write-tree)\" ] || {{ {reject}; }}\nexec {strip}\n"
            )
        } else {
            crate::setup::hook_script(executable, previous, Some(mandatory_event))?
        };
        let path = temporary.path().join(event);
        fs::write(&path, script)?;
        crate::setup::executable(&path)?;
    }
    Ok(temporary)
}

/// Read staged header lines without changing the index, objects, or worktree.
pub fn staged_marker_paths(repo: &Repo) -> Result<Vec<String>> {
    let mut command = repo.command(&[
        "diff",
        "--cached",
        "--raw",
        "--no-abbrev",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
    ]);
    command.env("GIT_OPTIONAL_LOCKS", "0");
    let output = crate::git::output_bounded(command, None, 8_388_608)?;
    ensure!(output.status.success(), "could not inspect staged markers");
    let mut records = output.stdout.split(|byte| *byte == 0);
    let mut paths = Vec::new();
    while let Some(header) = records.next() {
        if header.is_empty() {
            continue;
        }
        let name = records.next().context("invalid staged Git record")?;
        let fields: Vec<_> = std::str::from_utf8(header)?
            .split_ascii_whitespace()
            .collect();
        ensure!(fields.len() == 5, "invalid staged Git header");
        if !matches!(fields[1], "100644" | "100755") {
            continue;
        }
        let name = String::from_utf8_lossy(name);
        let name = name.as_ref();
        if Path::new(name)
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let mut child = repo
            .command(&["cat-file", "blob", fields[3]])
            .stdout(Stdio::piped())
            .spawn()?;
        let result = (|| -> Result<Vec<u8>> {
            let mut reader = BufReader::new(child.stdout.take().context("missing blob output")?);
            Ok(note_lines(&mut reader)?.unwrap_or_else(|| b"\n".to_vec()))
        })();
        if result.as_ref().is_ok_and(Vec::is_empty) {
            ensure!(child.wait()?.success(), "could not inspect staged blob");
        } else {
            let _ = child.kill();
            let _ = child.wait();
        }
        if crate::message::marker_range(Path::new(name), &result?).is_some() {
            paths.push(name.to_owned());
        }
    }
    Ok(paths)
}

fn index_path(repo: &Repo) -> Result<PathBuf> {
    let output = repo.git(&["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
    Ok(PathBuf::from(
        std::str::from_utf8(&output.stdout)?.trim_end_matches(['\r', '\n']),
    ))
}

/// The line that can hold a note, and a script's first line before it. None if
/// the file starts with a very long line that is no note.
fn note_lines(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut prefix = Vec::new();
    for line in 0..2 {
        let start = prefix.len();
        Read::by_ref(reader)
            .take(65_537)
            .read_until(b'\n', &mut prefix)?;
        let value = &prefix[start..];
        if value.len() > 65_536 {
            let possible = [
                b"//>".as_slice(),
                b"#>",
                b"--",
                b";>",
                b"%>",
                b"/*>",
                b"<!-->",
                b"#!",
            ]
            .iter()
            .any(|p| value.starts_with(p));
            ensure!(
                !possible,
                "message line exceeds 64 KiB; shorten it before committing"
            );
            return Ok(None);
        }
        let first = value.strip_suffix(b"\n").unwrap_or(value);
        let first = first.strip_suffix(b"\r").unwrap_or(first);
        if line == 1 || !(first.starts_with(b"#!") || first == b"<?php") {
            break;
        }
    }
    Ok(Some(prefix))
}

/// One `git cat-file` that answers for many files. Starting one for each of a
/// thousand files takes many seconds.
struct Contents<'a> {
    repo: &'a Repo,
    running: Option<(
        std::process::Child,
        std::process::ChildStdin,
        BufReader<std::process::ChildStdout>,
    )>,
}
impl Drop for Contents<'_> {
    fn drop(&mut self) {
        self.stop();
    }
}
impl Contents<'_> {
    fn stop(&mut self) {
        if let Some((mut child, input, output)) = self.running.take() {
            drop((input, output));
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Whether the staged file starts with a note that has to be taken out.
    fn has_note(&mut self, path: &Path, oid: &str) -> Result<bool> {
        if self.running.is_none() {
            let mut child = self
                .repo
                .command(&["cat-file", "--batch"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let input = child.stdin.take().context("missing Git input")?;
            let output = BufReader::new(child.stdout.take().context("missing Git output")?);
            self.running = Some((child, input, output));
        }
        let (_, input, output) = self.running.as_mut().context("Git is not running")?;
        input.write_all(format!("{oid}\n").as_bytes())?;
        input.flush()?;
        let mut header = String::new();
        Read::by_ref(output).take(256).read_line(&mut header)?;
        let fields: Vec<_> = header.split_ascii_whitespace().collect();
        ensure!(
            fields.len() == 3 && fields[0] == oid && fields[1] == "blob",
            "Git could not read staged content"
        );
        let size: u64 = fields[2].parse()?;
        let mut body = Read::by_ref(output).take(size);
        let prefix = note_lines(&mut body)?;
        if body.limit() > 8_388_608 {
            // Quicker to start again than to read a huge file to its end.
            self.stop();
        } else {
            std::io::copy(&mut body, &mut std::io::sink())?;
            let mut end = [0];
            output.read_exact(&mut end)?;
            ensure!(end == *b"\n", "Git could not read staged content");
        }
        Ok(prefix.is_some_and(|prefix| crate::message::marker_range(path, &prefix).is_some()))
    }
}

/// Stream the body through Git; memory is bounded by two permitted header lines.
fn stripped_blob(repo: &Repo, path: &Path, oid: &str) -> Result<Option<String>> {
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        return Ok(None);
    }
    let mut source = repo
        .command(&["cat-file", "blob", oid])
        .stdout(Stdio::piped())
        .spawn()?;
    let result = (|| -> Result<Option<String>> {
        let mut reader = BufReader::new(source.stdout.take().context("missing blob output")?);
        let Some(prefix) = note_lines(&mut reader)? else {
            return Ok(None);
        };
        let Some(range) = crate::message::marker_range(path, &prefix) else {
            return Ok(None);
        };
        // A new note often stands above an older one. Both are private.
        let mut rest = prefix[range.end..].to_vec();
        loop {
            while let Some(next) = crate::message::marker_range(path, &rest)
                && next.start == 0
            {
                rest.drain(next);
            }
            if !rest.is_empty()
                || Read::by_ref(&mut reader)
                    .take(65_537)
                    .read_until(b'\n', &mut rest)?
                    == 0
            {
                break;
            }
        }
        let mut hash = repo
            .command(&["hash-object", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let write = (|| -> Result<()> {
            let mut input = hash.stdin.take().context("missing hash input")?;
            input.write_all(&prefix[..range.start])?;
            input.write_all(&rest)?;
            std::io::copy(&mut reader, &mut input)?;
            Ok(())
        })();
        if let Err(error) = write {
            let _ = hash.kill();
            let _ = hash.wait();
            return Err(error);
        }
        let output = hash.wait_with_output()?;
        ensure!(
            output.status.success(),
            "Git could not write stripped content"
        );
        ensure!(
            source.wait()?.success(),
            "Git could not read staged content"
        );
        let oid = std::str::from_utf8(&output.stdout)?.trim().to_string();
        ensure!(
            matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid Git object ID"
        );
        Ok(Some(oid))
    })();
    let _ = source.kill();
    let _ = source.wait();
    result
}

/// Native Git lock convention plus an alternate index makes stripping all-or-nothing.
pub fn strip_staged(repo: &Repo) -> Result<usize> {
    Ok(strip_staged_files(repo)?.len())
}

/// The names of the files a note was taken out of.
pub fn strip_staged_files(repo: &Repo) -> Result<Vec<String>> {
    strip_index(repo, false)
}

/// After a commit of chosen files Git stages them as they are on disk, with
/// their notes. Files that were not part of the commit keep what was staged.
pub fn strip_committed(repo: &Repo) -> Result<usize> {
    Ok(strip_index(repo, true)?.len())
}

/// Copies of the index that a killed commit left behind.
fn clear_leftovers(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.metadata().is_ok_and(|meta| {
            meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600)
        });
        if old
            && entry
                .file_name()
                .to_string_lossy()
                .starts_with("paradox-index-")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn strip_index(repo: &Repo, committed_only: bool) -> Result<Vec<String>> {
    let path = index_path(repo)?;
    crate::blob::reject_link(&path)?;
    let lock_path = PathBuf::from(format!("{}.lock", path.display()));
    let lock = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .context("Git index is locked; retry after the other Git operation finishes")?;
    let result = (|| -> Result<Vec<String>> {
        let parent = path.parent().context("missing index parent")?;
        clear_leftovers(parent);
        let mut temporary = tempfile::Builder::new()
            .prefix("paradox-index-")
            .tempfile_in(parent)?;
        if path.exists() {
            std::io::copy(&mut fs::File::open(&path)?, &mut temporary)?;
        }
        temporary.as_file().sync_all()?;
        let empty = temporary.as_file().metadata()?.len() == 0;
        // Git replaces this file, which some Windows drives refuse while it is
        // open here.
        let temporary = temporary.into_temp_path();
        if empty {
            let status = repo
                .command(&["read-tree", "--empty"])
                .env("GIT_INDEX_FILE", &*temporary)
                .status()?;
            ensure!(status.success(), "could not initialize temporary Git index");
        }
        let output = repo
            .command(&[
                "diff",
                "--cached",
                "--raw",
                "--no-abbrev",
                "-z",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
            ])
            .env("GIT_INDEX_FILE", &*temporary)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()?;
        ensure!(output.status.success(), "could not read staged changes");
        let mut records = output.stdout.split(|b| *b == 0);
        let mut updates = Vec::new();
        let mut names = Vec::new();
        let mut contents = Contents {
            repo,
            running: None,
        };
        while let Some(header) = records.next() {
            if header.is_empty() {
                continue;
            }
            let name = records.next().context("invalid staged Git record")?;
            let fields: Vec<_> = std::str::from_utf8(header)?
                .split_ascii_whitespace()
                .collect();
            ensure!(fields.len() == 5, "invalid staged Git header");
            if !matches!(fields[1], "100644" | "100755") {
                continue;
            }
            // Git file names are bytes; only the ending matters for the note.
            let shown = String::from_utf8_lossy(name).into_owned();
            if shown.to_ascii_lowercase().ends_with(".json")
                || !contents.has_note(Path::new(&shown), fields[3])?
            {
                continue;
            }
            if let Some(oid) = stripped_blob(repo, Path::new(&shown), fields[3])? {
                if committed_only && oid != fields[2] {
                    continue;
                }
                updates.extend_from_slice(format!("{} {oid}\t", fields[1]).as_bytes());
                updates.extend_from_slice(name);
                updates.push(0);
                names.push(shown);
            }
        }
        if names.is_empty() {
            return Ok(names);
        }
        let mut update = repo
            .command(&["update-index", "-z", "--index-info"])
            .env("GIT_INDEX_FILE", &*temporary)
            .stdin(Stdio::piped())
            .spawn()?;
        let write = update
            .stdin
            .take()
            .context("missing index input")?
            .write_all(&updates);
        if let Err(error) = write {
            let _ = update.kill();
            let _ = update.wait();
            return Err(error.into());
        }
        ensure!(update.wait()?.success(), "could not stage stripped content");
        crate::fault("before_strip_index_replace");
        // update-index replaced the pathname; the original tempfile handle
        // still refers to its previous inode. Sync the updated index itself.
        let updated = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&*temporary)?;
        if let Ok(meta) = fs::metadata(&path) {
            updated.set_permissions(meta.permissions())?;
        }
        updated.sync_all()?;
        drop(updated);
        // tempfile's persist uses atomic replacement on Windows as well as Unix.
        // Interrupted, Git may already have ended and given up its own lock.
        ensure!(!crate::git::ctrl_c_pressed(), "stopped before the commit");
        temporary.persist(&path).map_err(|e| e.error)?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(names)
    })();
    // Keep our lock pathname occupied through replacement and directory fsync.
    // Cleanup cannot unlink a lock acquired by a following Git operation.
    drop(lock);
    let _ = fs::remove_file(&lock_path);
    result
}

#[derive(Clone)]
struct FileRetention {
    touches: Vec<(String, i64)>,
    ordered_times: bool,
}

fn file_retention(repo: &Repo, path: &str, commits: usize) -> Result<FileRetention> {
    let output = crate::git::output_bounded(
        repo.command(&[
            "--literal-pathspecs",
            "log",
            "--no-show-signature",
            "--no-notes",
            "-z",
            "--format=%H%x00%ct",
            &format!("--max-count={}", commits.saturating_add(129)),
            "HEAD",
            "--",
            path,
        ]),
        None,
        1_048_576,
    )?;
    ensure!(output.status.success(), "file history lookup failed");
    let mut fields: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
    if fields.last() == Some(&b"".as_slice()) {
        fields.pop();
    }
    ensure!(
        fields.len().is_multiple_of(2),
        "invalid file history records"
    );
    let touches = fields
        .as_chunks::<2>()
        .0
        .iter()
        .map(|row| {
            Ok((
                std::str::from_utf8(row[0])?.to_owned(),
                std::str::from_utf8(row[1])?
                    .parse::<i64>()?
                    .saturating_mul(1000),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let ordered_times = touches.windows(2).all(|pair| pair[0].1 >= pair[1].1);
    Ok(FileRetention {
        touches,
        ordered_times,
    })
}

fn loop_file_base(repo: &Repo, path: &str, head: &str) -> Result<Option<String>> {
    if !matches!(head.len(), 40 | 64) || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Ok(None);
    }
    let output = crate::git::output_bounded(
        repo.command(&[
            "--literal-pathspecs",
            "log",
            "--no-show-signature",
            "--no-notes",
            "--format=%H",
            "--max-count=1",
            head,
            "--",
            path,
        ]),
        None,
        65_536,
    )?;
    if !output.status.success() {
        return Ok(None);
    }
    let sha = std::str::from_utf8(&output.stdout)?.trim();
    Ok((!sha.is_empty()).then(|| sha.to_owned()))
}

impl LoopStore {
    /// Per-file OR-retention. A loop's recorded HEAD precedes its resulting
    /// commit, so its latest file-touch baseline is mapped to the following
    /// file commit's edit window. Unrelated repository commits never age it.
    pub fn purge(&mut self) -> Result<usize> {
        if self.config.retention_commits == 0 {
            return Ok(0);
        }
        self.repo = self.repo.clone().refreshed_head()?;
        if self.repo.head.is_empty() {
            return Ok(0);
        }
        let commits = self.config.retention_commits.max(3);
        // An extreme compatibility setting means retaining more, never an
        // unbounded history query or a weakened mandatory three-file window.
        if commits > 100_000 {
            return Ok(0);
        }
        let age_ms = self.config.retention_hours.saturating_mul(3_600_000);
        let age_cutoff =
            crate::store::now()?.saturating_sub(i64::try_from(age_ms).unwrap_or(i64::MAX));
        let rows = self.index.prepare("SELECT id,path,head_sha,ts,pinned FROM loops WHERE worktree=?1 ORDER BY path,ts DESC,id DESC")?
            .query_map([&self.repo.worktree], |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,i64>(3)?,row.get::<_,bool>(4)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut histories: std::collections::HashMap<String, Option<FileRetention>> =
            std::collections::HashMap::new();
        let mut bases: std::collections::HashMap<(String, String), Option<String>> =
            std::collections::HashMap::new();
        let mut position = 0usize;
        let mut previous_path = String::new();
        let mut remove = Vec::new();
        for (id, path, head, ts, pinned) in rows {
            if path != previous_path {
                position = 0;
                previous_path.clone_from(&path);
            }
            position = position.saturating_add(1);
            if pinned || position <= self.config.retention_min_loops || ts >= age_cutoff {
                continue;
            }
            if let std::collections::hash_map::Entry::Vacant(entry) = histories.entry(path.clone())
            {
                let history = match file_retention(&self.repo, &path, commits) {
                    Ok(history) => Some(history),
                    Err(error) => {
                        self.log(&format!(
                            "retention kept ambiguous history for {path:?}: {error:#}"
                        ));
                        None
                    }
                };
                entry.insert(history);
            }
            let Some(history) = histories.get(&path).and_then(Option::as_ref) else {
                continue;
            };
            let Some((_, latest_time)) = history.touches.first() else {
                continue;
            };
            // Git timestamps have one-second precision. Equality, clock skew,
            // rewritten/missing history, and a bounded history miss retain data.
            if ts >= *latest_time || !history.ordered_times || history.touches.len() <= commits {
                continue;
            }
            let key = (path.clone(), head.clone());
            bases
                .entry(key.clone())
                .or_insert_with(|| loop_file_base(&self.repo, &path, &head).unwrap_or_default());
            let Some(base) = bases.get(&key).and_then(Option::as_ref) else {
                continue;
            };
            let Some(index) = history.touches.iter().position(|(sha, _)| sha == base) else {
                continue;
            };
            // Last N commits plus their preceding baseline cover all loops
            // made before the oldest retained commit, not just post-commit HEADs.
            if index <= commits {
                continue;
            }
            if ts >= history.touches[index].1 && ts < history.touches[commits].1 {
                remove.push(id);
            }
        }
        self.index.execute_batch("BEGIN IMMEDIATE")?;
        let result = (|| -> Result<()> {
            for id in &remove {
                self.index.execute(
                    "DELETE FROM loops WHERE id=?1 AND worktree=?2 AND pinned=0",
                    rusqlite::params![id, self.repo.worktree],
                )?;
                crate::fault("during_purge");
            }
            self.index.execute("DELETE FROM blobs WHERE hash NOT IN (SELECT blob_hash FROM loops WHERE blob_hash IS NOT NULL)", [])?;
            self.index.execute("UPDATE meta SET value=(SELECT COALESCE(SUM(stored_size),0) FROM blobs) WHERE key='blob_bytes'", [])?;
            Ok(())
        })();
        if let Err(error) = result {
            self.index.execute_batch("ROLLBACK")?;
            return Err(error);
        }
        self.index.execute_batch("COMMIT")?;
        crate::fault("after_purge_commit");
        self.gc()?;
        Ok(remove.len())
    }
}

#[cfg(test)]
mod reason {
    fn says(stdout: &str, stderr: &str) -> String {
        super::CommandRecord {
            argv: Vec::new(),
            exit_code: 2,
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
        .reason()
    }

    #[test]
    fn a_failed_command_names_gits_own_reason() {
        assert_eq!(
            says(
                "",
                "error: Your local changes would be overwritten:\n\ta.ts\nMerge failed.\nhint: x\n"
            ),
            "error: Your local changes would be overwritten: a.ts"
        );
        assert_eq!(
            says(
                "CONFLICT in a.ts\nAutomatic merge failed; fix conflicts\n",
                ""
            ),
            "Automatic merge failed; fix conflicts"
        );
        assert_eq!(
            says(
                "",
                "paradox: left your private note out of the commit: a.ts\nToo short.\n"
            ),
            "Too short."
        );
        assert_eq!(says("", ""), "Git stopped with code 2");
    }
}
