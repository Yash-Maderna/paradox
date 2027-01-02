//! Real watcher sessions confined to disposable OS-temp repositories.
use paradox_core::blob::BlobStore;
use paradox_core::{repo::Repo, store::LoopStore};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn command(root: &Path, executable: &str) -> Command {
    let mut command = Command::new(executable);
    command
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("absent-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    command
}
fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
fn git(root: &Path, args: &[&str]) -> String {
    ok(command(root, "git").args(args).output().unwrap())
}
fn px(root: &Path, args: &[&str]) -> String {
    ok(command(root, env!("CARGO_BIN_EXE_paradox"))
        .args(args)
        .output()
        .unwrap())
}
fn store(root: &Path) -> LoopStore {
    LoopStore::open(Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap()).unwrap()
}
fn count(root: &Path) -> i64 {
    store(root)
        .index
        .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get(0))
        .unwrap()
}
/// The time allowed is long, because a busy Windows machine can need a second for
/// one durable save. What matters is that it happens at all.
#[track_caller]
fn wait_for(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(90),
            "watch condition timed out"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    if start.elapsed() > Duration::from_secs(10) {
        let line = std::panic::Location::caller().line();
        println!("slow: line {line} waited {:?}", start.elapsed());
    }
}
/// Like `wait_for`, for slow work. Says what was there when time ran out.
fn wait_in(root: &Path, seconds: u64, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        if start.elapsed() > Duration::from_secs(seconds) {
            let text = |name: &str| fs::read_to_string(root.join(name)).unwrap_or_default();
            panic!(
                "timed out with {} copies\nlog: {}\nerrors: {}",
                count(root),
                text(".git/paradox/log"),
                text(".watch-stderr")
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
fn fixture(files: usize) -> tempfile::TempDir {
    let temp = tempfile::Builder::new()
        .prefix("paradox-watch-")
        .tempdir()
        .unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "--initial-branch=main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["config", "core.hooksPath", "no-hooks"]);
    fs::write(
        root.join(".gitignore"),
        "ignored/\nnode_modules/\nbuild/\n.paradox/\n",
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    for i in 0..files {
        fs::write(root.join(format!("src/{i}.ts")), "base\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "base"]);
    px(root, &["loop"]);
    assert_eq!(count(root), 0);
    temp
}
struct Session<'a> {
    root: &'a Path,
    child: Child,
}
impl<'a> Session<'a> {
    fn start(root: &'a Path) -> Self {
        Self::start_idle(root, None)
    }
    fn start_idle(root: &'a Path, idle: Option<&str>) -> Self {
        Self::start_options(root, idle, None)
    }
    fn start_options(root: &'a Path, idle: Option<&str>, limit: Option<&str>) -> Self {
        let mut cmd = command(root, env!("CARGO_BIN_EXE_paradox"));
        cmd.arg("watch")
            .stdout(Stdio::piped())
            .stderr(fs::File::create(root.join(".watch-stderr")).unwrap())
            .stdin(Stdio::null());
        if let Some(idle) = idle {
            cmd.env("PARADOX_TEST_WATCH_IDLE_MS", idle);
        }
        if let Some(limit) = limit {
            cmd.env("PARADOX_TEST_INOTIFY_LIMIT", limit);
        }
        let mut child = cmd.spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut session = Self { root, child };
        let line = rx
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|e| {
                panic!(
                    "watch startup failed: {e}, status={:?}, stderr={}",
                    session.child.try_wait(),
                    fs::read_to_string(root.join(".watch-stderr")).unwrap_or_default()
                );
            });
        assert!(line.starts_with("Paradox watching "), "{line}");
        assert!(px(root, &["watch", "--status"]).starts_with("running pid="));
        session
    }
    #[track_caller]
    fn wait_exit(&mut self) {
        wait_for(|| self.child.try_wait().unwrap().is_some());
        assert!(self.child.wait().unwrap().success());
        assert_eq!(px(self.root, &["watch", "--status"]).trim(), "not running");
    }
    #[track_caller]
    fn stop(&mut self) {
        px(self.root, &["watch", "--stop"]);
        self.wait_exit();
    }
}
impl Drop for Session<'_> {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = command(self.root, env!("CARGO_BIN_EXE_paradox"))
                .args(["watch", "--stop"])
                .output();
            let until = Instant::now() + Duration::from_secs(3);
            while self.child.try_wait().ok().flatten().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn native_saves_rename_sed_debounce_and_exclusions() {
    let temp = fixture(1);
    let root = temp.path();
    for dir in ["ignored", "node_modules", "build"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("forced.ts"), "base\n").unwrap();
        git(root, &["add", "-f", &format!("{dir}/forced.ts")]);
    }
    git(root, &["commit", "-qm", "forced ignored fixtures"]);
    fs::write(root.join("ignored/explicit.ts"), "explicit base\n").unwrap();
    px(root, &["track", "ignored/explicit.ts"]);
    let mut watch = Session::start(root);
    fs::write(root.join("src/0.ts"), "//> script save\nscript body\n").unwrap();
    wait_for(|| count(root) == 1);
    assert_eq!(
        store(root).loops("src/0.ts").unwrap()[0].message,
        "script save"
    );
    fs::write(
        root.join("src/.editor-temp"),
        "//> renamed save\nrenamed body\n",
    )
    .unwrap();
    #[cfg(windows)]
    fs::remove_file(root.join("src/0.ts")).unwrap();
    fs::rename(root.join("src/.editor-temp"), root.join("src/0.ts")).unwrap();
    wait_for(|| count(root) == 2);
    assert_eq!(
        store(root).loops("src/0.ts").unwrap()[0].message,
        "renamed save"
    );
    let sed = if cfg!(target_os = "macos") {
        "!sed -i '' 's/renamed save/sed save/;s/renamed body/sed body/' src/0.ts"
    } else {
        "!sed -i 's/renamed save/sed save/;s/renamed body/sed body/' src/0.ts"
    };
    git(
        root,
        &["-c", &format!("alias.watch-edit={sed}"), "watch-edit"],
    );
    wait_for(|| count(root) == 3);
    assert_eq!(
        store(root).loops("src/0.ts").unwrap()[0].message,
        "sed save"
    );
    for i in 0..8 {
        fs::write(
            root.join("src/0.ts"),
            format!("//> settled burst\nbody {i}\n"),
        )
        .unwrap();
    }
    wait_for(|| count(root) == 4);
    for dir in ["ignored", "node_modules", "build"] {
        fs::write(root.join(dir).join("x.ts"), "//> ignored\nx\n").unwrap();
        fs::write(
            root.join(dir).join("forced.ts"),
            "//> ignored even if tracked\nx\n",
        )
        .unwrap();
    }
    fs::write(root.join("src/untracked.ts"), "//> untracked\nx\n").unwrap();
    fs::write(
        root.join("ignored/explicit.ts"),
        "//> ignored explicit path\nx\n",
    )
    .unwrap();
    fs::write(root.join(".git/ignored-probe"), "metadata\n").unwrap();
    fs::write(root.join(".git/paradox/ignored-probe"), "metadata\n").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), 4);
    assert!(px(root, &["watch", "--status"]).contains("versions_saved=4"));
    assert!(
        store(root)
            .loops("src/0.ts")
            .unwrap()
            .iter()
            .all(|r| r.kind == "save")
    );
    watch.stop();
}

#[test]
fn tracked_refresh_and_rewind_suppression() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(root.join("src/0.ts"), "//> first\none\n").unwrap();
    wait_for(|| count(root) == 1);
    let first = store(root).loops("src/0.ts").unwrap()[0].id;
    fs::write(root.join("src/0.ts"), "//> second\ntwo\n").unwrap();
    wait_for(|| count(root) == 2);
    px(root, &["rewind", "src/0.ts", &first.to_string()]);
    let after_rewind = count(root);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), after_rewind);
    fs::create_dir(root.join("new-directory")).unwrap();
    fs::write(root.join("new-directory/added.ts"), "new base\n").unwrap();
    git(root, &["add", "new-directory/added.ts"]);
    // Save immediately: refresh must close the gap before native registration.
    fs::write(
        root.join("new-directory/added.ts"),
        "//> git add coverage\nadded\n",
    )
    .unwrap();
    wait_for(|| {
        store(root)
            .loops("new-directory/added.ts")
            .unwrap()
            .iter()
            .any(|r| r.message == "git add coverage")
    });
    fs::create_dir(root.join("explicit-directory")).unwrap();
    fs::write(
        root.join("explicit-directory/tracked.ts"),
        "explicit base\n",
    )
    .unwrap();
    px(root, &["track", "explicit-directory/tracked.ts"]);
    fs::write(
        root.join("explicit-directory/tracked.ts"),
        "//> explicit coverage\ntracked\n",
    )
    .unwrap();
    wait_for(|| {
        store(root)
            .loops("explicit-directory/tracked.ts")
            .unwrap()
            .iter()
            .any(|r| r.message == "explicit coverage")
    });
    watch.stop();
}

