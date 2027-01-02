use std::ffi::OsString;
use std::io;

use clap::Parser;
use paradox_cli::dispatch::{Route, force_git_args, route};

mod commands;
mod safety;
mod ui;
mod watch;
mod workflow;

#[derive(Parser)]
#[command(
    name = "paradox loop",
    about = "Save the tracked files that changed, and exit"
)]
struct LoopArgs {
    /// Files or folders; the whole project when left out
    files: Vec<std::path::PathBuf>,
    /// Delete old versions that are no longer needed
    #[arg(long)]
    gc: bool,
    /// Show how much is stored
    #[arg(long)]
    stats: bool,
    #[arg(long, hide = true, conflicts_with_all = ["files", "gc", "stats"])]
    hook: Option<String>,
}

fn capture(args: &[OsString], index: usize) {
    let started = std::time::Instant::now();
    let profile = std::env::var_os("PARADOX_PROFILE_CAPTURE").is_some();
    // Editor and AI save commands must never fail their caller.
    let mut options = match LoopArgs::try_parse_from(&args[index..]) {
        Ok(options) => options,
        Err(error) => {
            let _ = error.print();
            return;
        }
    };
    let repo = match paradox_core::repo::Repo::discover(&args[..index]) {
        Ok(repo) => repo,
        Err(error) => {
            if options.hook.as_deref() == Some("pre-commit") {
                // Without the project no note can be taken out.
                eprintln!(
                    "paradox: commit stopped, because private notes cannot be left out here: {error:#}\nTo commit everything as it is: git commit --no-verify"
                );
                std::process::exit(1);
            }
            eprintln!("paradox loop: {error:#}");
            return;
        }
    };
    if let Some(event) = &options.hook {
        // Interrupted while it holds Git's lock, it must still remove it.
        paradox_core::git::outlive_ctrl_c();
        if let Err(error) = workflow::hook(event, &args[..index]) {
            paradox_core::store::log_at(&repo.store, &format!("{event}: {error:#}"));
            if event == "pre-commit" {
                eprintln!("paradox: commit stopped: {error:#}");
                std::process::exit(1);
            }
        }
        return;
    }
    let log_root = repo.store.clone();
    if !options.files.is_empty() {
        let (files, notes) = repo.named_files(&options.files);
        for note in notes {
            eprintln!("paradox loop: {note}");
        }
        match files {
            Some(files) if files.is_empty() => return,
            Some(files) => options.files = files,
            None => options.files.clear(),
        }
    }
    if profile {
        eprintln!("capture profile: discovery {:?}", started.elapsed());
    }
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut store = if options.gc || options.stats {
            paradox_core::store::LoopStore::open(repo)?
        } else {
            match paradox_core::store::LoopStore::try_open(
                repo.clone(),
                std::time::Duration::from_millis(15),
            )? {
                Some(store) => store,
                None => {
                    paradox_core::pending::enqueue(&repo, &options.files)?;
                    // If the previous holder finished before publication, take
                    // responsibility for draining rather than strand a marker.
                    if let Some(store) =
                        paradox_core::store::LoopStore::try_open(repo, std::time::Duration::ZERO)?
                    {
                        drop(store);
                    }
                    return Ok(());
                }
            }
        };
        if profile {
            eprintln!("capture profile: opened {:?}", started.elapsed());
        }
        if !options.files.is_empty() || (!options.gc && !options.stats) {
            let report = store.capture(&options.files)?;
            for note in store.not_kept(&options.files, &report)? {
                eprintln!("paradox loop: {note}");
            }
            let named = options.files.iter().all(|file| {
                let repo = &store.repo;
                !repo.root.join(&repo.prefix).join(file).is_dir()
            });
            if options.files.is_empty()
                && let Some(note) = paradox_core::setup::notes_unguarded(&store.repo)
            {
                eprintln!("paradox loop: {note}");
            }
            if options.files.is_empty() || !named {
                for gap in store.gaps(Some(&report.left))? {
                    eprintln!("paradox loop: {gap}");
                }
            }
        }
        if options.gc {
            store.purge()?;
            store.gc()?;
        }
        if options.stats {
            let count: i64 = store
                .index
                .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get(0))?;
            let oldest: Option<i64> =
                store
                    .index
                    .query_row("SELECT MIN(ts) FROM loops", [], |r| r.get(0))?;
            println!(
                "Saved versions: {count}, using {} KB{}",
                store.bytes()?.div_ceil(1024),
                oldest.map_or_else(String::new, |time| format!(
                    ", the oldest from {}",
                    paradox_core::history::absolute_time(time)
                ))
            );
        }
        Ok(())
    })();
    if profile {
        eprintln!("capture profile: finished {:?}", started.elapsed());
    }
    if let Err(error) = result {
        eprintln!("paradox loop: nothing was saved: {error:#}");
        paradox_core::store::log_at(&log_root, &format!("{error:#}"));
    }
}

