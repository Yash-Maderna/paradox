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
    // Paradox made this file, so it goes again.
    assert!(!new.join(".claude/settings.json").exists());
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
fn giving_up_a_commit_keeps_what_was_staged_while_the_editor_was_open() {
    let root = started(&[("a.ts", "base\n"), ("b.ts", "base\n")]);
    let root = root.path();
    let commit = |editor: &str| {
        let output = command(root, env!("CARGO_BIN_EXE_paradox"))
            .args(["commit", "a.ts"])
            .env("GIT_EDITOR", editor)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success());
    };
    fs::write(root.join("a.ts"), "//> note\nmine\n").unwrap();
    commit("true");
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
    let commit_all = |editor: &str| {
        let output = command(root, env!("CARGO_BIN_EXE_paradox"))
            .arg("commit")
            .env("GIT_EDITOR", editor)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!output.status.success());
    };
    commit_all("true");
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
    fs::write(root.join("later.ts"), "later\n").unwrap();
    git(root, &["add", "later.ts"]);
    commit_all("printf 'chosen\\n' > b.ts && git add b.ts && true");
    assert_eq!(git(root, &["show", ":b.ts"]), "chosen\n");
    assert_eq!(git(root, &["show", ":later.ts"]), "later\n");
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

#[test]
fn setting_up_again_without_the_record_never_makes_a_hook_call_itself() {
    let root = started(&[("a.ts", "one\n")]);
    let root = root.path();
    hook(
        &root.join(".git/hooks/pre-commit"),
        "#!/bin/sh\necho ran >> own-hook-ran\n",
    );
    ok(px(root, &["init"]));
    for _ in 0..2 {
        fs::remove_dir_all(root.join(".git/paradox")).unwrap();
        ok(px(root, &["init"]));
        let original = root.join(".git/hooks/pre-commit.paradox-original");
        assert!(
            fs::read_to_string(original)
                .unwrap()
                .contains("own-hook-ran")
        );
    }
    fs::write(root.join("a.ts"), "//> note\ntwo\n").unwrap();
    git(root, &["commit", "-qam", "two"]);
    assert_eq!(
        fs::read_to_string(root.join("own-hook-ran")).unwrap(),
        "ran\n"
    );
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "two\n");
    ok(px(root, &["init", "--uninstall"]));
    let own = fs::read_to_string(root.join(".git/hooks/pre-commit")).unwrap();
    assert!(own.contains("own-hook-ran"));
    assert!(!root.join(".git/hooks/post-commit").exists());
}

#[test]
fn uninstall_says_when_hooks_stay() {
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    git(root, &["config", "core.hooksPath", ".git/other"]);
    let output = px(root, &["init", "--uninstall"]);
    assert!(errors(&output).contains("stays"), "{}", errors(&output));
}