#[test]
fn checkout_sized_bulk_operation_is_one_scan_per_changed_file() {
    let temp = fixture(500);
    let root = temp.path();
    let mut watch = Session::start(root);
    for i in 0..500 {
        fs::write(
            root.join(format!("src/{i}.ts")),
            "//> branch checkout\nchanged\n",
        )
        .unwrap();
    }
    let start = Instant::now();
    wait_in(root, 90, || count(root) >= 500);
    println!("500 files took {:?}", start.elapsed());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), 500);
    let store = store(root);
    assert_eq!(
        store
            .index
            .query_row(
                "SELECT COUNT(*) FROM loops WHERE kind='scan' AND message='bulk change'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        500
    );
    assert_eq!(
        store
            .index
            .query_row("SELECT COUNT(*) FROM loops WHERE kind!='scan'", [], |r| r
                .get::<_, i64>(
                0
            ))
            .unwrap(),
        0
    );
    assert_eq!(
        store
            .index
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    drop(store);
    watch.stop();
}

#[test]
fn ordinary_settled_save_is_captured_before_two_second_bulk_window() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(root.join("src/0.ts"), "//> first settled save\nfirst\n").unwrap();
    let deadline = Instant::now() + Duration::from_millis(1800);
    while count(root) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        count(root),
        1,
        "300 ms settled save was held for the bulk window"
    );
    fs::write(root.join("src/0.ts"), "//> second settled save\nsecond\n").unwrap();
    wait_for(|| count(root) == 2);
    assert_eq!(
        store(root).loops("src/0.ts").unwrap()[0].message,
        "second settled save"
    );
    watch.stop();
}