#[derive(Parser)]
#[command(
    name = "paradox",
    disable_version_flag = true,
    about = concat!("Undo for the time between commits, next to Git. Version ", env!("CARGO_PKG_VERSION")),
    after_help = "The saved versions of your files stay on this computer, inside .git.\n\n\
  init                        Set up saving for VS Code, Cursor and Claude Code, and Git hooks\n  \
  init --uninstall            Take that out again; saved versions stay\n  \
  watch --background          Save changes while you work, from any program\n  \
  watch --status, --stop      Is it running? Stop it\n  \
  loop [file...]              Save now; --stats shows how much is stored, --gc tidies up\n\n  \
  loops <file>                List the saved versions of a file\n  \
  timeline                    Choose a recently changed file and list its versions\n  \
  compare <file> [a] [b]      Show the differences between two versions\n  \
  rewind <file> <version>     Put one file back; the version `undo` takes that back\n  \
  rewind --at HH:MM [--yes]   Put all tracked files back to a time, newer ones are deleted; asks first\n  \
  pin <id>, unpin <id>        Keep a version forever, or no longer\n  \
  track <path...>, untrack    Also save files that Git does not track\n\n  \
  commit [file...]            Commit all changes, new files too, without private notes\n  \
  ui [--no-open]              Open the page in your browser\n\n\
A version is a number from `loops`, a time ago (10m, 2h), a message, HEAD or working.\n\
A private note is a first line such as `//> fix login`. It names the version, and `paradox commit` leaves it out.\n\
A note anywhere else in the file is committed.\n\n\
For other editors and AI tools:\n  \
  init --print-editor-config neovim|jetbrains|sublime\n  \
  init --print-agent-rule [--guide-path path]\n\n\
Everything else goes to Git unchanged, also --version. The help of `init` and `commit` is Git's own.\n\
`paradox git <args>` always means plain Git. Do not alias git to paradox."
)]
struct Help {}

/// Leave quietly when the reader of our output is gone, as in `loops x | head`.
fn exit_quietly_without_a_reader() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info
            .payload()
            .downcast_ref::<String>()
            .is_some_and(|text| text.starts_with("failed printing to stdout"))
        {
            std::process::exit(141);
        }
        usual(info);
    }));
}

fn main() {
    exit_quietly_without_a_reader();
    // Raw OS argv routing comes first. Clap is constructed only for owned help;
    // pass-through never initializes a store, configuration, or logging.
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = match route(&args) {
        Route::Help => {
            Help::parse_from([OsString::from("paradox"), OsString::from("--help")]);
            return;
        }
        Route::Git => {
            if let Some(refusal) = workflow::note_in_rebase(&args) {
                eprintln!("paradox: {refusal}");
                std::process::exit(1);
            }
            safety::before_git(&args);
            if args.is_empty() && io::IsTerminal::is_terminal(&io::stderr()) {
                eprintln!("Paradox's own commands: paradox --help. What follows is Git's help.\n");
            }
            paradox_core::git::passthrough(&args)
        }
        Route::ForceGit { index } => paradox_core::git::passthrough(&force_git_args(&args, index)),
        Route::Owned { index } if args[index] == "loop" => {
            capture(&args, index);
            return;
        }
        Route::Owned { index } if commands::available(&args[index]) => {
            Ok(commands::run(&args, index))
        }
        Route::Owned { index } if args[index] == "watch" => {
            Ok(workflow_result(watch::run(&args, index)))
        }
        Route::Owned { index } if args[index] == "ui" => Ok(workflow_result(ui::run(&args, index))),
        Route::Owned { index } if args[index] == "init" || args[index] == "commit" => {
            let result = if args[index] == "init" {
                workflow::init(&args, index)
            } else {
                workflow::commit(&args, index, None)
            };
            Ok(workflow_result(result))
        }
        Route::FileCommit { index, file } => {
            Ok(workflow_result(workflow::commit(&args, index, Some(file))))
        }
        Route::Owned { index } => {
            eprintln!(
                "paradox: '{}' is not available; see paradox --help",
                args[index].to_string_lossy()
            );
            std::process::exit(2);
        }
    };
    match result {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            if error.kind() == io::ErrorKind::NotFound {
                eprintln!("paradox: Git executable not found; install Git and put it on PATH");
            } else {
                eprintln!("paradox: could not run Git: {error}");
            }
            std::process::exit(127);
        }
    }
}

fn workflow_result(result: anyhow::Result<i32>) -> i32 {
    match result {
        Ok(code) => code,
        Err(error) => {
            let error = format!("{error:#}");
            eprintln!("paradox: {}", paradox_core::address::hide_passwords(&error));
            1
        }
    }
}
