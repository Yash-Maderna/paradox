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
fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    paradox_core::setup::executable(path).unwrap();
}

#[test]
fn init_merges_jsonc_is_idempotent_and_uninstalls_only_owned_entries() {
    let root = fixture();
    let root = root.path();
    fs::create_dir(root.join(".vscode")).unwrap();
    fs::create_dir(root.join(".claude")).unwrap();
    fs::write(root.join(".vscode/settings.json"), "{\n// keep this comment\n\"editor.tabSize\": 3,\n\"emeraldwalk.runonsave\": {\"commands\":[{\"cmd\":\"existing command\"},],},\n}\n").unwrap();
    fs::write(root.join(".claude/settings.json"), "{\"permissions\": {\"allow\":[\"Read\",]}, \"hooks\": {\"PostToolUse\":[{\"matcher\":\"Read\",\"hooks\":[]},],},}\n").unwrap();
    ok(px(root, &["init"]));
    let settings = fs::read_to_string(root.join(".vscode/settings.json")).unwrap();
    assert!(
        settings.contains("// keep this comment")
            && settings.contains("existing command")
            && settings.contains("\"isAsync\": true")
    );
    assert!(settings.contains("${file}"));
    let claude = fs::read_to_string(root.join(".claude/settings.json")).unwrap();
    assert!(
        claude.contains("Edit|Write|MultiEdit")
            && claude.contains("paradox loop --hook claude")
            && claude.contains("\"Read\"")
    );
    ok(px(root, &["init"]));
    assert_eq!(
        fs::read_to_string(root.join(".vscode/settings.json")).unwrap(),
        settings
    );
    ok(px(root, &["init", "--uninstall"]));
    let settings = fs::read_to_string(root.join(".vscode/settings.json")).unwrap();
    assert!(
        settings.contains("existing command")
            && settings.contains("// keep this comment")
            && !settings.contains("${file}")
    );
    let claude = fs::read_to_string(root.join(".claude/settings.json")).unwrap();
    assert!(claude.contains("\"Read\"") && !claude.contains("paradox loop"));
    assert!(!root.join(".git/hooks/pre-commit").exists());
    ok(px(root, &["init", "--uninstall"]));
}