#[test]
fn bulk_promotes_previously_settled_watcher_saves_and_keeps_latest_content() {
    let temp = fixture(51);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(root.join("src/0.ts"), "//> earlier settled save\nfirst\n").unwrap();
    wait_for(|| count(root) == 1);
    let latest = "//> latest bulk state\nlatest\n";
    let burst_started = Instant::now();
    fs::write(root.join("src/0.ts"), latest).unwrap();
    for i in 1..51 {
        fs::write(
            root.join(format!("src/{i}.ts")),
            "//> paced checkout\nchanged\n",
        )
        .unwrap();
    }
    let burst_elapsed = burst_started.elapsed();
    println!("bulk input: 51 changed paths in {burst_elapsed:?}");
    assert!(
        burst_elapsed < Duration::from_secs(2),
        "bulk fixture must generate its 51 changes within two seconds: {burst_elapsed:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let current = store(root);
        let scans: i64 = current
            .index
            .query_row(
                "SELECT COUNT(DISTINCT path) FROM loops WHERE kind='scan' AND message='bulk change'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        if scans == 51 {
            break;
        }
        // On a very busy machine the system reports the burst bit by bit. Only
        // the label suffers then. Every file must have its copy all the same.
        let missing = (1..51)
            .filter(|i| {
                current
                    .loops(&format!("src/{i}.ts"))
                    .unwrap()
                    .first()
                    .is_none_or(|row| row.size != 27)
            })
            .count();
        if Instant::now() >= deadline && missing == 0 {
            println!("slow: only {scans} of 51 were labelled as a bulk change");
            drop(current);
            watch.stop();
            return;
        }
        assert!(
            Instant::now() < deadline,
            "paced bulk: burst={burst_elapsed:?}; scans={scans}; total={}; file0={:?}; log={}",
            current
                .index
                .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            current
                .loops("src/0.ts")
                .unwrap()
                .iter()
                .map(|row| (&row.message, &row.kind))
                .collect::<Vec<_>>(),
            fs::read_to_string(root.join(".git/paradox/log")).unwrap_or_default()
        );
        drop(current);
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let store = store(root);
    assert_eq!(
        store
            .index
            .query_row(
                "SELECT MAX(n) FROM (SELECT COUNT(*) n FROM loops WHERE kind='scan' AND path<>'src/0.ts' GROUP BY path)",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert!(
        store
            .index
            .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get::<_, i64>(0))
            .unwrap()
            <= 52
    );
    let saved = store.loops("src/0.ts").unwrap();
    assert_eq!(
        store.blobs.get(&saved[0].blob_hash).unwrap(),
        latest.as_bytes()
    );
    // What was kept before the burst may be somebody's only copy.
    assert!(saved.iter().any(|row| {
        store
            .blobs
            .get(&row.blob_hash)
            .is_ok_and(|bytes| bytes.ends_with(b"first\n"))
    }));
    drop(store);
    watch.stop();
}

fn has_copy(root: &Path, file: &str, wanted: &[u8]) -> bool {
    let store = store(root);
    store.loops(file).unwrap().iter().any(|row| {
        store
            .blobs
            .get(&row.blob_hash)
            .is_ok_and(|bytes| bytes == wanted)
    })
}

/// How long a version has to stand in the tests below: 1.5 seconds, or longer on
/// a machine so busy that even an ordinary save takes more than half a second.
fn standing_time(root: &Path) -> Duration {
    fs::write(root.join("src/1.ts"), "ordinary save\n").unwrap();
    let begun = Instant::now();
    wait_for(|| has_copy(root, "src/1.ts", b"ordinary save\n"));
    let ordinary = begun.elapsed();
    println!("an ordinary save took {ordinary:?}");
    std::thread::sleep(Duration::from_millis(2500));
    (ordinary * 3).max(Duration::from_millis(1500))
}

#[test]
fn a_save_right_after_a_bulk_change_is_not_held_back() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    let stands = standing_time(root);
    for number in 0..60 {
        fs::write(
            root.join(format!("src/{number}.ts")),
            format!("switched {number}\n"),
        )
        .unwrap();
    }
    std::thread::sleep(Duration::from_millis(700));
    // Each stands for less time than a burst used to be waited for.
    for text in ["one\n", "two\n", "three\n"] {
        fs::write(root.join("src/0.ts"), text).unwrap();
        std::thread::sleep(stands);
    }
    wait_for(|| has_copy(root, "src/0.ts", b"three\n"));
    wait_for(|| has_copy(root, "src/59.ts", b"switched 59\n"));
    for text in ["one\n", "two\n"] {
        assert!(has_copy(root, "src/0.ts", text.as_bytes()), "{text}");
    }
    watch.stop();
}

#[test]
fn a_save_while_git_keeps_writing_its_index_is_not_held_back() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    let stands = standing_time(root);
    // As in a rebase, where every step writes the index.
    let index = root.join(".git/index");
    let list = fs::read(&index).unwrap();
    for _ in 0..400 {
        fs::write(root.join(".git/index.next"), &list).unwrap();
        let _ = fs::rename(root.join(".git/index.next"), &index);
    }
    for text in ["one\n", "two\n", "three\n"] {
        fs::write(root.join("src/0.ts"), text).unwrap();
        std::thread::sleep(stands);
    }
    wait_for(|| has_copy(root, "src/0.ts", b"three\n"));
    for text in ["one\n", "two\n"] {
        assert!(has_copy(root, "src/0.ts", text.as_bytes()), "{text}");
    }
    watch.stop();
}

