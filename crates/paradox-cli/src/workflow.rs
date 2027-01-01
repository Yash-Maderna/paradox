use anyhow::{Context, Result, ensure};
use paradox_core::{repo::Repo, store::LoopStore};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A busy store must not keep somebody's commit waiting for long.
fn open_soon(repo: Repo) -> Result<LoopStore> {
    LoopStore::try_open(repo, std::time::Duration::from_secs(3))?
        .context("another Paradox command is busy")
}
fn capture(repo: Repo) {
    let log = repo.store.clone();
    if let Err(error) = open_soon(repo).and_then(|mut s| s.capture(&[]).map(|_| ())) {
        paradox_core::store::tell_unkept(&log, &error);
    }
}
fn purge(globals: &[OsString]) {
    if let Ok(repo) = Repo::discover(globals) {
        let log = repo.store.clone();
        // After `git commit -- file`, Git puts the note back into the index.
        if let Err(error) = paradox_core::commit::strip_committed(&repo) {
            paradox_core::store::log_at(&log, &format!("post-commit index: {error:#}"));
        }
        if let Err(error) = open_soon(repo).and_then(|mut s| s.purge().map(|_| ())) {
            paradox_core::store::log_at(&log, &format!("post-commit purge: {error:#}"));
        }
    }
}

pub fn hook(event: &str, globals: &[OsString]) -> Result<()> {
    match event {
        "pre-commit" => {
            let repo = Repo::discover(globals)?;
            capture(repo.clone());
            // Failure must stop this commit rather than leak a message marker.
            let files = paradox_core::commit::strip_staged_files(&repo)?;
            if !files.is_empty() {
                ensure!(
                    !paradox_core::commit::only_notes_were_staged(&repo)?,
                    "nothing to commit, only private notes changed. A first line such as `//> fix login` stays in your file and out of commits. To amend a commit, use `git commit --amend` without -a"
                );
                let more = files.len().saturating_sub(5);
                let more = if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                };
                eprintln!(
                    "paradox: left your private note out of the commit: {}{more}",
                    files[..files.len().min(5)].join(", ")
                );
            }
        }
        "post-commit" => purge(globals),
        "claude" => {
            let mut bytes = Vec::new();
            std::io::stdin().take(8_388_609).read_to_end(&mut bytes)?;
            ensure!(bytes.len() <= 8_388_608, "AI hook input exceeds 8 MiB");
            let value: serde_json::Value = serde_json::from_slice(&bytes)?;
            let input = &value["tool_input"];
            let mut files = Vec::new();
            if let Some(file) = input["file_path"].as_str() {
                files.push(PathBuf::from(file));
            }
            if let Some(edits) = input["edits"].as_array() {
                for edit in edits {
                    if let Some(file) = edit["file_path"].as_str() {
                        files.push(PathBuf::from(file));
                    }
                }
            }
            files.sort();
            files.dedup();
            if !files.is_empty() {
                let repo = Repo::discover(globals)?;
                match LoopStore::try_open(repo.clone(), std::time::Duration::from_secs(1))? {
                    Some(mut store) => {
                        store.capture(&files)?;
                    }
                    None => paradox_core::pending::enqueue(&repo, &files)?,
                }
            }
        }
        _ => anyhow::bail!("unknown internal hook event"),
    }
    Ok(())
}