#[test]
fn print_commands_do_not_initialize_a_repository_or_install_anything() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let rule = ok(px(
        root,
        &[
            "init",
            "--print-agent-rule",
            "--guide-path",
            "docs/Agent Guide.md",
        ],
    ));
    for text in [
        "docs/Agent Guide.md",
        "paradox commit",
        "paradox track",
        "paradox watch --background",
        "line 2",
        "/*>",
        "<!-->",
    ] {
        assert!(rule.contains(text), "{rule}");
    }
    for editor in ["neovim", "jetbrains", "sublime"] {
        assert!(!ok(px(root, &["init", "--print-editor-config", editor])).is_empty());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    ok(px(root, &["init"]));
    assert!(root.join(".git").is_dir());
    assert!(root.join(".git/paradox").is_dir());
    assert_eq!(
        store(root)
            .index
            .query_row("SELECT COUNT(*) FROM loops", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn raw_git_commit_chains_hooks_and_strips_every_marker_without_touching_working_bytes() {
    let root = fixture();
    let root = root.path();
    git(root, &["config", "core.hooksPath", "custom-hooks"]);
    fs::create_dir(root.join("custom-hooks")).unwrap();
    script(
        &root.join("custom-hooks/pre-commit"),
        "#!/bin/sh\nprintf 'first\\n' >> hook-order\n",
    );
    let original = fs::read(root.join("custom-hooks/pre-commit")).unwrap();
    ok(px(root, &["init"]));
    let forms = [
        ("a.ts", "//> msg\r\nbody\r\n"),
        ("b.py", "#> msg\nbody"),
        ("c.sql", "-- > msg\nbody\n"),
        ("d.ini", ";> msg\nbody\n"),
        ("e.tex", "%> msg\nbody\n"),
        ("f.css", "/*> msg */\r\nbody\r\n"),
        ("g.html", "<!--> msg -->\nbody\n"),
        ("h.sh", "#!/bin/sh\n#> msg\nbody\n"),
        ("i.php", "<?php\r\n//> msg\r\nbody\r\n"),
        ("j.sql", "--> msg\nbody\n"),
    ];
    for (name, bytes) in forms {
        fs::write(root.join(name), bytes).unwrap();
    }
    fs::write(root.join("no.json"), "//> invalid JSON comment\n{}").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "markers"]);
    assert_eq!(
        fs::read_to_string(root.join("hook-order")).unwrap(),
        "first\n"
    );
    for (name, bytes) in forms {
        assert_eq!(fs::read(root.join(name)).unwrap(), bytes.as_bytes());
        let range = paradox_core::message::marker_range(Path::new(name), bytes.as_bytes()).unwrap();
        let expected = format!("{}{}", &bytes[..range.start], &bytes[range.end..]);
        assert_eq!(git(root, &["show", &format!("HEAD:{name}")]), expected);
    }
    assert_eq!(
        git(root, &["show", "HEAD:no.json"]),
        "//> invalid JSON comment\n{}"
    );
    assert!(!git(root, &["ls-tree", "-r", "--name-only", "HEAD"]).contains(".git/paradox/"));
    ok(px(root, &["init", "--uninstall"]));
    assert_eq!(
        fs::read(root.join("custom-hooks/pre-commit")).unwrap(),
        original
    );
}

#[test]
fn wrapper_partial_and_file_first_commits_preserve_unrelated_staging_and_skip_user_hooks_on_no_verify()
 {
    let root = fixture();
    let root = root.path();
    fs::write(root.join("a.ts"), "base a\n").unwrap();
    fs::write(root.join("b.ts"), "base b\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "base"]);
    fs::write(root.join("a.ts"), "//> first\nfirst\n").unwrap();
    fs::write(root.join("b.ts"), "other staged\n").unwrap();
    git(root, &["add", "b.ts"]);
    ok(px(root, &["commit", "a.ts", "-m", "one file"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "first\n");
    assert_eq!(git(root, &["show", "HEAD:b.ts"]), "base b\n");
    assert!(git(root, &["diff", "--cached", "--name-only"]).contains("b.ts"));
    fs::write(root.join("a.ts"), "/*> next */\nnext\n").unwrap();
    ok(px(root, &["a.ts", "commit", "-m", "file first"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "next\n");
    script(&root.join(".git/hooks/pre-commit"), "#!/bin/sh\nexit 37\n");
    script(&root.join(".git/hooks/commit-msg"), "#!/bin/sh\nexit 38\n");
    fs::write(root.join("a.ts"), "//> bypass user hook\nfinal\n").unwrap();
    assert!(!px(root, &["commit", "-m", "blocked"]).status.success());
    ok(px(root, &["commit", "--no-verify", "-m", "all files"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "final\n");
    assert_eq!(git(root, &["show", "HEAD:b.ts"]), "other staged\n");
    assert_eq!(
        fs::read_to_string(root.join("a.ts")).unwrap(),
        "//> bypass user hook\nfinal\n"
    );
}

#[test]
fn staged_content_is_stripped_even_when_working_content_differs_and_mode_is_preserved() {
    let root = fixture();
    let root = root.path();
    ok(px(root, &["init"]));
    fs::write(root.join("a.ts"), "//> staged\nstaged bytes\n").unwrap();
    git(root, &["add", "a.ts"]);
    git(root, &["update-index", "--chmod=+x", "a.ts"]);
    fs::write(root.join("a.ts"), "//> unstaged\nworking bytes\n").unwrap();
    git(root, &["commit", "-qm", "partial stage"]);
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "staged bytes\n");
    assert!(git(root, &["ls-tree", "HEAD", "a.ts"]).starts_with("100755"));
    assert_eq!(
        fs::read_to_string(root.join("a.ts")).unwrap(),
        "//> unstaged\nworking bytes\n"
    );
}

#[test]
fn ai_hook_payload_creates_a_save_loop_and_deduplicates_repeated_edits() {
    let root = fixture();
    let root = root.path();
    fs::write(root.join("a.ts"), "base\n").unwrap();
    git(root, &["add", "a.ts"]);
    git(root, &["commit", "-qm", "base"]);
    ok(px(root, &["init"]));
    fs::write(root.join("a.ts"), "//> AI edit\nchanged\n").unwrap();
    let input =
        serde_json::json!({"tool_name":"Edit","tool_input":{"file_path":root.join("a.ts")}})
            .to_string();
    for _ in 0..2 {
        let mut child = command(root, env!("CARGO_BIN_EXE_paradox"))
            .args(["loop", "--hook", "claude"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        ok(child.wait_with_output().unwrap());
    }
    let s = store(root);
    let loops = s.loops("a.ts").unwrap();
    assert_eq!(loops.len(), 1);
    assert_eq!(loops[0].message, "AI edit");
    assert_eq!(loops[0].kind, "save");
}

#[test]
fn a_moved_program_does_not_block_git_commit_but_still_keeps_message_lines_out() {
    let temp = fixture();
    let root = temp.path();
    let programs = tempfile::tempdir().unwrap();
    let name = if cfg!(windows) {
        "paradox.exe"
    } else {
        "paradox"
    };
    let first = programs.path().join("first place").join(name);
    fs::create_dir(first.parent().unwrap()).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_paradox"), &first).unwrap();
    ok(command(root, first.to_str().unwrap())
        .arg("init")
        .output()
        .unwrap());
    let moved = programs.path().join("second place");
    fs::create_dir(&moved).unwrap();
    fs::rename(&first, moved.join(name)).unwrap();
    let commit = |on_path: bool, text: &str| {
        fs::write(root.join("a.ts"), text).unwrap();
        git(root, &["add", "a.ts"]);
        // Cargo can put its own build folder, with a paradox in it, on PATH.
        let path = std::env::var_os("PATH").unwrap();
        let others = std::env::split_paths(&path).filter(|folder| !folder.join(name).exists());
        let all = on_path.then(|| moved.clone()).into_iter().chain(others);
        let mut command = command(root, "git");
        command.env("PATH", std::env::join_paths(all).unwrap());
        command.args(["commit", "-qm", "test"]).output().unwrap()
    };
    let committed = || git(root, &["show", "HEAD:a.ts"]);

    let gone = commit(false, "plain change\nsecond\n-->\n");
    assert!(
        String::from_utf8_lossy(&gone.stderr).contains("saves are not being kept"),
        "{gone:?}"
    );
    ok(gone);
    assert_eq!(committed(), "plain change\nsecond\n-->\n");

    let blocked = commit(false, "//> private note\nbody\n");
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("Nothing was committed"));

    ok(commit(true, "//> private note\nbody\n"));
    assert_eq!(committed(), "body\n");

    // A note may also come after the lines that start a script.
    for text in [
        "#!/usr/bin/env php\n<?php\n//> private note\nbody\n",
        "#!/bin/sh\n//> private note\nbody\n",
    ] {
        let blocked = commit(false, text);
        assert!(!blocked.status.success(), "{text}");
    }
    // Also when only the note is new. Further down the line is ordinary content.
    ok(commit(false, "#!/usr/bin/env php\n<?php\nbody\n"));
    let blocked = commit(false, "#!/usr/bin/env php\n<?php\n//> private note\nbody\n");
    assert!(!blocked.status.success());
    let plain = "one\ntwo\n//> three\nbody\n";
    ok(commit(false, plain));
    assert_eq!(committed(), plain);
}

#[test]
fn saving_a_named_file_says_so_when_there_is_no_copy() {
    let root = fixture();
    let root = root.path();
    fs::write(root.join("new.ts"), "draft\n").unwrap();
    fs::write(root.join("picture.dat"), b"a\0b").unwrap();
    fs::write(root.join(".env"), "KEY=1\n").unwrap();
    git(root, &["add", "-f", "picture.dat", ".env"]);
    for (file, reason) in [
        ("new.ts", "paradox track new.ts"),
        ("picture.dat", "not a text file"),
        (".env", "passwords or keys"),
        ("nowhere.ts", "no such file"),
    ] {
        let output = px(root, &["loop", file]);
        // Editors call this too, so it never fails them.
        assert!(output.status.success());
        let text = String::from_utf8_lossy(&output.stderr);
        assert!(
            text.contains("was not saved") && text.contains(reason),
            "{text}"
        );
    }
    ok(px(root, &["track", "new.ts"]));
    let output = px(root, &["loop", "new.ts"]);
    assert!(output.stderr.is_empty(), "{output:?}");
}

/// What Claude Code does after an edit: it runs the command that stands in the
/// settings file in a shell and hands it a message about the edit.
#[test]
fn the_entry_for_claude_code_saves_each_edit_as_it_stands_there() {
    use paradox_core::blob::BlobStore;
    let root = fixture();
    let root = root.path();
    fs::create_dir(root.join("my folder")).unwrap();
    for file in ["a.ts", "my folder/b.ts"] {
        fs::write(root.join(file), "base\n").unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "base"]);
    ok(px(root, &["init"]));
    let settings: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join(".claude/settings.json")).unwrap()).unwrap();
    let entry = &settings["hooks"]["PostToolUse"][0];
    let tools: Vec<_> = entry["matcher"].as_str().unwrap().split('|').collect();
    assert_eq!(tools, ["Edit", "Write", "MultiEdit"]);
    let call = entry["hooks"][0]["command"].as_str().unwrap();
    let program = Path::new(env!("CARGO_BIN_EXE_paradox")).parent().unwrap();
    let mut path = vec![program.to_path_buf()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let path = std::env::join_paths(path).unwrap();
    // On Windows Claude Code runs its hooks in the shell that comes with Git.
    let shell = if cfg!(windows) {
        r"C:\Program Files\Git\bin\bash.exe"
    } else {
        "sh"
    };
    for (number, (tool, file)) in [
        ("Edit", "a.ts"),
        ("Write", "my folder/b.ts"),
        ("MultiEdit", "a.ts"),
    ]
    .into_iter()
    .enumerate()
    {
        let full = root.join(file);
        let text = format!("{tool} {number}\n");
        fs::write(&full, &text).unwrap();
        let input = match tool {
            "Write" => serde_json::json!({"file_path": full, "content": text}),
            "Edit" => {
                serde_json::json!({"file_path": full, "old_string": "base", "new_string": text, "replace_all": false})
            }
            _ => {
                serde_json::json!({"file_path": full, "edits": [{"old_string": "x", "new_string": text}]})
            }
        };
        let message = serde_json::json!({
            "session_id": "00000000-0000-0000-0000-000000000000", "transcript_path": root.join("none.jsonl"),
            "cwd": root, "permission_mode": "default", "hook_event_name": "PostToolUse", "tool_name": tool,
            "tool_input": input, "tool_response": {"filePath": full, "success": true}, "tool_use_id": "toolu_0"
        });
        let mut child = command(root, shell)
            .args(["-c", call])
            .env("PATH", &path)
            .env("CLAUDE_PROJECT_DIR", root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(message.to_string().as_bytes())
            .unwrap();
        // Claude Code would take words on the output for an answer to it.
        assert_eq!(ok(child.wait_with_output().unwrap()), "");
        let store = store(root);
        let newest = &store.loops(file).unwrap()[0];
        assert_eq!(store.blobs.get(&newest.blob_hash).unwrap(), text.as_bytes());
    }
}