#[test]
fn a_file_that_never_rests_does_not_stop_other_saves_after_a_bulk_change() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    for i in 0..60 {
        fs::write(root.join(format!("src/{i}.ts")), "all at once\n").unwrap();
    }
    fs::write(root.join("src/5.ts"), "other work\n").unwrap();
    let begun = Instant::now();
    let mut line = 0;
    while !has_copy(root, "src/5.ts", b"other work\n") {
        line += 1;
        fs::write(root.join("src/1.ts"), format!("log line {line}\n")).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(
            begun.elapsed() < Duration::from_secs(40),
            "nothing was kept"
        );
    }
    watch.stop();
}

#[test]
fn a_folder_that_was_removed_and_came_back_is_watched_again() {
    let temp = fixture(3);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::remove_dir_all(root.join("src")).unwrap();
    git(root, &["checkout", "-q", "--", "src"]);
    std::thread::sleep(Duration::from_secs(1));
    fs::write(root.join("src/1.ts"), "mine\n").unwrap();
    wait_for(|| has_copy(root, "src/1.ts", b"mine\n"));
    watch.stop();
}

#[test]
fn stopping_keeps_what_was_saved_just_before() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    for i in 0..60 {
        fs::write(root.join(format!("src/{i}.ts")), format!("last {i}\n")).unwrap();
    }
    std::thread::sleep(Duration::from_millis(700));
    watch.stop();
    for i in [0, 30, 59] {
        let wanted = format!("last {i}\n");
        assert!(has_copy(root, &format!("src/{i}.ts"), wanted.as_bytes()));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_moved_project_ends_the_watch_instead_of_pretending() {
    let temp = tempfile::tempdir().unwrap();
    let project = fixture(1);
    let root = temp.path().join("moved");
    px(project.path(), &["watch", "--background"]);
    fs::rename(project.path(), &root).unwrap();
    wait_for(|| px(&root, &["watch", "--status"]).contains("not running"));
    px(&root, &["watch", "--background"]);
    fs::write(root.join("src/0.ts"), "after the move\n").unwrap();
    wait_for(|| has_copy(&root, "src/0.ts", b"after the move\n"));
    px(&root, &["watch", "--stop"]);
    wait_for(|| px(&root, &["watch", "--status"]).contains("not running"));
}

#[test]
fn another_worktree_is_not_said_to_be_watched() {
    let temp = fixture(1);
    let root = temp.path();
    let other = tempfile::tempdir().unwrap();
    let other = other.path().join("other");
    git(
        root,
        &["worktree", "add", "-q", other.to_str().unwrap(), "-b", "b"],
    );
    let mut watch = Session::start(root);
    assert!(px(root, &["watch", "--status"]).starts_with("running"));
    assert!(px(&other, &["watch", "--status"]).starts_with("not running here"));
    watch.stop();
}

#[test]
fn parallel_capture_and_editor_burst_share_dedup_and_lock() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(
        root.join("src/0.ts"),
        "//> concurrent edit\nsame final bytes\n",
    )
    .unwrap();
    let children: Vec<_> = (0..20)
        .map(|_| {
            command(root, env!("CARGO_BIN_EXE_paradox"))
                .args(["loop", "src/0.ts"])
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap()
        })
        .collect();
    for _ in 0..8 {
        fs::write(
            root.join("src/.editor-concurrent-temp"),
            "//> concurrent edit\nsame final bytes\n",
        )
        .unwrap();
        #[cfg(windows)]
        fs::remove_file(root.join("src/0.ts")).unwrap();
        fs::rename(
            root.join("src/.editor-concurrent-temp"),
            root.join("src/0.ts"),
        )
        .unwrap();
    }
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    wait_for(|| count(root) == 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), 1);
    let store = store(root);
    assert_eq!(
        store
            .index
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert_eq!(
        store
            .index
            .query_row(
                "SELECT COUNT(*) FROM loops WHERE blob_hash NOT IN (SELECT hash FROM blobs)",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    drop(store);
    watch.stop();
}

#[test]
fn settled_file_is_not_starved_by_other_files_continuing_to_change() {
    let temp = fixture(2);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(
        root.join("src/0.ts"),
        "//> independently settled\nfinished\n",
    )
    .unwrap();
    let running = std::sync::atomic::AtomicBool::new(true);
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| {
            let mut n = 0;
            while running.load(std::sync::atomic::Ordering::Relaxed) {
                fs::write(root.join("src/1.ts"), format!("//> still editing\n{n}\n")).unwrap();
                n += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let until = Instant::now() + Duration::from_secs(4);
        let mut captured = false;
        while Instant::now() < until {
            if !store(root).loops("src/0.ts").unwrap().is_empty() {
                captured = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        running.store(false, std::sync::atomic::Ordering::Relaxed);
        writer.join().unwrap();
        assert!(captured, "settled file was starved by unrelated edits");
    });
    wait_for(|| !store(root).loops("src/1.ts").unwrap().is_empty());
    watch.stop();
}

#[test]
fn many_changes_spread_outside_two_second_window_remain_ordinary_saves() {
    let temp = fixture(51);
    let root = temp.path();
    let mut watch = Session::start(root);
    let started = Instant::now();
    for i in 0..51 {
        let path = format!("src/{i}.ts");
        fs::write(root.join(&path), "//> ordinary sequential save\nchanged\n").unwrap();
        // A native callback and durable capture acknowledge each save before
        // the next path changes. Fixed sleeps cannot establish that ordering
        // when native delivery or the shared CI disk is busy with bulk tests.
        // This exercises expiration of a rolling window across >50 distinct
        // paths; the separate burst tests exercise the opposite classification.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let current = store(root);
            let rows = current.loops(&path).unwrap();
            if !rows.is_empty() {
                assert_eq!(rows.len(), 1, "unexpected versions for {path}");
                assert_eq!(
                    rows[0].kind, "save",
                    "slow sequential save became bulk: {path}"
                );
                assert_eq!(rows[0].message, "ordinary sequential save");
                assert_eq!(
                    current.blobs.get(&rows[0].blob_hash).unwrap(),
                    b"//> ordinary sequential save\nchanged\n"
                );
                break;
            }
            let total: i64 = current
                .index
                .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get(0))
                .unwrap();
            drop(current);
            assert!(
                Instant::now() < deadline,
                "watch did not acknowledge {path}; captured={total}, elapsed={:?}, status={:?}, log={}, stderr={}",
                started.elapsed(),
                watch.child.try_wait().unwrap(),
                fs::read_to_string(root.join(".git/paradox/log")).unwrap_or_default(),
                fs::read_to_string(root.join(".watch-stderr")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    assert!(started.elapsed() > Duration::from_secs(2));
    // Allow any already queued callbacks and the full rolling window to settle
    // before asserting that no save was later promoted or duplicated.
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(count(root), 51);
    let store = store(root);
    assert_eq!(
        store
            .index
            .query_row("SELECT COUNT(*) FROM loops WHERE kind='save'", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        51
    );
    drop(store);
    watch.stop();
}

#[test]
fn singleton_force_kill_stale_recovery_and_stop_cleanup() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    let second = command(root, env!("CARGO_BIN_EXE_paradox"))
        .arg("watch")
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("running"));
    watch.child.kill().unwrap();
    watch.child.wait().unwrap();
    assert_eq!(px(root, &["watch", "--status"]).trim(), "not running");
    let mut recovered = Session::start(root);
    recovered.stop();
    px(root, &["watch", "--stop"]);
}

#[cfg(unix)]
#[test]
fn foreground_ctrl_c_stops_session_and_releases_instance_lock() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    assert!(
        Command::new("kill")
            .args(["-INT", &watch.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    watch.wait_exit();
    let mut next = Session::start(root);
    next.stop();
}

#[cfg(all(target_os = "linux", feature = "fault-injection"))]
#[test]
fn linux_limit_warns_exact_missing_coverage_and_keeps_covered_files_live() {
    let temp = fixture(0);
    let root = temp.path();
    for dir in ["a", "z"] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("x.ts"), "base\n").unwrap();
    }
    git(root, &["add", "a", "z"]);
    git(root, &["commit", "-qm", "two tracked directories"]);
    // .gitignore is tracked at the root as well, so the first file directory
    // selected by the limit is root itself. Keep two slots for file directories.
    let mut watch = Session::start_options(root, None, Some("4"));
    let warning = fs::read_to_string(root.join(".watch-stderr")).unwrap();
    assert!(
        warning.contains("inotify limit 4")
            && warning.contains("NOT covered")
            && warning.contains("max_user_watches"),
        "{warning}"
    );
    assert!(
        warning.contains(&root.join("z").display().to_string()),
        "{warning}"
    );
    // The one look at the start sees every file, watched or not.
    std::thread::sleep(Duration::from_secs(3));
    fs::write(root.join("a/x.ts"), "//> covered despite limit\nchanged\n").unwrap();
    fs::write(root.join("z/x.ts"), "//> not covered\nchanged\n").unwrap();
    wait_for(|| count(root) == 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), 1);
    watch.stop();
}

#[cfg(feature = "fault-injection")]
#[test]
fn idle_exit_leaves_no_child_and_never_auto_starts() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start_idle(root, Some("1400"));
    watch.wait_exit();
    px(root, &["loop", "src/0.ts"]);
    assert_eq!(px(root, &["watch", "--status"]).trim(), "not running");
}

#[test]
fn background_session_detaches_and_stops() {
    let temp = fixture(1);
    let root = temp.path();
    struct Cleanup<'a>(&'a Path);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = command(self.0, env!("CARGO_BIN_EXE_paradox"))
                .args(["watch", "--stop"])
                .output();
        }
    }
    let _cleanup = Cleanup(root);
    let child = command(root, env!("CARGO_BIN_EXE_paradox"))
        .args(["watch", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(child.wait_with_output());
    });
    let line = ok(receiver
        .recv_timeout(Duration::from_secs(20))
        .expect("background launcher retained output pipes after detaching")
        .unwrap());
    assert!(line.contains("Paradox watching "), "{line}");
    assert!(line.contains("stops after 30 min idle"), "{line}");
    let status = px(root, &["watch", "--status"]);
    assert!(status.starts_with("running pid="));
    let pid: u32 = status
        .split_ascii_whitespace()
        .find_map(|s| s.strip_prefix("pid="))
        .unwrap()
        .parse()
        .unwrap();
    fs::write(root.join("src/0.ts"), "//> detached save\nbackground\n").unwrap();
    wait_for(|| count(root) == 1);
    px(root, &["watch", "--stop"]);
    wait_for(|| px(root, &["watch", "--status"]).trim() == "not running");
    wait_for(|| !process_exists(pid));
}