#[test]
fn a_private_note_in_an_old_encoding_is_not_committed() {
    let root = started(&[("a.ts", "one\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), b"//> \xe9t\xe9\ntwo\n").unwrap();
    ok(px(root, &["commit", "-m", "two"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "two\n");
}

/// Without the program the hook itself looks for notes, by the same rules.
#[test]
fn the_hook_without_its_program_knows_notes_from_real_text() {
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    for name in ["pre-commit", "post-commit"] {
        let path = root.join(".git/hooks").join(name);
        let text = fs::read_to_string(&path).unwrap();
        let text: String = text
            .lines()
            .map(|line| {
                if line.starts_with("paradox_exe=") {
                    "paradox_exe=/gone/paradox-program\n".to_owned()
                } else {
                    format!(
                        "{}\n",
                        line.replace("command -v paradox", "command -v gone-paradox")
                    )
                }
            })
            .collect();
        hook(&path, &text);
    }
    for (name, text, stops) in [
        ("err.txt", "--> src/main.rs:3\n", false),
        ("q.md", "#> quoted\n", false),
        ("plain.ts", "code\n", false),
        ("note.ts", "//> private\ncode\n", true),
        ("bom.ts", "\u{feff}//> private\ncode\n", true),
        ("note.md", "<!--> private -->\ntext\n", true),
        ("note.txt", "//> private\ntext\n", true),
    ] {
        fs::write(root.join(name), text).unwrap();
        git(root, &["add", name]);
        let output = command(root, "git")
            .args(["commit", "-qm", name])
            .output()
            .unwrap();
        assert_eq!(
            !output.status.success(),
            stops,
            "{name}: {}",
            errors(&output)
        );
        git(root, &["rm", "-qf", "--cached", "--ignore-unmatch", name]);
        fs::remove_file(root.join(name)).unwrap();
        if !stops {
            git(root, &["reset", "-q", "--hard", "HEAD"]);
        }
    }
}

#[test]
fn uninstalling_takes_away_the_lists_it_made_but_nothing_else() {
    let root = started(&[]);
    let root = root.path();
    fs::create_dir(root.join(".vscode")).unwrap();
    let settings = "{\n  // mine\n  \"editor.tabSize\": 2\n}\n";
    fs::write(root.join(".vscode/settings.json"), settings).unwrap();
    let empty = "{\n  \"recommendations\": []\n}\n";
    fs::write(root.join(".vscode/extensions.json"), empty).unwrap();
    ok(px(root, &["init"]));
    ok(px(root, &["init"]));
    assert!(root.join(".claude/settings.json").exists());
    ok(px(root, &["init", "--uninstall"]));
    let after = fs::read_to_string(root.join(".vscode/settings.json")).unwrap();
    assert!(after.contains("// mine") && after.contains("tabSize"));
    assert!(!after.contains("runonsave"), "{after}");
    let after = fs::read_to_string(root.join(".vscode/extensions.json")).unwrap();
    assert!(after.contains("\"recommendations\""), "{after}");
    assert!(!root.join(".claude/settings.json").exists());
}

#[test]
fn a_commit_option_without_its_value_ends_like_git() {
    let root = started(&[]);
    let output = px(root.path(), &["commit", "-m"]);
    assert_eq!(output.status.code(), Some(129));
}

#[test]
fn a_note_written_the_wrong_way_is_named_once_and_can_be_taken_back() {
    let root = started(&[
        ("old.py", "//> was always here\nx = 1\n"),
        ("text.py", "x = 1\n"),
    ]);
    let root = root.path();
    fs::create_dir(root.join("sub dir")).unwrap();
    fs::write(root.join("old.py"), "//> was always here\nx = 2\n").unwrap();
    fs::write(root.join("text.py"), "x = (\n//> in a text\n)\n").unwrap();
    fs::write(root.join("page.md"), "#> quoted\n").unwrap();
    fs::write(root.join("data.json"), "//> comment\n{}\n").unwrap();
    fs::write(root.join("right.py"), "#> fine\nx = 1\n").unwrap();
    let output = px(root, &["commit", "-qm", "one"]);
    let said = errors(&output);
    assert!(output.status.success());
    // Wrong for this kind of file, not at the top, and a kind without notes.
    assert_eq!(said.matches("was committed too").count(), 3, "{said}");
    assert!(!said.contains("old.py"), "{said}");
    assert!(!said.contains("of right.py"), "{said}");
    assert!(
        said.contains("page.md") && said.contains("<!--> ... -->"),
        "{said}"
    );

    let cart = root.join("sub dir/cart.py");
    fs::write(&cart, "//> secret thought\nx = 3\n").unwrap();
    fs::write(root.join("other.ts"), "other\n").unwrap();
    let output = px(&root.join("sub dir"), &["commit", "-qm", "two"]);
    let said = errors(&output);
    assert!(said.contains("sub dir/cart.py"), "{said}");
    assert!(
        said.ends_with("  paradox commit --amend --no-edit cart.py\n"),
        "{said}"
    );
    // Exactly what the message says.
    fs::write(&cart, "x = 3\n").unwrap();
    let output = px(
        &root.join("sub dir"),
        &["commit", "--amend", "--no-edit", "cart.py"],
    );
    assert!(output.status.success());
    assert!(!errors(&output).contains("was committed too"));
    assert_eq!(git(root, &["show", "HEAD:sub dir/cart.py"]), "x = 3\n");
    assert_eq!(git(root, &["show", "HEAD:other.ts"]), "other\n");
    assert!(!git(root, &["log", "-p"]).contains("secret thought"));
}

#[test]
fn init_does_not_make_a_second_project_inside_one_that_git_refuses() {
    let root = started(&[]);
    let root = root.path();
    fs::create_dir(root.join("sub")).unwrap();
    let output = command(&root.join("sub"), env!("CARGO_BIN_EXE_paradox"))
        .arg("init")
        .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(errors(&output).contains("dubious ownership"));
    assert!(!root.join("sub/.git").exists());
    // Where there is none yet, it still makes one.
    let fresh = tempfile::tempdir().unwrap();
    ok(px(fresh.path(), &["init"]));
    assert!(fresh.path().join(".git").is_dir());
}

#[test]
fn notes_are_taken_out_of_many_files_at_once() {
    let root = started(&[]);
    let root = root.path();
    for i in 0..400 {
        let text = match i % 4 {
            0 => format!("//> note {i}\ncode {i}\n"),
            1 => format!("code {i}\n"),
            2 => String::new(),
            _ => "x".repeat(70_000 + i),
        };
        fs::write(root.join(format!("f{i}.ts")), text).unwrap();
    }
    fs::write(root.join("big.ts"), "y\n".repeat(5_000_000)).unwrap();
    fs::write(root.join("mac.ts"), "//> old mac note\rcode\rmore\n").unwrap();
    fs::write(root.join("z.ts"), "//> after the big one\nz\n").unwrap();
    ok(px(root, &["commit", "-qm", "many"]));
    for i in (0..400).step_by(4) {
        let name = format!("HEAD:f{i}.ts");
        assert_eq!(git(root, &["show", &name]), format!("code {i}\n"));
    }
    assert_eq!(git(root, &["show", "HEAD:f1.ts"]), "code 1\n");
    assert_eq!(git(root, &["show", "HEAD:f2.ts"]), "");
    assert_eq!(git(root, &["show", "HEAD:f3.ts"]).len(), 70_003);
    assert_eq!(git(root, &["show", "HEAD:big.ts"]).len(), 10_000_000);
    assert_eq!(git(root, &["show", "HEAD:mac.ts"]), "code\rmore\n");
    assert_eq!(git(root, &["show", "HEAD:z.ts"]), "z\n");
}

#[cfg(unix)]
fn interrupted(root: &Path, slow_hook: &str) {
    use std::os::unix::process::CommandExt;
    hook(
        &root.join(".git/hooks").join(slow_hook),
        "#!/bin/sh\ntouch .git/slow\nexec sleep 60\n",
    );
    let started = std::time::Instant::now();
    let mut child = command(root, env!("CARGO_BIN_EXE_paradox"))
        .args(["commit", "-m", "x"])
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    while !root.join(".git/slow").exists() {
        assert!(started.elapsed().as_secs() < 30);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let group = format!("-{}", child.id());
    let kill = Command::new("kill").args(["-INT", "--", &group]).status();
    assert!(kill.unwrap().success());
    child.wait().unwrap();
    assert!(started.elapsed().as_secs() < 50);
    assert!(!root.join(".git/index.lock").exists());
}

#[cfg(unix)]
#[test]
fn ctrl_c_during_a_commit_keeps_the_chosen_staging_and_no_lock() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), "chosen\n").unwrap();
    git(root, &["add", "a.ts"]);
    fs::write(root.join("a.ts"), "//> note\nnot yet\n").unwrap();
    interrupted(root, "pre-commit");
    assert_eq!(git(root, &["show", ":a.ts"]), "chosen\n");
    assert_eq!(git(root, &["log", "--format=%s"]).lines().count(), 1);
}

#[cfg(unix)]
#[test]
fn ctrl_c_after_the_commit_was_made_does_not_stage_its_opposite() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), "changed\n").unwrap();
    interrupted(root, "post-commit");
    assert_eq!(git(root, &["log", "--format=%s"]).lines().count(), 2);
    assert_eq!(git(root, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn init_does_not_make_a_second_project_inside_a_damaged_one() {
    let root = started(&[]);
    let root = root.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join(".git/HEAD"), "").unwrap();
    for args in [vec!["init"], vec!["init", "."], vec!["init", "-b", "main"]] {
        let output = px(&root.join("sub"), &args);
        assert!(!output.status.success());
        assert!(
            errors(&output).contains("Git cannot open"),
            "{}",
            errors(&output)
        );
    }
    assert!(!root.join("sub/.git").exists());
}

#[test]
fn an_older_save_command_is_replaced_by_the_new_one() {
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    // As the earlier version wrote it.
    let safe = "^[^$`\\\"]*$";
    for file in [root.join(".vscode/settings.json"), {
        let name = git(root, &["rev-parse", "--absolute-git-dir"]);
        let store = Path::new(name.trim()).join("paradox");
        fs::read_dir(store)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with("setup-") && name != "setup-hooks.json"
            })
            .unwrap()
    }] {
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains(safe), "{text}");
        fs::write(&file, text.replace(safe, ".*")).unwrap();
    }
    ok(px(root, &["init"]));
    let text = fs::read_to_string(root.join(".vscode/settings.json")).unwrap();
    assert_eq!(text.matches("paradox loop").count(), 1, "{text}");
    assert!(text.contains(safe), "{text}");
    ok(px(root, &["init", "--uninstall"]));
    assert!(!root.join(".vscode/settings.json").exists());
}