pub fn init(args: &[OsString], index: usize) -> Result<i32> {
    let mut rest = Vec::new();
    let mut uninstall = false;
    let mut print_rule = false;
    let mut editor = None;
    let mut guide = None;
    let mut i = index + 1;
    while i < args.len() {
        match args[i].to_str() {
            Some("--uninstall") => uninstall = true,
            Some("--print-agent-rule") => print_rule = true,
            Some("--print-editor-config" | "--guide-path") => {
                let flag = args[i].to_str().context("invalid init flag")?;
                i += 1;
                let value = args.get(i).context("init option requires a value")?;
                if flag == "--guide-path" {
                    guide = Some(PathBuf::from(value));
                } else {
                    editor = Some(value.to_str().context("invalid editor name")?.to_string());
                }
            }
            _ => rest.push(args[i].clone()),
        }
        i += 1;
    }
    if print_rule || editor.is_some() {
        ensure!(
            !uninstall && rest.is_empty(),
            "printing cannot be combined with setup options"
        );
        if print_rule {
            print!("{}", paradox_core::setup::agent_rule(guide.as_deref()));
        }
        if let Some(editor) = editor {
            println!("{}", paradox_core::setup::editor_config(&editor)?);
        }
        return Ok(0);
    }
    ensure!(guide.is_none(), "--guide-path requires --print-agent-rule");
    let mut globals = args[..index].to_vec();
    let there = Repo::discover(&globals);
    // git init's optional directory is the last non-option after value flags.
    let mut target = None;
    let mut skip = false;
    for arg in &rest {
        if skip {
            skip = false;
            continue;
        }
        let text = arg.to_string_lossy();
        if matches!(
            text.as_ref(),
            "--template"
                | "--initial-branch"
                | "-b"
                | "--object-format"
                | "--ref-format"
                | "--separate-git-dir"
        ) {
            skip = true;
        } else if !text.starts_with('-') {
            target = Some(arg.clone());
        }
    }
    if target.as_ref().is_none_or(|target| target == ".")
        && let Err(error) = there
    {
        // A project that Git refuses or cannot read must not get a second one
        // inside it.
        let mut ask = globals.clone();
        ask.extend(["rev-parse", "--git-dir"].map(OsString::from));
        let answer = paradox_core::git::command(&ask)
            .env("LC_ALL", "C")
            .output()
            .map_err(paradox_core::git::cannot_start)?;
        ensure!(
            !answer.status.success()
                && String::from_utf8_lossy(&answer.stderr).contains("not a git repository"),
            "{error:#}"
        );
        // Git says the same about a damaged project, or one whose main part is
        // out of reach.
        let mut folder = std::env::current_dir()?;
        let mut options = globals.iter();
        while let Some(option) = options.next() {
            if option == "-C"
                && let Some(next) = options.next()
            {
                folder.push(next);
            }
        }
        if let Some(broken) = folder
            .ancestors()
            .find(|folder| folder.join(".git").exists())
        {
            anyhow::bail!(
                "nothing was set up: {} already belongs to a Git project that Git cannot open. Git says: {}",
                broken.display(),
                String::from_utf8_lossy(&answer.stderr).trim()
            );
        }
    }
    let created = rest.is_empty() && Repo::discover(&globals).is_err();
    if !rest.is_empty() || created {
        ensure!(!uninstall, "uninstall requires an existing repository");
        let mut command = globals.clone();
        if created {
            command.extend(["-c", "advice.defaultBranchName=false"].map(OsString::from));
        }
        command.push("init".into());
        command.extend(rest.iter().cloned());
        let status = paradox_core::git::command(&command).status()?;
        if !status.success() {
            return Ok(status.code().unwrap_or(1));
        }
        if let Some(target) = target {
            globals.extend([OsString::from("-C"), target]);
        }
    }
    let repo = Repo::discover(&globals)?;
    if uninstall {
        let watched = paradox_core::watch::status(&repo).is_ok_and(|state| state.is_some());
        if !paradox_core::setup::uninstall(repo)? {
            println!("Paradox was only partly removed; see the notes above. Loops retained.");
            return Ok(1);
        }
        println!(
            "Paradox's hooks and its editor and AI settings are removed. Saved versions stay in .git/paradox."
        );
        if watched {
            println!("The watcher still runs. To stop it: paradox watch --stop");
        }
    } else {
        let files = [
            ".vscode/settings.json",
            ".vscode/extensions.json",
            ".claude/settings.json",
        ]
        .map(|name| (name, repo.root.join(name)));
        let before = files.each_ref().map(|(_, path)| std::fs::read(path).ok());
        paradox_core::setup::install(repo, &std::env::current_exe()?)?;
        if created {
            println!("This folder was not a Git project, so Paradox made it one.");
        }
        println!(
            "Paradox is set up. It keeps saves of files that Git tracks:\n  \
             VS Code, Cursor  once the extension \"Run on Save\" (emeraldwalk.runonsave) is installed\n  \
             Claude Code      files changed with its edit tools, not by shell commands\n  \
             anything else    while `paradox watch --background` runs; it stops when nothing happens for a while"
        );
        let changed: Vec<_> = files
            .iter()
            .zip(before)
            .filter(|((_, path), before)| std::fs::read(path).ok() != *before)
            .map(|((name, _), _)| *name)
            .collect();
        if !changed.is_empty() {
            println!(
                "Written in your project: {}. These are settings; commit them or leave them out",
                changed.join(", ")
            );
        }
        if created {
            println!("Git tracks no files here yet. To start: paradox commit -m \"start\"");
        }
    }
    Ok(0)
}

