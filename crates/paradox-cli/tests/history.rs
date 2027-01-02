use paradox_core::repo::Repo;
use paradox_core::store::LoopStore;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn command(exe: &str, root: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .env("NO_COLOR", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    command
}

fn git(root: &Path, args: &[&str]) {
    let output = command("git", root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn paradox(root: &Path, args: &[&str]) -> Output {
    command(env!("CARGO_BIN_EXE_paradox"), root)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn success(root: &Path, args: &[&str]) -> String {
    let output = paradox(root, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q", "--initial-branch=main"]);
    git(root.path(), &["config", "core.hooksPath", ".git/no-hooks"]);
    git(root.path(), &["config", "core.autocrlf", "false"]);
    git(root.path(), &["config", "commit.gpgsign", "false"]);
    fs::write(root.path().join("a.ts"), b"base a\n").unwrap();
    fs::write(root.path().join("b.ts"), b"base b\n").unwrap();
    git(root.path(), &["add", "-A"]);
    git(root.path(), &["commit", "-qm", "base"]);
    root
}

fn open(root: &Path) -> LoopStore {
    LoopStore::open(Repo::discover(&[OsString::from("-C"), root.as_os_str().to_owned()]).unwrap())
        .unwrap()
}

fn save(root: &Path, bytes: &[u8]) -> i64 {
    fs::write(root.join("a.ts"), bytes).unwrap();
    success(root, &["loop", "a.ts"]);
    open(root).loops("a.ts").unwrap()[0].id
}

#[test]
fn history_compare_rewind_undo_pin_and_head_work_end_to_end() {
    let root = fixture();
    let a = save(root.path(), b"//> fix first\nfirst\n");
    let b = save(root.path(), b"//> fix second\nsecond\n");
    let listing = success(root.path(), &["loops", "a.ts"]);
    assert!(
        listing.contains("fix first") && listing.contains("fix second") && listing.contains("HEAD")
    );
    assert!(listing.find(&format!("{b} ")).unwrap() < listing.find(&format!("{a} ")).unwrap());
    let diff = success(
        root.path(),
        &["compare", "a.ts", &a.to_string(), &b.to_string()],
    );
    assert!(
        diff.contains("-first") && diff.contains("+second"),
        "{diff}"
    );
    assert!(!diff.contains('\x1b'));
    assert!(
        !paradox(root.path(), &["compare", "a.ts", "fix"])
            .status
            .success()
    );
    success(root.path(), &["pin", &a.to_string()]);
    assert!(success(root.path(), &["loops", "a.ts"]).contains("fix first (kept)"));
    fs::write(root.path().join("b.ts"), b"other draft\n").unwrap();
    success(root.path(), &["rewind", "a.ts", &a.to_string()]);
    assert_eq!(
        fs::read(root.path().join("a.ts")).unwrap(),
        b"//> fix first\nfirst\n"
    );
    assert_eq!(
        fs::read(root.path().join("b.ts")).unwrap(),
        b"other draft\n"
    );
    success(root.path(), &["rewind", "a.ts", "undo"]);
    assert_eq!(
        fs::read(root.path().join("a.ts")).unwrap(),
        b"//> fix second\nsecond\n"
    );
    success(root.path(), &["rewind", "a.ts", "HEAD"]);
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"base a\n");
    success(root.path(), &["unpin", &a.to_string()]);
    assert!(
        !open(root.path())
            .loops("a.ts")
            .unwrap()
            .iter()
            .find(|record| record.id == a)
            .unwrap()
            .pinned
    );
}

#[test]
fn track_does_not_stage_and_untrack_only_removes_explicit_membership() {
    let root = fixture();
    fs::write(root.path().join("fresh.css"), b"/*> new style */\na {}\n").unwrap();
    success(root.path(), &["loop", "fresh.css"]);
    assert!(open(root.path()).loops("fresh.css").unwrap().is_empty());
    success(root.path(), &["track", "fresh.css"]);
    assert_eq!(
        open(root.path()).loops("fresh.css").unwrap()[0].message,
        "new style"
    );
    let tracked = command("git", root.path())
        .args(["ls-files", "--", "fresh.css"])
        .output()
        .unwrap();
    assert!(tracked.stdout.is_empty(), "track must not stage files");
    success(root.path(), &["untrack", "fresh.css"]);
    fs::write(root.path().join("fresh.css"), b"changed\n").unwrap();
    success(root.path(), &["loop"]);
    assert_eq!(open(root.path()).loops("fresh.css").unwrap().len(), 1);
    git(root.path(), &["add", "fresh.css"]);
    success(root.path(), &["loop", "fresh.css"]);
    assert_eq!(open(root.path()).loops("fresh.css").unwrap().len(), 2);
}

#[test]
fn batch_preview_requires_confirmation_and_yes_restores_each_file() {
    let root = fixture();
    let old = save(root.path(), b"old a\n");
    let current = save(root.path(), b"new a\n");
    fs::write(root.path().join("b.ts"), b"new b\n").unwrap();
    success(root.path(), &["loop", "b.ts"]);
    let at = paradox_core::history::clock_time("00:00").unwrap();
    let store = open(root.path());
    store
        .index
        .execute("UPDATE loops SET ts=?1", [at + 172_800_000])
        .unwrap();
    store
        .index
        .execute("UPDATE loops SET ts=?1 WHERE id=?2", [at - 1000, old])
        .unwrap();
    drop(store);
    let output = paradox(root.path(), &["rewind", "--at", "00:00"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("changes 2 file(s)"));
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"new a\n");
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"new b\n");
    let output = success(root.path(), &["rewind", "--at", "00:00", "--yes"]);
    assert!(output.contains("To undo"));
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"old a\n");
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"base b\n");
    assert!(
        open(root.path())
            .loops("a.ts")
            .unwrap()
            .iter()
            .any(|record| record.id == current)
    );
}

#[test]
fn help_never_initializes_a_repository_or_store() {
    let root = tempfile::tempdir().unwrap();
    for name in [
        "loops", "compare", "rewind", "pin", "unpin", "track", "untrack",
    ] {
        let output = paradox(root.path(), &[name, "--help"]);
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert!(!root.path().join(".git").exists());
    assert!(!root.path().join(".git/paradox").exists());
}

#[cfg(feature = "fault-injection")]
#[test]
fn interrupted_rewinds_keep_undo_data_recover_leases_and_suppress_self_writes() {
    for point in [
        "after_rewind_safety",
        "before_rewind_write",
        "after_rewind_write",
    ] {
        let root = fixture();
        let id = save(root.path(), b"good\n");
        save(root.path(), b"bad\n");
        success(root.path(), &["pin", &id.to_string()]);
        let result = command(env!("CARGO_BIN_EXE_paradox"), root.path())
            .args(["rewind", "a.ts", &id.to_string()])
            .env("PARADOX_TEST_CRASH_AT", point)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!result.success(), "{point} did not interrupt");
        assert_eq!(
            fs::read(root.path().join("a.ts")).unwrap(),
            if point == "after_rewind_write" {
                b"good\n".as_slice()
            } else {
                b"bad\n".as_slice()
            }
        );
        let mut store = open(root.path());
        assert_eq!(
            store
                .index
                .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        assert_eq!(
            store
                .index
                .query_row("SELECT COUNT(*) FROM operation_pins", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert!(
            store
                .loops("a.ts")
                .unwrap()
                .iter()
                .find(|record| record.id == id)
                .unwrap()
                .pinned
        );
        assert_eq!(
            store.capture(&[]).unwrap().saved,
            0,
            "{point} created a loop of Paradox's own write"
        );
        assert!(
            store
                .loops("a.ts")
                .unwrap()
                .iter()
                .any(|record| record.kind == "safety")
        );
        drop(store);
        if point == "after_rewind_write" {
            let other = save(root.path(), b"external change\n");
            let returned = save(root.path(), b"good\n");
            assert!(
                returned > other,
                "a stale writing marker suppressed a later external save"
            );
        }
        success(root.path(), &["rewind", "a.ts", "undo"]);
        assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"bad\n");
    }
}

#[test]
fn a_list_left_open_in_a_pager_does_not_block_other_commands() {
    let root = fixture();
    save(root.path(), b"first\n");
    {
        let store = open(root.path());
        store.index.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5000) INSERT INTO loops(worktree,path,blob_hash,ts,message,auto_label,head_sha,pinned,size,kind,deleted,mode) SELECT worktree,path,blob_hash,ts,'a long message to fill the pipe',1,'',0,size,'save',0,mode FROM loops,n WHERE id=1").unwrap();
    }
    let mut pager = command(env!("CARGO_BIN_EXE_paradox"), root.path())
        .args(["loops", "a.ts"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert!(
        pager.try_wait().unwrap().is_none(),
        "the list was too short"
    );
    let begun = std::time::Instant::now();
    success(root.path(), &["rewind", "a.ts", "HEAD"]);
    assert!(begun.elapsed().as_secs() < 20);
    pager.kill().unwrap();
    pager.wait().unwrap();
}

#[test]
fn wrong_names_say_so_and_times_are_local() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    git(path, &["init", "-q", "--initial-branch=main"]);
    for (key, value) in [("user.name", "Sam"), ("user.email", "sam@example.invalid")] {
        git(path, &["config", key, value]);
    }
    fs::create_dir(path.join("src")).unwrap();
    fs::write(path.join("a.ts"), "one\n").unwrap();
    fs::write(path.join("i.log"), "x\n").unwrap();
    fs::write(path.join(".gitignore"), "*.log\n").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-qm", "one"]);
    fs::write(path.join("a.ts"), "two\n").unwrap();
    success(path, &["loop"]);
    for (args, words) in [
        (vec!["loops", "no.ts"], "there is no file"),
        (vec!["compare", "no.ts"], "there is no file"),
        (vec!["loops", "src"], "is a folder"),
        (vec!["loops", "."], "not a folder"),
        (vec!["track", "no.ts"], "there is no such file"),
        (vec!["rewind", "a.ts", "999"], "has no version 999"),
        (vec!["rewind", ".env", "HEAD"], "nothing was changed"),
    ] {
        let output = paradox(path, &args);
        let text = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(!output.status.success(), "{args:?}");
        assert!(text.contains(words), "{args:?}: {text}");
    }
    let ignored = paradox(path, &["track", "i.log"]);
    assert!(String::from_utf8_lossy(&ignored.stderr).contains(".gitignore"));
    assert!(success(path, &["compare", "a.ts"]).is_empty());
    #[cfg(unix)]
    {
        let list = |zone: &str| {
            let output = Command::new(env!("CARGO_BIN_EXE_paradox"))
                .args(["loops", "a.ts"])
                .current_dir(path)
                .env("TZ", zone)
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert_ne!(list("UTC0"), list("XXX-5:30"));
    }
}

#[test]
fn the_list_of_versions_is_a_table_with_the_way_back() {
    let root = fixture();
    let path = root.path();
    let first = save(path, b"//> fix login\nfirst\n");
    let second = save(path, b"second\n");
    success(path, &["pin", &first.to_string()]);
    success(path, &["rewind", "a.ts", &first.to_string()]);
    let store = open(path);
    for (id, days) in [(first, 1), (second, 400)] {
        store
            .index
            .execute("UPDATE loops SET ts=ts-?2*86400000 WHERE id=?1", [id, days])
            .unwrap();
    }
    drop(store);
    let list = success(path, &["loops", "a.ts"]);
    let lines: Vec<_> = list.lines().collect();
    assert_eq!(lines[0], "Saved versions of a.ts, newest first", "{list}");
    assert_eq!(
        lines[1], "  No.  Saved at             Ago       What",
        "{list}"
    );
    let what = lines[1].find("What").unwrap();
    // Every row stands below its heading, whatever the numbers are.
    for line in &lines[2..lines.len() - 1] {
        assert!(
            !line.contains("head=") && !line.contains("safety"),
            "{list}"
        );
        assert_eq!(line.as_bytes()[what - 1], b' ', "{list}");
        assert_ne!(line.as_bytes()[what], b' ', "{list}");
    }
    let row = |words: &str| lines.iter().find(|line| line.contains(words)).unwrap();
    assert!(row("fix login (kept)").contains("  1 day "), "{list}");
    assert!(list.contains("400 days"), "{list}");
    assert!(row("before going back").contains(" sec "), "{list}");
    assert!(row("last commit").starts_with(" HEAD  "), "{list}");
    assert_eq!(
        *lines.last().unwrap(),
        "Go back with: paradox rewind a.ts NUMBER"
    );
}

#[test]
fn the_way_back_in_the_list_can_be_typed_as_it_stands() {
    let root = fixture();
    let path = root.path();
    let name = if cfg!(windows) {
        "a long name.ts"
    } else {
        "it's a long name $x.ts"
    };
    let folder = path.join("some folder");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join(name), "base\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "more"]);
    fs::write(folder.join(name), "first\n").unwrap();
    success(&folder, &["loop", name]);
    for (stands, args) in [
        (folder.as_path(), vec!["loops", name]),
        (path, vec!["-C", "some folder", "loops", name]),
    ] {
        let list = success(stands, &args);
        let line = list.lines().last().unwrap();
        let line = line.strip_prefix("Go back with: paradox ").unwrap();
        let line = line.strip_suffix("NUMBER").unwrap();
        fs::write(folder.join(name), "second\n").unwrap();
        let program = env!("CARGO_BIN_EXE_paradox");
        #[cfg(unix)]
        let output = command("sh", stands)
            .args(["-c", &format!("\"{program}\" {line} HEAD")])
            .output()
            .unwrap();
        #[cfg(windows)]
        let output = {
            use std::os::windows::process::CommandExt;
            command("cmd", stands)
                .raw_arg(format!("/S /C \"\"{program}\" {line} HEAD\""))
                .output()
                .unwrap()
        };
        assert!(output.status.success(), "{line}: {output:?}");
        assert_eq!(fs::read(folder.join(name)).unwrap(), b"base\n", "{line}");
    }
    // Nothing to go back to, nothing said about it.
    assert!(!success(path, &["loops", "b.ts"]).contains("Go back"));
}

#[test]
fn the_first_version_is_compared_with_the_commit_it_was_made_on() {
    let root = fixture();
    let path = root.path();
    fs::write(path.join("a.ts"), "one\ntwo\nthree\n").unwrap();
    git(path, &["commit", "-qam", "three lines"]);
    save(path, b"one\nTWO\nthree\n");
    save(path, b"one\nTWO\nthree\nfour\n");
    let list = success(path, &["loops", "a.ts"]);
    let what = |number: usize| {
        let row = list.lines().nth(1 + number).unwrap();
        row.split_whitespace().skip(5).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(
        (what(1), what(2)),
        ("+1 -0".into(), "+1 -1".into()),
        "{list}"
    );
    // A file that no commit has is new as a whole.
    fs::write(path.join("new.ts"), "a\nb\n").unwrap();
    git(path, &["add", "new.ts"]);
    success(path, &["loop", "new.ts"]);
    assert!(success(path, &["loops", "new.ts"]).contains("+2 -0"));
    // Its own note still names it.
    fs::write(path.join("note.ts"), "//> my note\na\n").unwrap();
    git(path, &["add", "note.ts"]);
    success(path, &["loop", "note.ts"]);
    assert!(success(path, &["loops", "note.ts"]).contains("my note"));
}

#[test]
fn going_back_says_to_which_version() {
    let root = fixture();
    let path = root.path();
    let first = save(path, b"first\n");
    save(path, b"second\n");
    success(path, &["rewind", "a.ts", &first.to_string()]);
    success(path, &["rewind", "a.ts", "undo"]);
    success(path, &["rewind", "a.ts", "HEAD"]);
    let list = success(path, &["loops", "a.ts"]);
    let rows: Vec<_> = list
        .lines()
        .filter_map(|line| line.split_once("before going back to "))
        .map(|(_, rest)| rest)
        .collect();
    assert_eq!(rows.len(), 3, "{list}");
    assert_eq!(rows[0], "a committed version", "{list}");
    assert_eq!(rows[2], format!("version {first}"), "{list}");
    assert!(
        rows[1].starts_with("version ") && rows[1] != rows[2],
        "{list}"
    );
}

#[test]
fn what_people_read_speaks_of_versions() {
    let root = fixture();
    let path = root.path();
    let stats = success(path, &["loop", "--stats"]);
    assert!(stats.starts_with("Saved versions: 0, using "), "{stats}");
    assert!(!stats.contains("oldest"), "{stats}");
    let first = save(path, b"first\n");
    let stats = success(path, &["loop", "--stats"]);
    assert!(
        stats.starts_with("Saved versions: 1, using ") && stats.contains(", the oldest from 20"),
        "{stats}"
    );
    let number = first.to_string();
    assert_eq!(
        success(path, &["pin", &number]).trim(),
        format!("Version {first} pinned")
    );
    let compared = success(path, &["compare", "a.ts", &number, "HEAD"]);
    assert!(
        compared.contains(&format!("(version {first})")),
        "{compared}"
    );
    let help = success(path, &["--help"]);
    assert!(!help.contains("A loop is"), "{help}");
}

#[test]
fn the_name_in_the_list_also_finds_the_version() {
    let root = fixture();
    let path = root.path();
    fs::write(path.join("a.ts"), "one\ntwo\nthree\n").unwrap();
    git(path, &["commit", "-qam", "three lines"]);
    save(path, b"one\nTWO\nthree\n");
    success(path, &["rewind", "a.ts", "+1 -1"]);
    save(path, b"one\nTWO\nTHREE\n");
    let unclear = paradox(path, &["rewind", "a.ts", "+1 -1"]);
    assert!(!unclear.status.success(), "two rows have this name");
}

#[test]
fn other_line_endings_and_filters_do_not_confuse_the_first_version() {
    let root = fixture();
    let path = root.path();
    git(path, &["config", "core.autocrlf", "true"]);
    fs::write(path.join("a.ts"), "one\ntwo\nthree\n").unwrap();
    git(path, &["commit", "-qam", "three lines"]);
    save(path, b"one\nTWO\nthree\n");
    assert!(success(path, &["loops", "a.ts"]).contains("+1 -1"));
    // Listing runs no filter of the project.
    fs::write(path.join(".gitattributes"), "a.ts filter=loud\n").unwrap();
    git(path, &["config", "filter.loud.smudge", "touch ran; cat"]);
    assert!(success(path, &["loops", "a.ts"]).contains("+3 -0"));
    assert!(!path.join("ran").exists());
    for other in ["ident", "working-tree-encoding=ISO-8859-1"] {
        fs::write(path.join(".gitattributes"), format!("a.ts {other}\n")).unwrap();
        let list = success(path, &["loops", "a.ts"]);
        assert!(list.contains("+3 -0"), "{other}: {list}");
    }
}
