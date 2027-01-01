use paradox_core::{repo::Repo, store::LoopStore};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn command(root: &Path, binary: &str) -> Command {
    let mut c = Command::new(binary);
    c.current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("absent-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    c
}
fn px(root: &Path, args: &[&str]) -> Output {
    command(root, env!("CARGO_BIN_EXE_paradox"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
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
fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    git(root.path(), &["init", "-q", "--initial-branch=main"]);
    git(root.path(), &["config", "commit.gpgsign", "false"]);
    git(root.path(), &["config", "core.autocrlf", "false"]);
    root
}
fn store(root: &Path) -> LoopStore {
    LoopStore::open(Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap()).unwrap()
}
fn hook(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    paradox_core::setup::executable(path).unwrap();
}
fn started(files: &[(&str, &str)]) -> tempfile::TempDir {
    let root = fixture();
    fs::write(root.path().join("first.txt"), "first\n").unwrap();
    for (name, text) in files {
        fs::write(root.path().join(name), text).unwrap();
    }
    git(root.path(), &["add", "-A"]);
    git(root.path(), &["commit", "-qm", "start"]);
    root
}
fn errors(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_renamed_project_keeps_its_copies_hooks_and_clean_uninstall() {
    let home = started(&[]);
    let (old, new) = (home.path().join("old"), home.path().join("new"));
    fs::create_dir(&old).unwrap();
    git(&old, &["init", "-q", "--initial-branch=main"]);
    fs::write(old.join("a.ts"), "base\n").unwrap();
    git(&old, &["add", "-A"]);
    git(&old, &["commit", "-qm", "start"]);
    let own = "#!/bin/sh\necho ran >> .git/own-hook\n";
    hook(&old.join(".git/hooks/pre-commit"), own);
    ok(px(&old, &["init"]));
    fs::write(old.join("a.ts"), "precious\n").unwrap();
    ok(px(&old, &["loop", "a.ts"]));
    let id = store(&old).loops("a.ts").unwrap()[0].id.to_string();
    fs::rename(&old, &new).unwrap();
    fs::write(new.join("a.ts"), "//> note\nlater\n").unwrap();
    git(&new, &["add", "a.ts"]);
    git(&new, &["commit", "-qm", "after the move"]);
    assert_eq!(git(&new, &["show", "HEAD:a.ts"]), "later\n");
    assert!(new.join(".git/own-hook").exists());
    ok(px(&new, &["rewind", "a.ts", &id]));
    assert_eq!(fs::read_to_string(new.join("a.ts")).unwrap(), "precious\n");
    ok(px(&new, &["init"]));
    ok(px(&new, &["init", "--uninstall"]));
    assert_eq!(
        fs::read_to_string(new.join(".git/hooks/pre-commit")).unwrap(),
        own
    );
    assert!(!new.join(".git/hooks/post-commit").exists());
    assert!(
        !fs::read_to_string(new.join(".claude/settings.json"))
            .unwrap()
            .contains("paradox")
    );
}

#[test]
fn hooks_shared_with_other_people_are_left_alone() {
    let root = started(&[]);
    let root = root.path();
    fs::create_dir(root.join("team")).unwrap();
    hook(&root.join("team/pre-commit"), "#!/bin/sh\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "team hooks"]);
    git(root, &["config", "core.hooksPath", "team"]);
    let output = px(root, &["init"]);
    assert!(output.status.success());
    assert!(errors(&output).contains("is shared with other people"));
    assert_eq!(git(root, &["status", "--porcelain", "--", "team"]), "");
}

#[test]
fn a_commit_that_does_not_happen_leaves_the_staged_selection_alone() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), "chosen\n").unwrap();
    git(root, &["add", "a.ts"]);
    fs::write(root.join("a.ts"), "not yet\n").unwrap();
    fs::write(root.join("new.ts"), "new\n").unwrap();
    for args in [
        &["commit", "--dry-run"][..],
        &["commit", "--no-such-option"],
        &["commit", "-m", ""],
    ] {
        px(root, args);
        assert_eq!(git(root, &["show", ":a.ts"]), "chosen\n", "{args:?}");
        assert_eq!(git(root, &["ls-files", "new.ts"]), "", "{args:?}");
    }
    ok(px(root, &["commit", "-qm", "everything"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "not yet\n");
}

#[test]
fn choosing_single_changes_commits_only_those() {
    let root = started(&[("a.ts", "one\n"), ("b.ts", "two\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), "ONE\n").unwrap();
    fs::write(root.join("b.ts"), "TWO\n").unwrap();
    fs::write(root.join("new.ts"), "new\n").unwrap();
    let mut child = command(root, env!("CARGO_BIN_EXE_paradox"))
        .args(["commit", "-p", "-m", "chosen"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"y\nn\n").unwrap();
    ok(child.wait_with_output().unwrap());
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "ONE\n");
    assert_eq!(git(root, &["show", "HEAD:b.ts"]), "two\n");
    assert_eq!(git(root, &["ls-files", "new.ts"]), "");
}

#[test]
fn a_changed_note_alone_makes_no_empty_commit() {
    let root = started(&[("a.ts", "code\n")]);
    let root = root.path();
    ok(px(root, &["init"]));
    ok(px(root, &["commit", "-qm", "set up"]));
    fs::write(root.join("a.ts"), "//> only a note\ncode\n").unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);
    for output in [
        px(root, &["commit", "-m", "empty"]),
        command(root, "git")
            .args(["commit", "-am", "empty"])
            .output()
            .unwrap(),
    ] {
        assert_eq!(output.status.code(), Some(1));
        assert!(errors(&output).contains("only private notes changed"));
        assert_eq!(git(root, &["rev-parse", "HEAD"]), head);
    }
    ok(px(root, &["commit", "--amend", "-qm", "new message"]));
    // After committing one file by name the note is not left staged either.
    fs::write(root.join("a.ts"), "//> a note\nmore code\n").unwrap();
    git(root, &["commit", "-qm", "one file", "--", "a.ts"]);
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "more code\n");
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn unsolved_conflict_lines_are_not_committed() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    git(root, &["switch", "-qc", "other"]);
    fs::write(root.join("a.ts"), "theirs\n").unwrap();
    git(root, &["commit", "-qam", "theirs"]);
    git(root, &["switch", "-q", "main"]);
    fs::write(root.join("a.ts"), "ours\n").unwrap();
    git(root, &["commit", "-qam", "ours"]);
    command(root, "git")
        .args(["merge", "other"])
        .output()
        .unwrap();
    let output = px(root, &["commit", "-m", "merge"]);
    assert_eq!(output.status.code(), Some(1), "{}", errors(&output));
    assert!(errors(&output).contains("unsolved conflict lines"));
    fs::write(root.join("a.ts"), "both\n").unwrap();
    ok(px(root, &["commit", "-qm", "merge"]));
}

#[cfg(unix)]
#[test]
fn hooks_that_look_for_their_own_file_still_work() {
    let root = started(&[]);
    let root = root.path();
    fs::write(root.join(".git/hooks/lib.sh"), "echo ran > .git/ran\n").unwrap();
    hook(
        &root.join(".git/hooks/pre-commit"),
        "#!/bin/bash\nset -e\nsource \"$(dirname \"${BASH_SOURCE[0]}\")/lib.sh\"\n",
    );
    ok(px(root, &["init"]));
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "set up"]);
    assert!(root.join(".git/ran").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_does_not_block_commits() {
    use std::os::unix::ffi::OsStrExt;
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.ts");
    fs::write(root.join(name), "//> note\ncode\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "odd name"]);
    assert!(!git(root, &["grep", "-c", "", "HEAD"]).is_empty());
    let output = command(root, "git")
        .args(["grep", "note", "HEAD"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&output.stdout).contains("//> note"));
}