pub fn commit(args: &[OsString], index: usize, file: Option<usize>) -> Result<i32> {
    let globals = paradox_cli::dispatch::global_args(args, file.unwrap_or(index));
    let repo = Repo::discover(globals)?;
    let mut commit_args = Vec::new();
    let mut paths = file.map(|f| vec![args[f].clone()]).unwrap_or_default();
    let mut stage_options = Vec::new();
    let mut pathspec_input = None;
    let mut no_verify = false;
    let mut after_dash = false;
    let mut separator = None;
    let mut i = index + 1;
    while i < args.len() {
        let original = &args[i];
        let normalized;
        let arg = if !after_dash {
            if let Some(text) = original.to_str() {
                if text.starts_with("--no-veri") && "--no-verify".starts_with(text) {
                    no_verify = true;
                    i += 1;
                    continue;
                }
                if (text.starts_with("--veri") && "--verify".starts_with(text))
                    || text == "--no-no-verify"
                {
                    no_verify = false;
                    i += 1;
                    continue;
                }
                if text.starts_with('-') && !text.starts_with("--") {
                    let mut flags = String::from("-");
                    let mut chars = text[1..].chars();
                    while let Some(flag) = chars.next() {
                        if flag == 'n' {
                            no_verify = true;
                            continue;
                        }
                        flags.push(flag);
                        if matches!(flag, 'm' | 'F' | 'C' | 'c' | 't' | 'S' | 'u') {
                            flags.extend(chars);
                            break;
                        }
                    }
                    if flags == "-" && text != "-" {
                        i += 1;
                        continue;
                    }
                    normalized = OsString::from(flags);
                    &normalized
                } else {
                    original
                }
            } else {
                original
            }
        } else {
            original
        };
        let text = arg.to_string_lossy();
        if !after_dash && matches!(text.as_ref(), "-n" | "--no-verify") {
            no_verify = true;
            i += 1;
            continue;
        }
        if !after_dash && text == "--" {
            separator = Some(commit_args.len());
        }
        commit_args.push(arg.clone());
        if after_dash {
            paths.push(arg.clone());
        } else if text == "--" {
            after_dash = true;
        } else if text == "--pathspec-file-nul" || text.starts_with("--pathspec-from-file=") {
            if text == "--pathspec-from-file=-" {
                let temporary = pathspec_stdin()?;
                let replacement = OsString::from(format!(
                    "--pathspec-from-file={}",
                    temporary.path().display()
                ));
                *commit_args.last_mut().context("missing pathspec option")? = replacement.clone();
                stage_options.push(replacement);
                pathspec_input = Some(temporary);
            } else {
                stage_options.push(arg.clone());
            }
        } else if matches!(
            text.as_ref(),
            "-m" | "--message"
                | "-F"
                | "--file"
                | "-C"
                | "--reuse-message"
                | "-c"
                | "--reedit-message"
                | "--author"
                | "--date"
                | "--cleanup"
                | "--fixup"
                | "--squash"
                | "-t"
                | "--template"
                | "--trailer"
                | "--pathspec-from-file"
        ) || (text.starts_with('-') && !text.starts_with("--") && {
            let mut chars = text[1..].chars();
            let mut needs_value = false;
            while let Some(flag) = chars.next() {
                if matches!(flag, 'm' | 'F' | 'C' | 'c' | 't') {
                    needs_value = chars.next().is_none();
                    break;
                }
                if matches!(flag, 'S' | 'u') {
                    break;
                }
            }
            needs_value
        }) {
            i += 1;
            let Some(value) = args.get(i) else {
                eprintln!("paradox: commit option requires a value: {text}");
                return Ok(129); // As Git does.
            };
            commit_args.push(value.clone());
            if text == "--pathspec-from-file" {
                if value == "-" {
                    let temporary = pathspec_stdin()?;
                    let replacement = temporary.path().as_os_str().to_owned();
                    *commit_args.last_mut().context("missing pathspec value")? =
                        replacement.clone();
                    stage_options.extend([arg.clone(), replacement]);
                    pathspec_input = Some(temporary);
                } else {
                    stage_options.extend([arg.clone(), value.clone()]);
                }
            }
        } else if !text.starts_with('-') {
            paths.push(arg.clone());
        }
        i += 1;
    }
    if let Some(file) = file {
        if separator.is_none() {
            separator = Some(commit_args.len());
            commit_args.push("--".into());
        }
        commit_args.push(args[file].clone());
    }
    // An unrecognized Git spelling must not disable our own stripper.
    commit_args.insert(separator.unwrap_or(commit_args.len()), "--verify".into());
    let before = repo.clone();
    let outcome = paradox_core::commit::execute_commit(
        repo,
        &std::env::current_exe()?,
        commit_args,
        paradox_core::commit::StagePolicy::Auto {
            paths,
            options: stage_options,
        },
        no_verify,
        false,
    )?;
    drop(pathspec_input);
    if outcome.code == 0
        && let Err(error) = warn_about_misplaced_notes(&before)
    {
        paradox_core::store::log_at(&before.store, &format!("note check: {error:#}"));
    }
    Ok(outcome.code)
}