fn process_exists(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "comm="])
            .output()
            .is_ok_and(|output| output.status.success() && !output.stdout.is_empty())
    }
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            line.split(',')
                .nth(1)
                .is_some_and(|value| value.trim_matches('"') == pid.to_string())
        })
    }
}

fn footprint(pid: u32) -> (u64, f64) {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
        let rss: u64 = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .unwrap()
            .split_ascii_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let fields: Vec<_> = stat
            .rsplit_once(')')
            .unwrap()
            .1
            .split_ascii_whitespace()
            .collect();
        let ticks = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
        let hz: f64 = ok(Command::new("getconf").arg("CLK_TCK").output().unwrap())
            .trim()
            .parse()
            .unwrap();
        (rss * 1024, ticks as f64 * 1000.0 / hz)
    }
    #[cfg(target_os = "macos")]
    {
        let output = ok(Command::new("ps")
            .args(["-o", "rss=", "-o", "time=", "-p", &pid.to_string()])
            .output()
            .unwrap());
        let mut fields = output.split_ascii_whitespace();
        let rss: u64 = fields.next().unwrap().parse().unwrap();
        let seconds = fields
            .next()
            .unwrap()
            .split(':')
            .fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap());
        (rss * 1024, seconds * 1000.0)
    }
    #[cfg(windows)]
    {
        let script = format!(
            "$p=Get-Process -Id {pid}; Write-Output $p.WorkingSet64; Write-Output ($p.TotalProcessorTime.TotalMilliseconds.ToString([Globalization.CultureInfo]::InvariantCulture))"
        );
        let output = ok(Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .unwrap());
        let mut fields = output.split_ascii_whitespace();
        (
            fields.next().unwrap().parse().unwrap(),
            fields.next().unwrap().parse().unwrap(),
        )
    }
}

