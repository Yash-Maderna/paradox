use anyhow::{Context, Result, ensure};
use clap::Parser;
use paradox_core::{repo::Repo, store::LoopStore};
use std::ffi::OsString;
use std::fs::OpenOptions;
use std::process::{Command, Stdio};

#[derive(Parser)]
#[command(
    name = "paradox watch",
    about = "Save every change of tracked files while this runs"
)]
struct Options {
    /// Keep running after this command ends
    #[arg(long, conflicts_with_all=["stop", "status", "session_child"])]
    background: bool,
    /// Stop it
    #[arg(long, conflicts_with_all=["background", "status", "session_child"])]
    stop: bool,
    /// Show whether it runs
    #[arg(long, conflicts_with_all=["background", "stop", "session_child"])]
    status: bool,
    #[arg(long, hide = true)]
    session_child: Option<String>,
}

#[cfg(windows)]
mod detached_handles {
    use std::ffi::c_void;
    use std::io;

    const HANDLE_FLAG_INHERIT: u32 = 1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetHandleInformation(handle: *mut c_void, flags: *mut u32) -> i32;
        fn SetHandleInformation(handle: *mut c_void, mask: u32, flags: u32) -> i32;
    }

    /// The launcher can itself have inherited capture pipes. Redirecting the
    /// detached child's stdio does not stop CreateProcess from inheriting those
    /// original handles too, keeping its caller's output() blocked on EOF.
    /// Command duplicates the explicitly selected null/log handles separately.
    pub struct Guard(Vec<(*mut c_void, u32)>);

    impl Guard {
        pub fn new() -> io::Result<Self> {
            let mut guard = Self(Vec::new());
            for which in [-10i32, -11, -12] {
                // These borrowed standard handles remain owned by the process.
                let handle = unsafe { GetStdHandle(which as u32) };
                if handle.is_null() || handle as isize == -1 {
                    continue;
                }
                let mut flags = 0;
                if unsafe { GetHandleInformation(handle, &mut flags) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                if flags & HANDLE_FLAG_INHERIT != 0 {
                    guard.0.push((handle, flags));
                    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }
            Ok(guard)
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for &(handle, flags) in self.0.iter().rev() {
                // Restore on success, spawn error, or unwinding. Never close a
                // standard handle or change unrelated handle flag bits.
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags) };
            }
        }
    }
}

#[cfg(unix)]
fn detach() -> Result<()> {
    // This runs in a fresh single-threaded child, before notify or Ctrl+C
    // installs worker threads. Both intermediate processes exit immediately.
    unsafe {
        let first = libc::fork();
        ensure!(first >= 0, "watch fork failed");
        if first > 0 {
            libc::_exit(0);
        }
        ensure!(libc::setsid() >= 0, "watch setsid failed");
        let second = libc::fork();
        ensure!(second >= 0, "watch second fork failed");
        if second > 0 {
            libc::_exit(0);
        }
    }
    Ok(())
}

/// Changed files that get no copy, and with `all` those that should have one.
fn gaps(repo: &Repo, all: bool) -> String {
    let look = || -> Result<Vec<String>> {
        let store = LoopStore::try_open(repo.clone(), std::time::Duration::from_secs(3))?
            .context("the store is busy")?;
        let mut lines = store.gaps(None)?;
        lines.extend(paradox_core::setup::notes_unguarded(repo));
        let missed = if all {
            paradox_core::ui_loops::missed(&store)?
        } else {
            0
        };
        if missed > 0 {
            lines.push(format!(
                "{missed} changed files have no copy yet; `paradox loop` saves them"
            ));
        }
        Ok(lines)
    };
    match look() {
        Ok(lines) => lines.iter().map(|line| format!("\n{line}")).collect(),
        Err(error) => format!("\ncould not look for files that are not saved: {error:#}"),
    }
}

/// Never let a partial watch look like a complete one.
fn uncovered(state: &paradox_core::watch::Status) -> String {
    let skipped = if state.skipped == 0 {
        String::new()
    } else {
        format!(
            "\nNot watched: {} tracked files in folders like build or node_modules, or named by .gitignore; `paradox loop` saves them",
            state.skipped
        )
    };
    if state.uncovered == 0 {
        return skipped;
    }
    skipped
        + &format!(
            "\nWARNING: {} folders are NOT watched, because the system allows no more watches; see watch-output.log",
            state.uncovered
        )
}