/// Only says what happened and how to take it back; nothing is changed.
fn warn_about_misplaced_notes(before: &Repo) -> Result<()> {
    let repo = before.clone().refreshed_head()?;
    if repo.head.is_empty() || repo.head == before.head {
        return Ok(());
    }
    let notes: Vec<_> = paradox_core::commit::misplaced_notes(&repo)?
        .into_iter()
        .filter(|note| !note.path.contains(char::is_control))
        .collect();
    if notes.is_empty() {
        return Ok(());
    }
    let mut again = String::new();
    for note in &notes {
        eprintln!(
            "paradox: the first line of {} was committed too: \"{}\" is not a note in this kind of file. Use \"{}\" there.",
            note.path, note.used, note.right
        );
        // The command has to work from the folder the person is in.
        let path = match Path::new(&note.path).strip_prefix(&repo.prefix) {
            Ok(path) => path.to_string_lossy().replace('\\', "/"),
            Err(_) => format!(":/{}", note.path),
        };
        let plain = |c: char| c.is_alphanumeric() || "/._-:".contains(c);
        again.push(' ');
        if path.chars().all(plain) && !path.starts_with('-') {
            again.push_str(&path);
        } else {
            again.push_str(&paradox_core::setup::shell_quote(&path));
        }
    }
    let line = if notes.len() == 1 {
        "that line"
    } else {
        "those lines"
    };
    eprintln!(
        "To take it back before you push, delete {line} and run:\n  paradox commit --amend --no-edit{again}"
    );
    Ok(())
}

fn pathspec_stdin() -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("paradox-pathspec-")
        .tempfile()?;
    std::io::copy(&mut std::io::stdin().lock(), &mut file)?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Git can pick what a continued rebase commits before any hook runs, so a
/// private note has to be found here. The browser page makes the same check.
pub fn note_in_rebase(args: &[OsString]) -> Option<String> {
    let index = paradox_cli::dispatch::git_subcommand_index(args)?;
    if args[index] != "rebase" || !args[index + 1..].iter().any(|arg| arg == "--continue") {
        return None;
    }
    // Whatever is wrong with the project, Git itself says it better.
    let repo = Repo::discover(&args[..index]).ok()?;
    let notes = paradox_core::commit::staged_marker_paths(&repo).ok()?;
    (!notes.is_empty()).then(|| {
        format!(
            "the rebase was not continued: a private note is staged in {}. Remove that line, stage the file again and continue.",
            notes.join(", ")
        )
    })
}