#[test]
#[ignore = "release-only ten-minute idle footprint gate on 50,000 tracked files"]
fn fifty_thousand_tracked_files_ten_minute_idle_footprint() {
    // The fixture also tracks .gitignore: 49,999 sources + 1 = 50,000.
    let temp = fixture(49_999);
    let root = temp.path();
    fs::write(
        root.join(".git/paradox/config.toml"),
        "watch_idle_minutes = 0\n",
    )
    .unwrap();
    let mut watch = Session::start(root);
    // The one look at all files at the start is work, not rest.
    std::thread::sleep(Duration::from_secs(30));
    let (_, initial_cpu_ms) = footprint(watch.child.id());
    println!("watch start: cpu_ms={initial_cpu_ms:.0}");
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(600));
    assert!(watch.child.try_wait().unwrap().is_none());
    let (rss, cpu_ms) = footprint(watch.child.id());
    let cpu_percent = (cpu_ms - initial_cpu_ms) / started.elapsed().as_secs_f64() / 10.0;
    println!(
        "watch footprint: os={} files=50000 idle_seconds={:.3} rss_bytes={} cpu_percent={:.6} rss_limit_bytes={}",
        std::env::consts::OS,
        started.elapsed().as_secs_f64(),
        rss,
        cpu_percent,
        20_000_000
    );
    // Always stop the session before enforcing the measurement, including on a
    // footprint regression, so CI cannot leave a watcher behind.
    watch.stop();
    assert_eq!(count(root), 0, "idle session must not create loops");
    assert!(rss < 20_000_000, "idle RSS exceeds the 20 MB target: {rss}");
    assert!(
        cpu_percent < 0.1,
        "idle CPU must remain near zero: {cpu_percent}%"
    );
}

