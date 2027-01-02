use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use paradox_core::history::{absolute_time, age, clock_time};
use paradox_core::repo::Repo;
use paradox_core::store::{CaptureReport, LoopStore};
use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(about = "List the saved versions of a file")]
struct FileArgs {
    /// The file
    file: PathBuf,
}

#[derive(Parser)]
#[command(
    name = "paradox timeline",
    about = "Choose a recent or uncommitted file and list its saved versions"
)]
struct TimelineArgs {}

struct FileChoice(String);

impl std::fmt::Display for FileChoice {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Escaping is presentation-only: selection retains the exact raw path.
        write!(output, "{:?}", self.0)
    }
}

#[derive(Parser)]
#[command(about = "Compare saved versions, the last commit (HEAD) and the file as it is (working)")]
struct CompareArgs {
    /// The file
    file: PathBuf,
    /// A number from `paradox loops`, a time ago (10m, 2h), HEAD or working
    a: Option<String>,
    /// The same; the file as it is now when left out
    b: Option<String>,
}

#[derive(Parser)]
#[command(about = "Put one file back to an earlier version, or all tracked files back to a time")]
struct RewindArgs {
    /// The file
    file: Option<PathBuf>,
    /// A number from `paradox loops`, a time ago (10m, 2h), HEAD, or undo
    version: Option<String>,
    /// All tracked files, to this local time today or yesterday
    #[arg(long, value_name = "HH:MM", conflicts_with_all = ["file", "version"])]
    at: Option<String>,
    /// Do not ask first
    #[arg(long, requires = "at")]
    yes: bool,
}

#[derive(Parser)]
#[command(about = "Keep a saved version forever (pin), or no longer (unpin)")]
struct PinArgs {
    /// Its number from `paradox loops`
    id: i64,
}

#[derive(Parser)]
#[command(about = "Also save files that Git does not track (track), or no longer (untrack)")]
struct TrackArgs {
    /// Files or folders
    #[arg(required = true)]
    paths: Vec<PathBuf>,
}

fn open(args: &[OsString], index: usize) -> Result<LoopStore> {
    LoopStore::open(Repo::discover(&args[..index])?)
}

/// The help names the command as it is typed.
fn parse<T: Parser>(args: &[OsString]) -> Result<T, clap::Error> {
    let mut args = args.to_vec();
    args[0] = format!("paradox {}", args[0].to_string_lossy()).into();
    T::try_parse_from(args)
}

/// A wrong name must not look like a file without changes.
fn known(store: &LoopStore, path: &str) -> Result<()> {
    let full = store.repo.root.join(path);
    ensure!(!full.is_dir(), "{path:?} is a folder; name one file");
    ensure!(
        std::fs::symlink_metadata(full).is_ok()
            || !store.loops(path)?.is_empty()
            || store.head_version(path).is_ok_and(|head| !head.deleted),
        "there is no file {path:?} here, and no saved version of it"
    );
    Ok(())
}