pub fn run(args: &[OsString], index: usize) -> Result<i32> {
    let options = match Options::try_parse_from(&args[index..]) {
        Ok(options) => options,
        Err(error) => {
            let code = error.exit_code();
            error.print()?;
            return Ok(code);
        }
    };
    let repo = Repo::discover(&args[..index])?;
    if options.status {
        match paradox_core::watch::status(&repo)? {
            Some(state) if !state.covers(&repo) => println!(
                "not running here; another worktree of this repository is being watched: {}",
                state.root.display()
            ),
            Some(state) => println!(
                "running pid={} uptime_seconds={} versions_saved={}{}{}",
                state.pid,
                paradox_core::store::now()?
                    .saturating_sub(state.started_ms)
                    .max(0)
                    / 1000,
                state.loops_created,
                uncovered(&state),
                gaps(&repo, true)
            ),
            None => {
                println!("not running");
                eprintln!(
                    "{}",
                    if paradox_core::setup::installed(&repo) {
                        "To start it: paradox watch --background"
                    } else {
                        "Paradox is not set up in this project; `paradox init` does that. Only the watcher: paradox watch --background"
                    }
                );
            }
        }
        return Ok(0);
    }
    if options.stop {
        println!(
            "{}",
            match paradox_core::watch::stop(&repo, std::time::Duration::from_secs(10))? {
                None => "Paradox watch is not running",
                Some(true) => "Paradox watch stopped",
                Some(false) => "Paradox watch is stopping; it first finishes what it is saving",
            }
        );
        return Ok(0);
    }
    if options.background {
        // Initialization is explicit here; unrelated commands never call this.
        drop(LoopStore::open(repo.clone())?);
        ensure!(
            paradox_core::watch::status(&repo)?.is_none(),
            "Paradox watch is already running in this repository"
        );
        let token = paradox_core::watch::session_token()?;
        let output_path = repo.store.join("watch-output.log");
        ensure!(
            !std::fs::symlink_metadata(&output_path).is_ok_and(|m| m.file_type().is_symlink()),
            "watch output must not be a symlink"
        );
        let output = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(output_path)?;
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(&args[..index])
            .args([
                OsString::from("watch"),
                OsString::from("--session-child"),
                OsString::from(&token),
            ])
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A hidden console of its own. Without any, Windows would open a new
            // one for every call of Git, which is slow and can be seen.
            command.creation_flags(0x0800_0000 | 0x0000_0200);
        }
        paradox_core::watch::wait_started(&repo, &token, || {
            #[cfg(windows)]
            let inherited_stdio = detached_handles::Guard::new()
                .context("could not isolate detached watch standard handles")?;
            let spawn = command.spawn();
            #[cfg(windows)]
            drop(inherited_stdio);
            let mut child = spawn.context("could not start watch session")?;
            #[cfg(unix)]
            ensure!(child.wait()?.success(), "watch detachment failed");
            #[cfg(windows)]
            {
                let _ = &mut child;
            }
            Ok(())
        })?;
        let state = paradox_core::watch::status(&repo)?.context("watch stopped during startup")?;
        let idle_notice = if state.idle_minutes == 0 {
            "idle exit disabled".to_string()
        } else {
            format!("stops after {} min idle", state.idle_minutes)
        };
        println!(
            "Paradox watching {} tracked files; {idle_notice}; background pid={}; use paradox watch --stop{}{}",
            state.tracked_files,
            state.pid,
            uncovered(&state),
            gaps(&repo, false)
        );
        return Ok(0);
    }
    let token = if let Some(token) = options.session_child {
        #[cfg(unix)]
        detach()?;
        token
    } else {
        paradox_core::watch::session_token()?
    };
    // The folder the person was in can be deleted or renamed, also by a branch
    // switch. Git would then fail in it, and nothing would be saved any more.
    let mut globals = Vec::new();
    let mut options = args[..index].iter();
    while let Some(option) = options.next() {
        match option.to_str() {
            Some("-C") => {
                options.next();
            }
            Some("-c") => {
                globals.push(option.clone());
                globals.extend(options.next().cloned());
            }
            Some(text) if text.starts_with("-C") => {}
            _ => globals.push(option.clone()),
        }
    }
    let own_places = globals
        .iter()
        .any(|option| option.to_string_lossy().starts_with("--"));
    let repo = if own_places {
        repo // Such a path can depend on the folder; leave everything as given.
    } else {
        globals.extend([OsString::from("-C"), repo.root.as_os_str().to_owned()]);
        std::env::set_current_dir(&repo.root)?;
        Repo::discover(&globals)?
    };
    paradox_core::watch::run(repo, token)?;
    Ok(0)
}