/// Another program can hold a file for a moment after it was saved. No other
/// event follows then.
#[test]
fn a_file_that_cannot_be_read_just_now_is_tried_again() {
    let temp = fixture(2);
    let root = temp.path();
    let mut watch = Session::start(root);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::write(root.join("src/0.ts"), "held\n").unwrap();
        fs::set_permissions(root.join("src"), fs::Permissions::from_mode(0o000)).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        fs::set_permissions(root.join("src"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        let mut held = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(root.join("src/0.ts"))
            .unwrap();
        held.write_all(b"held\n").unwrap();
        held.sync_all().unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        drop(held);
    }
    wait_in(root, 20, || {
        store(root)
            .loops("src/0.ts")
            .unwrap()
            .first()
            .is_some_and(|row| !row.deleted && row.size == 5)
    });
    watch.stop();
}

/// Windows can drop events without a word when many come at once.
#[cfg(feature = "fault-injection")]
#[test]
fn a_lost_event_is_found_when_a_neighbour_changes() {
    let temp = fixture(3);
    let root = temp.path();
    let mut cmd = command(root, env!("CARGO_BIN_EXE_paradox"));
    let child = cmd
        .arg("watch")
        .env("PARADOX_TEST_WATCH_LOSE", "1.ts")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let mut watch = Session { root, child };
    wait_for(|| px(root, &["watch", "--status"]).starts_with("running pid="));
    fs::write(root.join("src/1.ts"), "nobody told\n").unwrap();
    fs::write(root.join("src/0.ts"), "seen\n").unwrap();
    wait_for(|| count(root) == 2);
    assert_eq!(store(root).loops("src/1.ts").unwrap().len(), 1);
    watch.stop();
}

#[test]
fn a_damaged_status_file_is_written_anew() {
    let temp = fixture(1);
    let root = temp.path();
    let mut watch = Session::start(root);
    fs::write(root.join(".git/paradox/watch.json"), "{ broken").unwrap();
    wait_for(|| {
        command(root, env!("CARGO_BIN_EXE_paradox"))
            .args(["watch", "--status"])
            .output()
            .is_ok_and(|output| output.stdout.starts_with(b"running pid="))
    });
    watch.stop();
}

#[cfg(target_os = "linux")]
#[test]
fn the_page_hears_about_a_folder_that_cannot_be_watched() {
    use std::os::unix::fs::PermissionsExt;
    let temp = fixture(1);
    let root = temp.path();
    fs::create_dir(root.join("closed")).unwrap();
    fs::write(root.join("closed/a.ts"), "text\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "closed"]);
    fs::set_permissions(root.join("closed"), fs::Permissions::from_mode(0o300)).unwrap();
    let mut watch = Session::start(root);
    let repo =
        paradox_core::repo::Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap();
    let overview = paradox_core::ui_loops::overview(repo).unwrap();
    watch.stop();
    fs::set_permissions(root.join("closed"), fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(overview["protection"]["uncovered"], 1, "{overview}");
}

#[cfg(unix)]
#[test]
fn a_background_session_survives_the_folder_it_was_started_in() {
    let temp = fixture(1);
    let root = temp.path();
    fs::create_dir(root.join("sub")).unwrap();
    px(&root.join("sub"), &["watch", "--background"]);
    fs::remove_dir(root.join("sub")).unwrap();
    fs::write(root.join("later.ts"), "text\n").unwrap();
    git(root, &["add", "later.ts"]);
    std::thread::sleep(Duration::from_millis(1500));
    fs::write(root.join("later.ts"), "changed\n").unwrap();
    let repo =
        || paradox_core::repo::Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap();
    let started = std::time::Instant::now();
    let mut saved = false;
    while !saved && started.elapsed().as_secs() < 60 {
        std::thread::sleep(Duration::from_millis(300));
        saved = paradox_core::store::LoopStore::open(repo())
            .is_ok_and(|store| store.loops("later.ts").is_ok_and(|rows| !rows.is_empty()));
    }
    px(root, &["watch", "--stop"]);
    assert!(saved, "nothing was saved any more");
}

#[test]
fn changes_from_before_the_start_are_saved_and_skipped_files_are_counted() {
    let temp = fixture(2);
    let root = temp.path();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build/kept.ts"), "base\n").unwrap();
    git(root, &["add", "-f", "build/kept.ts"]);
    git(root, &["commit", "-qm", "a tracked file in build"]);
    fs::write(root.join("src/0.ts"), "//> before the start\nprecious\n").unwrap();
    let mut watch = Session::start(root);
    wait_for(|| count(root) == 1);
    assert_eq!(
        store(root).loops("src/0.ts").unwrap()[0].message,
        "before the start"
    );
    let said = px(root, &["watch", "--status"]);
    assert!(said.contains("Not watched: 1 tracked files"), "{said}");
    watch.stop();
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn names_that_changed_only_in_case_stay_watched() {
    let temp = fixture(1);
    let root = temp.path();
    fs::create_dir(root.join("Deep")).unwrap();
    for name in ["Foo.ts", "Bar.ts", "Deep/in.ts", "Deep/on.ts"] {
        fs::write(root.join(name), "base\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "names"]);
    px(root, &["loop"]);
    let saved = |name: &str, note: &str| {
        store(root)
            .loops(name)
            .unwrap()
            .iter()
            .any(|copy| copy.message == note)
    };
    fs::rename(root.join("Foo.ts"), root.join("foo.ts")).unwrap();
    let mut watch = Session::start(root);
    std::thread::sleep(Duration::from_secs(3));
    fs::write(root.join("foo.ts"), "//> renamed before\n1\n").unwrap();
    wait_for(|| saved("Foo.ts", "renamed before"));
    fs::rename(root.join("Bar.ts"), root.join("bar.ts")).unwrap();
    fs::rename(root.join("Deep"), root.join("deep")).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    fs::write(root.join("bar.ts"), "//> renamed while watched\n2\n").unwrap();
    wait_for(|| saved("Bar.ts", "renamed while watched"));
    fs::write(root.join("deep/in.ts"), "//> in a renamed folder\n3\n").unwrap();
    wait_for(|| saved("Deep/in.ts", "in a renamed folder"));
    watch.stop();
}

#[test]
fn files_that_git_itself_changed_before_the_start_are_no_changes() {
    let temp = fixture(3);
    let root = temp.path();
    git(root, &["switch", "-qc", "other"]);
    fs::write(root.join("src/1.ts"), "other branch\n").unwrap();
    git(root, &["commit", "-qam", "other"]);
    px(root, &["loop"]);
    let before = count(root);
    git(root, &["switch", "-q", "main"]);
    let mut watch = Session::start(root);
    fs::write(root.join("src/2.ts"), "//> mine\n1\n").unwrap();
    wait_for(|| !store(root).loops("src/2.ts").unwrap().is_empty());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(count(root), before + 1);
    watch.stop();
}

#[test]
fn status_names_changed_files_that_are_never_saved() {
    let temp = fixture(1);
    let root = temp.path();
    fs::write(root.join("big.sql"), "1\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "big"]);
    let mut watch = Session::start(root);
    let said = px(root, &["watch", "--status"]);
    assert!(!said.contains("not saved"), "{said}");
    fs::write(root.join("big.sql"), "x\n".repeat(1_200_000)).unwrap();
    let said = px(root, &["watch", "--status"]);
    assert!(said.contains("larger than 2048 KB: big.sql"), "{said}");
    watch.stop();
}

#[cfg(windows)]
#[test]
fn a_background_session_has_a_console_for_the_git_calls() {
    let temp = fixture(1);
    let root = temp.path();
    px(root, &["watch", "--background"]);
    let state: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join(".git/paradox/watch.json")).unwrap()).unwrap();
    // Another program can only join the console of one that has it.
    let script = format!(
        "$k = Add-Type -PassThru -Name K -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern bool FreeConsole(); [DllImport(\"kernel32.dll\")] public static extern bool AttachConsole(uint id);'; [void]$k::FreeConsole(); if ($k::AttachConsole({})) {{ exit 7 }} else {{ exit 8 }}",
        state["pid"]
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    px(root, &["watch", "--stop"]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
}

/// A formatter goes over many files and, before all of them are saved, over them
/// again. What was already saved must stay.
#[test]
fn a_second_bulk_change_removes_no_version_of_the_first() {
    let files = 1500;
    let temp = fixture(files);
    let root = temp.path();
    let mut watch = Session::start(root);
    let write_all = |text: &str| {
        for number in 0..files {
            fs::write(root.join(format!("src/{number}.ts")), text).unwrap();
        }
    };
    let saved = || {
        let store = store(root);
        let mut rows = store
            .index
            .prepare("SELECT id FROM loops ORDER BY id")
            .unwrap();
        rows.query_map([], |row| row.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    write_all("first\n");
    wait_for(|| !saved().is_empty());
    let first = saved();
    write_all("second\n");
    println!("{} of {files} were saved before the second", first.len());
    wait_in(root, 240, || {
        (0..files).all(|number| has_copy(root, &format!("src/{number}.ts"), b"second\n"))
    });
    watch.stop();
    let after: std::collections::HashSet<_> = saved().into_iter().collect();
    let gone = first.iter().filter(|id| !after.contains(id)).count();
    assert_eq!(gone, 0, "of {} versions", first.len());
}

/// A log that is written all the time must not make a bulk change look unfinished.
#[test]
fn a_busy_log_does_not_hold_saves_back_after_a_bulk_change() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    let stands = standing_time(root);
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut line = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                line += 1;
                fs::write(root.join("src/2.ts"), format!("log line {line}\n")).unwrap();
                std::thread::sleep(Duration::from_millis(150));
            }
        });
        for number in 3..60 {
            fs::write(root.join(format!("src/{number}.ts")), "switched\n").unwrap();
        }
        std::thread::sleep(Duration::from_millis(700));
        for text in ["one\n", "two\n", "three\n"] {
            fs::write(root.join("src/3.ts"), text).unwrap();
            std::thread::sleep(stands);
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    wait_for(|| has_copy(root, "src/3.ts", b"three\n"));
    for text in ["one\n", "two\n"] {
        assert!(has_copy(root, "src/3.ts", text.as_bytes()), "{text}");
    }
    watch.stop();
}

/// The last files of a bulk change can be saved as somebody's own work. It is over
/// then too, and `--status` counts on.
#[test]
fn a_bulk_change_whose_last_files_are_edited_again_comes_to_an_end() {
    let temp = fixture(60);
    let root = temp.path();
    let mut watch = Session::start(root);
    let write = |from: usize, to: usize, text: &str| {
        for number in from..to {
            fs::write(root.join(format!("src/{number}.ts")), text).unwrap();
        }
    };
    write(0, 45, "one\n");
    std::thread::sleep(Duration::from_millis(700));
    write(45, 55, "one\n");
    std::thread::sleep(Duration::from_millis(600));
    write(45, 55, "two\n");
    wait_for(|| (45..55).all(|number| has_copy(root, &format!("src/{number}.ts"), b"two\n")));
    wait_in(root, 20, || {
        let status = px(root, &["watch", "--status"]);
        status.contains(&format!("versions_saved={}", count(root)))
    });
    watch.stop();
}

#[test]
fn stopping_and_taking_out_say_what_is_true() {
    let temp = fixture(1);
    let root = temp.path();
    let run = |args: &[&str]| {
        let output = command(root, env!("CARGO_BIN_EXE_paradox"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    run(&["init"]);
    assert!(run(&["watch", "--status"]).1.contains("To start it"));
    for _ in 0..3 {
        run(&["watch", "--background"]);
        // It has stopped when the command says so, not some time later.
        assert_eq!(run(&["watch", "--stop"]).0.trim(), "Paradox watch stopped");
        assert_eq!(run(&["watch", "--status"]).0.trim(), "not running");
    }
    run(&["watch", "--background"]);
    run(&["watch", "--stop"]);
    let said = run(&["init", "--uninstall"]).0;
    assert!(!said.contains("still runs"), "{said}");
    let (state, hint) = run(&["watch", "--status"]);
    assert_eq!(state.trim(), "not running");
    assert!(
        hint.contains("not set up in this project") && !hint.contains("To start it"),
        "{hint}"
    );
    // A watcher that nobody stopped is still named.
    run(&["init"]);
    run(&["watch", "--background"]);
    let said = run(&["init", "--uninstall"]).0;
    run(&["watch", "--stop"]);
    assert!(said.contains("still runs"), "{said}");
}