fn printable(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

fn fallback(store: &mut LoopStore) {
    if let Err(error) = store.capture(&[]) {
        store.log(&format!("fallback scan: {error:#}"));
    }
}

fn colored() -> bool {
    io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").as_deref() != Ok("dumb")
}

fn print_diff(diff: &str) {
    let color = colored();
    for line in diff.split_inclusive('\n') {
        let code = if line.starts_with('+') && !line.starts_with("+++") {
            "32"
        } else if line.starts_with('-') && !line.starts_with("---") {
            "31"
        } else if line.starts_with("@@") {
            "36"
        } else {
            ""
        };
        if color && !code.is_empty() {
            print!("\x1b[{code}m{line}\x1b[0m");
        } else {
            print!("{line}");
        }
    }
}

pub fn available(command: &OsStr) -> bool {
    [
        "loops", "compare", "rewind", "pin", "unpin", "track", "untrack", "timeline",
    ]
    .iter()
    .any(|name| command == *name)
}

pub fn run(args: &[OsString], index: usize) -> i32 {
    match execute(args, index) {
        Ok(()) => 0,
        Err(error) => {
            if let Some(error) = error.downcast_ref::<clap::Error>() {
                let _ = error.print();
                error.exit_code()
            } else {
                eprintln!(
                    "paradox {}: {}",
                    args[index].to_string_lossy(),
                    paradox_core::address::hide_passwords(&format!("{error:#}"))
                );
                1
            }
        }
    }
}

/// A word of a command as the person would have to type it.
fn typed(word: &str) -> String {
    let plain =
        |c: char| c.is_alphanumeric() || "-_./:+,@%".contains(c) || cfg!(windows) && c == '\\';
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else if cfg!(windows) {
        format!("\"{word}\"")
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// The command that goes back to one of the versions listed.
fn way_back(globals: &[OsString], file: &Path) -> Option<String> {
    let mut words = vec!["paradox".to_owned()];
    for word in globals {
        words.push(typed(word.to_str()?));
    }
    let file = file.to_str()?;
    words.push("rewind".into());
    words.push(typed(&if file.starts_with('-') {
        format!("./{file}")
    } else {
        file.to_owned()
    }));
    words.push("NUMBER".into());
    let line = words.join(" ");
    (!line.chars().any(char::is_control)).then_some(line)
}

/// The list can stand in a pager for hours. Nobody may have to wait for that, so
/// the store is closed before anything is printed.
fn print_loops(store: LoopStore, path: &str, globals: &[OsString], file: &Path) -> Result<()> {
    use std::fmt::Write;
    let color = colored();
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    };
    let records = store.listed(path)?;
    let ago: Vec<_> = records.iter().map(|row| age(row.ts)).collect();
    let number = records
        .iter()
        .map(|row| row.id.to_string().len())
        .max()
        .unwrap_or(0)
        .max(5);
    let wide = ago.iter().map(String::len).max().unwrap_or(0).max(7);
    let mut text = String::new();
    writeln!(
        text,
        "{}",
        paint(
            "2",
            &format!("Saved versions of {}, newest first", printable(path))
        )
    )?;
    let heading = format!(
        "{:>number$}  {:<19}  {:<wide$}  What",
        "No.", "Saved at", "Ago"
    );
    writeln!(text, "{}", paint("2", &heading))?;
    for (record, ago) in records.iter().zip(&ago) {
        let what = match record.message.as_str() {
            "before rewind" if record.kind == "safety" => match store.went_back_to(record.id)? {
                Some(version) => format!("before going back to {version}"),
                None => "before going back".into(),
            },
            message => printable(message),
        };
        write!(
            text,
            "{:>number$}  {:<19}  {ago:<wide$}  {what}",
            record.id,
            absolute_time(record.ts)
        )?;
        if record.deleted && record.kind != "deleted" {
            write!(text, " (without this file)")?;
        }
        if record.pinned {
            write!(text, " {}", paint("32", "(kept)"))?;
        }
        writeln!(text)?;
    }
    let end = |text: &mut String| -> Result<()> {
        if !records.is_empty()
            && let Some(line) = way_back(globals, file)
        {
            writeln!(text, "{}", paint("2", &format!("Go back with: {line}")))?;
        }
        Ok(())
    };
    let head = match store.head_version(path) {
        Ok(head) => head,
        // Such as a folder that stands there now. The saved copies still count.
        Err(error) => {
            drop(store);
            writeln!(text, "{:>number$}  not available: {error:#}", "HEAD")?;
            end(&mut text)?;
            print!("{text}");
            return Ok(());
        }
    };
    if store.repo.head.is_empty() {
        writeln!(text, "{:>number$}  no commit yet", "HEAD")?;
    } else {
        writeln!(
            text,
            "{:>number$}  {:<19}  {:<wide$}  last commit{}",
            "HEAD",
            absolute_time(head.ts),
            "",
            if head.deleted {
                " (without this file)"
            } else {
                ""
            }
        )?;
    }
    end(&mut text)?;
    // A list that stays empty must not look like a file that is looked after.
    let full = store.repo.root.join(path);
    let notes = if std::fs::symlink_metadata(&full).is_ok() {
        store
            .not_kept(&[full], &CaptureReport::default())?
            .into_iter()
            // Such a file simply did not change since the last commit.
            .filter(|note| !note.contains("just now"))
            .collect()
    } else {
        Vec::new()
    };
    drop(store);
    print!("{text}");
    for note in notes {
        eprintln!("paradox loops: {note}");
    }
    Ok(())
}

fn execute(args: &[OsString], index: usize) -> Result<()> {
    match args[index].to_str().context("invalid command")? {
        "timeline" => {
            parse::<TimelineArgs>(&args[index..])?;
            let repo = Repo::discover(&args[..index])?;
            let paths = repo.timeline_paths()?;
            if paths.is_empty() {
                println!("No recent or uncommitted tracked files.");
                return Ok(());
            }
            ensure!(
                io::stdin().is_terminal() && io::stderr().is_terminal(),
                "timeline requires an interactive terminal"
            );
            // Discovery never opens the store. An agent/editor must be able to
            // capture while this prompt waits for an arbitrarily long time.
            let choice =
                inquire::Select::new("Choose a file", paths.into_iter().map(FileChoice).collect())
                    .with_page_size(12)
                    .with_help_message(
                        "Type to filter; arrows to move; Enter to list its versions; Esc to cancel",
                    )
                    .prompt();
            let choice = match choice {
                Ok(choice) => choice,
                Err(
                    inquire::InquireError::OperationCanceled
                    | inquire::InquireError::OperationInterrupted,
                ) => {
                    println!("Timeline cancelled.");
                    return Ok(());
                }
                Err(error) => return Err(error.into()),
            };
            let mut store = open(args, index)?;
            // Git returns root-relative paths even under `-C nested`; do not
            // apply the invocation prefix a second time.
            let path = store.repo.relative(&store.repo.root.join(choice.0))?;
            fallback(&mut store);
            // The person stands somewhere in the project, not always at its top.
            let up = store.repo.prefix.components().map(|_| "..");
            let file = up.collect::<PathBuf>().join(&path);
            print_loops(store, &path, &args[..index], &file)?;
        }
        "loops" => {
            let options = parse::<FileArgs>(&args[index..])?;
            let mut store = open(args, index)?;
            let path = store.repo.git_name(store.repo.relative(&options.file)?)?;
            fallback(&mut store);
            // A folder can stand where a file was. Its versions still count.
            if store.loops(&path)?.is_empty() {
                known(&store, &path)?;
            }
            print_loops(store, &path, &args[..index], &options.file)?;
        }
        "compare" => {
            let options = parse::<CompareArgs>(&args[index..])?;
            let mut store = open(args, index)?;
            let path = store.repo.git_name(store.repo.relative(&options.file)?)?;
            store.refresh_git_changes()?;
            // Explicit versions are read before the fallback scan can evict
            // older unpinned content. No working-file write is involved.
            let diff = match (&options.a, &options.b) {
                (None, None) => {
                    fallback(&mut store);
                    store.compare(
                        &path,
                        &store.latest_version(&path)?,
                        &store.resolve(&path, "working")?,
                    )?
                }
                (Some(a), b) => {
                    let diff = store.compare(
                        &path,
                        &store.resolve(&path, a)?,
                        &store.resolve(&path, b.as_deref().unwrap_or("working"))?,
                    )?;
                    fallback(&mut store);
                    diff
                }
                _ => bail!("provide the first version before the second"),
            };
            if diff.is_empty() {
                known(&store, &path)?;
                eprintln!("No differences.");
            }
            drop(store);
            print_diff(&diff);
        }
        "pin" | "unpin" => {
            let options = parse::<PinArgs>(&args[index..])?;
            let mut store = open(args, index)?;
            let pinned = args[index] == "pin";
            // Protect the requested loop before a fallback scan may evict it.
            store.pin_loop(options.id, pinned)?;
            fallback(&mut store);
            println!(
                "Version {} {}",
                options.id,
                if pinned { "pinned" } else { "unpinned" }
            );
        }
        "track" | "untrack" => {
            let options = parse::<TrackArgs>(&args[index..])?;
            let mut store = open(args, index)?;
            let remove = args[index] == "untrack";
            let changed = store.track_paths(&options.paths, remove)?;
            fallback(&mut store);
            if remove {
                println!("Untracked {changed} file(s); files that Git tracks are still saved");
            } else {
                println!("Tracked {changed} more file(s)");
                let notes = store.not_added(&options.paths)?;
                for note in &notes {
                    eprintln!("paradox track: {note}");
                }
                ensure!(
                    !notes.iter().any(|note| note.ends_with("no such file")),
                    "check the names"
                );
            }
        }
        "rewind" => {
            let options = parse::<RewindArgs>(&args[index..])?;
            if let Some(time) = options.at {
                let at = clock_time(&time)?;
                let mut store = open(args, index)?;
                let preview = store.preview_at(at)?;
                // Do not hold the repository lock while printing or waiting for
                // the user. Targets are validated again on confirmation.
                drop(store);
                println!(
                    "Going back to {} changes {} file(s)",
                    absolute_time(at),
                    preview.plans.len()
                );
                let gone: std::collections::HashSet<_> = preview
                    .plans
                    .iter()
                    .filter(|plan| plan.version.deleted)
                    .map(|plan| plan.path.clone())
                    .collect();
                if !gone.is_empty() {
                    println!(
                        "{} of them did not exist then and will be deleted",
                        gone.len()
                    );
                }
                for plan in &preview.plans {
                    println!(
                        "  {} {:?} -> {}",
                        if plan.version.deleted {
                            "delete"
                        } else {
                            "restore"
                        },
                        plan.path,
                        plan.version.label
                    );
                }
                let (new, other): (Vec<_>, Vec<_>) =
                    preview.skipped.iter().partition(|(_, reason)| {
                        reason.contains("has no saved version from that time")
                    });
                for (path, reason) in other {
                    eprintln!("Skipped {path:?}: {}", printable(reason));
                }
                if new.len() > 3 {
                    eprintln!(
                        "Skipped {} files that have no saved version from that time or earlier; they stay as they are",
                        new.len()
                    );
                } else {
                    for (path, _) in new {
                        eprintln!("Skipped {path:?}: no saved version from that time or earlier");
                    }
                }
                if preview.plans.is_empty() {
                    return Ok(());
                }
                if !options.yes {
                    print!("Change these files? Type the whole word yes: ");
                    io::stdout().flush()?;
                    let mut answer = String::new();
                    io::stdin().read_line(&mut answer)?;
                    ensure!(
                        answer.trim() == "yes",
                        "the answer was not \"yes\", so no files were changed"
                    );
                }
                let mut store = open(args, index)?;
                let done = store.apply_rewinds(&preview.plans)?;
                drop(store);
                for (path, _) in done {
                    let what = if gone.contains(&path) {
                        "Deleted"
                    } else {
                        "Rewound"
                    };
                    println!("{what} {path:?}");
                }
                println!("To undo one: paradox rewind FILE undo");
            } else {
                let file = options
                    .file
                    .context("name a file and a version from `paradox loops`, or --at HH:MM")?;
                let version = options
                    .version
                    .context("which version? Use a number from `paradox loops`, a time ago such as 10m, HEAD or undo")?;
                let mut store = open(args, index)?;
                let full = store.repo.root.join(store.repo.relative(&file)?);
                let before = std::fs::read(&full).ok();
                if let Err(error) = store.rewind_file(&file, &version) {
                    // A wrong name is the better reason than a wrong number.
                    if error.to_string().contains("has no version") {
                        known(&store, &store.repo.relative(&file)?)?;
                    }
                    return Err(error);
                }
                if std::fs::read(&full).ok() == before {
                    println!("{file:?} already was like that; nothing changed");
                } else {
                    println!(
                        "Rewound {file:?}. To undo: paradox rewind {} undo",
                        paradox_core::setup::typed(&file.to_string_lossy())
                    );
                }
            }
        }
        _ => bail!("command is not available"),
    }
    Ok(())
}