#[test]
fn a_copy_of_a_project_with_its_settings_is_known_as_set_up() {
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "settings"]);
    let place = tempfile::tempdir().unwrap();
    let copy = place.path().join("copy");
    git(
        root,
        &[
            "clone",
            "-q",
            root.to_str().unwrap(),
            copy.to_str().unwrap(),
        ],
    );
    ok(px(&copy, &["init"]));
    let repo = Repo::discover(&["-C".into(), copy.as_os_str().to_owned()]).unwrap();
    let overview = paradox_core::ui_loops::overview(repo).unwrap();
    assert_eq!(overview["protection"]["state"], "hooks");
    ok(px(&copy, &["init", "--uninstall"]));
    // The settings belong to the project, not to this copy.
    assert!(copy.join(".claude/settings.json").exists());
    let repo = Repo::discover(&["-C".into(), copy.as_os_str().to_owned()]).unwrap();
    let overview = paradox_core::ui_loops::overview(repo).unwrap();
    assert_eq!(overview["protection"]["state"], "off");
}

#[test]
fn a_very_long_list_of_waiting_files_becomes_a_look_at_everything() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    drop(store(root));
    fs::write(root.join("a.ts"), "changed\n").unwrap();
    let repo = Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap();
    let names: Vec<_> = (0..900)
        .map(|i| std::path::PathBuf::from(format!("{i}-{}.ts", "n".repeat(90))))
        .collect();
    paradox_core::pending::enqueue(&repo, &names).unwrap();
    fs::write(root.join("first.txt"), "other\n").unwrap();
    ok(px(root, &["loop", "first.txt"]));
    assert_eq!(store(root).loops("a.ts").unwrap().len(), 1);
}

#[test]
fn only_empty_folders_that_paradox_made_go_when_it_is_taken_out() {
    let root = started(&[]);
    let root = root.path();
    // Both are ours and stay empty: both go.
    ok(px(root, &["init"]));
    ok(px(root, &["init"]));
    ok(px(root, &["init", "--uninstall"]));
    assert!(!root.join(".claude").exists() && !root.join(".vscode").exists());
    // One was there before and the other got a file of the person: both stay.
    fs::create_dir(root.join(".claude")).unwrap();
    ok(px(root, &["init"]));
    fs::write(root.join(".vscode/mine.json"), "{}").unwrap();
    ok(px(root, &["init", "--uninstall"]));
    assert!(root.join(".claude").is_dir());
    assert_eq!(fs::read(root.join(".vscode/mine.json")).unwrap(), b"{}");
    // Ours, but taken away and made anew by the person, without our file.
    fs::remove_dir(root.join(".claude")).unwrap();
    ok(px(root, &["init"]));
    fs::remove_dir_all(root.join(".claude")).unwrap();
    fs::create_dir(root.join(".claude")).unwrap();
    ok(px(root, &["init", "--uninstall"]));
    assert!(root.join(".claude").is_dir());
}

#[test]
fn hooks_that_stay_behind_do_not_make_a_project_look_set_up() {
    let root = started(&[]);
    let root = root.path();
    ok(px(root, &["init"]));
    // Another hook tool came later, so the old hooks cannot be taken away.
    fs::create_dir(root.join(".husky")).unwrap();
    git(root, &["config", "core.hooksPath", ".husky"]);
    px(root, &["init", "--uninstall"]);
    assert!(root.join(".git/paradox/setup-hooks.json").exists());
    let status = px(root, &["watch", "--status"]);
    let hint = String::from_utf8_lossy(&status.stderr);
    assert!(hint.contains("not set up in this project"), "{hint}");
}
