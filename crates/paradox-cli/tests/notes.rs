//! Ways a private note could get into a commit. It cannot be taken back after a push.
use std::fs;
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
        .env("GIT_EDITOR", "true")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .stdin(Stdio::null());
    c
}
fn run(root: &Path, binary: &str, args: &[&str]) -> Output {
    command(root, binary).args(args).output().unwrap()
}
fn px(root: &Path, args: &[&str]) -> Output {
    run(root, env!("CARGO_BIN_EXE_paradox"), args)
}
fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
fn git(root: &Path, args: &[&str]) -> String {
    let output = run(root, "git", args);
    assert!(output.status.success(), "{args:?}\n{}", said(&output));
    String::from_utf8_lossy(&output.stdout).into_owned()
}
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    git(root, &["init", "-q", "--initial-branch=main"]);
    git(root, &["config", "core.autocrlf", "false"]);
    fs::write(root.join("first.txt"), "first\n").unwrap();
    for (name, text) in files {
        fs::write(root.join(name), text).unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "start"]);
    let init = px(root, &["init"]);
    assert!(init.status.success(), "{}", said(&init));
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "set up"]);
    folder
}
/// Commit with plain Git and with Paradox: both must give the same.
fn both(files: &[(&str, &str, &str)]) -> Vec<String> {
    ["git", env!("CARGO_BIN_EXE_paradox")]
        .iter()
        .map(|program| {
            let folder = project(&[]);
            let root = folder.path();
            for (name, text, _) in files {
                fs::write(root.join(name), text).unwrap();
            }
            git(root, &["add", "-A"]);
            let output = run(root, program, &["commit", "-qm", "next"]);
            assert!(output.status.success(), "{}", said(&output));
            for (name, text, expected) in files {
                assert_eq!(
                    git(root, &["show", &format!("HEAD:{name}")]),
                    *expected,
                    "{program} {name}"
                );
                assert_eq!(
                    git(root, &["show", &format!(":{name}")]),
                    *expected,
                    "{program} {name}"
                );
                assert_eq!(fs::read(root.join(name)).unwrap(), text.as_bytes());
            }
            said(&output)
        })
        .collect()
}

#[test]
fn every_note_at_the_top_is_left_out() {
    for said in both(&[
        ("a.ts", "//> new\n\n  \n//> SECRET\ncode\n", "\n  \ncode\n"),
        (
            "b.sh",
            "#> new\n#!/bin/sh\n#> SECRET\necho\n",
            "#!/bin/sh\necho\n",
        ),
        ("c.ts", "//> new\n  //> SECRET\ncode\n", "code\n"),
        ("d.ts", "//> new\n//>\n//> SECRET\ncode\n", "//>\ncode\n"),
        (
            "e.ts",
            "//> new\n/*> n */ const a = 1;\n",
            "/*> n */ const a = 1;\n",
        ),
        (
            "n.ts",
            "//> new\n/*> a\nb */\ncode\n",
            "/*> a\nb */\ncode\n",
        ),
        (
            "o.rs",
            "//> new\n// > The server MUST close.\n",
            "// > The server MUST close.\n",
        ),
        (
            "f.ts",
            "//> using SECRET instead of the old key\ncode\n",
            "code\n",
        ),
        (
            "g.php",
            "\u{feff}<?php\n//> SECRET\necho 1;\n",
            "\u{feff}<?php\necho 1;\n",
        ),
        (
            "h.php",
            "<?PHP declare(strict_types=1);\n//> SECRET\necho 1;\n",
            "<?PHP declare(strict_types=1);\necho 1;\n",
        ),
        (
            "i.php",
            "#!/usr/bin/php\n<?php \n//> SECRET\necho 1;\n",
            "#!/usr/bin/php\n<?php \necho 1;\n",
        ),
        (
            "j.ts",
            "//> new\r\n\r\n//> SECRET\r\ncode\r\n",
            "\r\ncode\r\n",
        ),
        (
            "k.md",
            "<!--> new -->\n\n<!--> SECRET -->\n# Title\n",
            "\n# Title\n",
        ),
        (
            "l.scala",
            "//> using scala 3\nobject A\n",
            "//> using scala 3\nobject A\n",
        ),
        ("m.ts", "//> new\ncode\n\n// real\n", "code\n\n// real\n"),
    ]) {
        assert!(said.contains("a.ts (2 lines)"), "{said}");
        // Code stays whole, so these two are only named.
        assert_eq!(said.matches("was committed too").count(), 2, "{said}");
        assert!(said.contains("line 1 of e.ts") && said.contains("line 1 of n.ts"));
    }
}

#[test]
fn many_notes_and_very_long_ones_do_not_slip_through() {
    let many = format!("{}code\n", "//> SECRET\n".repeat(500));
    both(&[("a.ts", &many, "code\n")]);
    for text in [
        format!("//> new\n//> {}\ncode\n", "SECRET ".repeat(12_000)),
        format!("\u{feff}//> {}\ncode\n", "SECRET ".repeat(12_000)),
    ] {
        let folder = project(&[]);
        let root = folder.path();
        fs::write(root.join("a.ts"), text).unwrap();
        git(root, &["add", "-A"]);
        for program in ["git", env!("CARGO_BIN_EXE_paradox")] {
            let output = run(root, program, &["commit", "-qm", "next"]);
            assert!(!output.status.success());
            assert!(
                said(&output).contains("exceeds 64 KiB"),
                "{}",
                said(&output)
            );
        }
    }
}

#[test]
fn what_looks_like_a_note_and_was_committed_is_named() {
    for said in both(&[
        ("a.ts", "\n//> SECRET a\n", "\n//> SECRET a\n"),
        (
            "b.js",
            "\"use strict\"\n//>SECRET b\n",
            "\"use strict\"\n//>SECRET b\n",
        ),
        ("c.py", "//> SECRET c\n", "//> SECRET c\n"),
        ("d.csv", "#> SECRET d\n", "#> SECRET d\n"),
    ]) {
        for name in ["a.ts", "b.js", "c.py", "d.csv"] {
            assert!(said.contains(name), "{name}: {said}");
        }
        assert_eq!(said.matches("was committed too").count(), 4, "{said}");
        assert_eq!(
            said.matches("commit --amend --no-edit").count(),
            1,
            "{said}"
        );
    }
    // The check after the commit also runs when the one before was skipped.
    let folder = project(&[]);
    let root = folder.path();
    fs::write(root.join("a.ts"), "//> SECRET\ncode\n").unwrap();
    git(root, &["add", "-A"]);
    let output = run(root, "git", &["commit", "-qnm", "next"]);
    assert!(
        said(&output).contains("line 1 of a.ts"),
        "{}",
        said(&output)
    );
    // Nothing new, so nothing to say; and it can be taken back as it says.
    fs::write(root.join("b.ts"), "b\n").unwrap();
    git(root, &["add", "b.ts"]);
    let output = run(root, "git", &["commit", "-qm", "other"]);
    assert_eq!(said(&output), "");
}

#[test]
fn wide_text_is_looked_at_too() {
    let folder = project(&[]);
    let root = folder.path();
    let wide: Vec<u8> = "\u{feff}//> SECRET\r\ncode\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    fs::write(root.join("a.ps1"), wide).unwrap();
    let output = px(root, &["commit", "-qm", "next"]);
    assert!(said(&output).contains("a.ps1"), "{}", said(&output));
}

#[test]
fn real_content_that_looks_like_a_note_stays() {
    let folder = project(&[
        ("out.R", "#> [1] 3\n#> [1] 4\nx\n"),
        ("moved.R", "#> [1] 9\nx\n"),
        ("b.sql", "--> statement-breakpoint\nselect 1;\n"),
    ]);
    let root = folder.path();
    // The first version in Git was made before `init`, so the lines are there.
    fs::write(root.join("out.R"), "#> my SECRET\n#> [1] 3\n#> [1] 5\ny\n").unwrap();
    fs::write(root.join("b.sql"), "--> statement-breakpoint\nselect 2;\n").unwrap();
    git(root, &["mv", "moved.R", "new.R"]);
    git(root, &["commit", "-qam", "next"]);
    assert_eq!(
        git(root, &["show", "HEAD:out.R"]),
        "#> [1] 3\n#> [1] 5\ny\n"
    );
    assert_eq!(git(root, &["show", "HEAD:new.R"]), "#> [1] 9\nx\n");
    assert_eq!(
        git(root, &["show", "HEAD:b.sql"]),
        "--> statement-breakpoint\nselect 2;\n"
    );

    // A colleague's file that comes in with a merge.
    git(root, &["switch", "-qc", "theirs"]);
    fs::write(root.join("their.R"), "#> [1] 3\nx\n").unwrap();
    fs::write(root.join("first.txt"), "theirs\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qnm", "theirs"]);
    git(root, &["switch", "-q", "main"]);
    fs::write(root.join("first.txt"), "ours\n").unwrap();
    git(root, &["commit", "-qam", "ours"]);
    assert!(
        !run(root, "git", &["merge", "-q", "theirs"])
            .status
            .success()
    );
    fs::write(root.join("first.txt"), "//> SECRET\nboth\n").unwrap();
    git(root, &["add", "first.txt"]);
    git(root, &["commit", "-qm", "merged"]);
    assert_eq!(git(root, &["show", "HEAD:their.R"]), "#> [1] 3\nx\n");
    assert_eq!(git(root, &["show", "HEAD:first.txt"]), "both\n");
}

#[test]
fn a_replaced_hook_is_noticed() {
    let folder = project(&[]);
    let root = folder.path();
    assert!(!said(&px(root, &["loop"])).contains("private notes"));
    fs::create_dir(root.join(".husky")).unwrap();
    fs::write(root.join(".husky/pre-commit"), "#!/bin/sh\n").unwrap();
    git(root, &["config", "core.hooksPath", ".husky"]);
    assert!(said(&px(root, &["loop"])).contains("does not leave private notes out"));
    git(root, &["config", "--unset", "core.hooksPath"]);
    assert!(!said(&px(root, &["loop"])).contains("private notes"));
}

#[test]
fn going_on_after_a_conflict_stops_before_a_note_is_committed() {
    let folder = project(&[("a.ts", "base\n")]);
    let root = folder.path();
    git(root, &["switch", "-qc", "topic"]);
    fs::write(root.join("a.ts"), "topic\n").unwrap();
    git(root, &["commit", "-qam", "topic"]);
    git(root, &["format-patch", "-1", "-q", "-o", ".git/out"]);
    git(root, &["switch", "-q", "main"]);
    fs::write(root.join("a.ts"), "main\n").unwrap();
    git(root, &["commit", "-qam", "main"]);
    let patch = fs::read_dir(root.join(".git/out"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let am = run(root, "git", &["am", "-q", "-3", patch.to_str().unwrap()]);
    assert!(!am.status.success());
    fs::write(root.join("a.ts"), "//> SECRET\nboth\n").unwrap();
    git(root, &["add", "a.ts"]);
    for option in ["--continue", "--cont", "--resolved", "-r"] {
        let output = px(root, &["am", option]);
        assert!(!output.status.success());
        assert!(said(&output).contains("private note is staged in a.ts"));
    }
    git(root, &["am", "--abort"]);

    git(root, &["switch", "-q", "topic"]);
    assert!(!run(root, "git", &["rebase", "-q", "main"]).status.success());
    fs::write(root.join("a.ts"), "//> SECRET\nboth\n").unwrap();
    git(root, &["add", "a.ts"]);
    let output = px(root, &["rebase", "--cont"]);
    assert!(said(&output).contains("the rebase was not continued"));
    git(root, &["rebase", "--abort"]);
}

#[cfg(unix)]
#[test]
fn a_folder_that_paradox_cannot_read_stops_the_commit() {
    let folder = project(&[("a.ts", "base\n")]);
    let root = folder.path();
    let odd = root.join("line\nbreak");
    git(
        root,
        &["worktree", "add", "-qb", "odd", odd.to_str().unwrap()],
    );
    fs::write(odd.join("a.ts"), "//> SECRET\ncode\n").unwrap();
    let output = run(&odd, "git", &["commit", "-qam", "next"]);
    assert!(!output.status.success(), "{}", said(&output));
    assert!(said(&output).contains("--no-verify"), "{}", said(&output));
}

#[test]
fn usual_lines_of_other_programs_are_neither_removed_nor_named() {
    for said in both(&[
        (
            "a.sql",
            "--> statement-breakpoint\nselect 1;\n--> statement-breakpoint\n",
            "--> statement-breakpoint\nselect 1;\n--> statement-breakpoint\n",
        ),
        (
            "b.R",
            "#> [1] 3\nx\n#> Attaching package\n",
            "#> [1] 3\nx\n#> Attaching package\n",
        ),
        (
            "c.m",
            "%> @file c.m\n%> @brief text\n",
            "%> @file c.m\n%> @brief text\n",
        ),
        (
            "d.rs",
            "// > The server MUST close.\nfn a() {}\n",
            "// > The server MUST close.\nfn a() {}\n",
        ),
        (
            "e.md",
            "# Title\n#> apt install x\n",
            "# Title\n#> apt install x\n",
        ),
        ("f.lua", "print(1)\n--> result\n", "print(1)\n--> result\n"),
    ]) {
        assert_eq!(said, "");
    }
}

#[test]
fn the_way_to_take_a_note_back_works_from_a_folder() {
    let folder = project(&[]);
    let root = folder.path();
    fs::create_dir_all(root.join("sub/sub")).unwrap();
    for name in ["sub/a.py", "sub/sub/a.py", "-d.py"] {
        fs::write(root.join(name), "//> SECRET\nx\n").unwrap();
    }
    git(root, &["add", "-A"]);
    for (program, kept) in [("git", "x\n"), (env!("CARGO_BIN_EXE_paradox"), "y\n")] {
        let sub = root.join("sub");
        let output = run(&sub, program, &["commit", "--allow-empty", "-qm", "next"]);
        let text = said(&output);
        let line = text
            .lines()
            .find(|line| line.contains("--amend --no-edit"))
            .unwrap_or_else(|| panic!("{text}"));
        for name in ["sub/a.py", "sub/sub/a.py", "-d.py"] {
            fs::write(root.join(name), kept).unwrap();
        }
        let args: Vec<_> = line
            .split_whitespace()
            .skip(1)
            .map(|word| word.trim_matches('\''))
            .collect();
        let output = px(&sub, &args);
        assert!(output.status.success(), "{args:?} {}", said(&output));
        assert_eq!(said(&output), "");
        for name in ["sub/a.py", "sub/sub/a.py", "-d.py"] {
            assert_eq!(git(root, &["show", &format!("HEAD:{name}")]), kept);
            fs::write(root.join(name), "//> SECRET\ny\n").unwrap();
        }
        git(root, &["add", "-A"]);
    }
}

#[test]
fn what_was_staged_counts_and_merges_are_looked_at() {
    let folder = project(&[("a.ts", "base\n")]);
    let root = folder.path();
    fs::write(root.join("a.ts"), "x\n//> SECRET\n").unwrap();
    git(root, &["add", "a.ts"]);
    fs::write(root.join("a.ts"), "x\n").unwrap();
    let output = run(root, "git", &["commit", "-qm", "staged"]);
    assert!(
        said(&output).contains("line 2 of a.ts"),
        "{}",
        said(&output)
    );

    git(root, &["restore", "a.ts"]);
    git(root, &["switch", "-qc", "theirs", "HEAD~1"]);
    fs::write(root.join("a.ts"), "theirs\n//> colleague\n").unwrap();
    git(root, &["commit", "-qnam", "theirs"]);
    git(root, &["switch", "-q", "main"]);
    assert!(
        !run(root, "git", &["merge", "-q", "theirs"])
            .status
            .success()
    );
    fs::write(root.join("a.ts"), "both\n//> colleague\n//> SECRET two\n").unwrap();
    git(root, &["add", "a.ts"]);
    let output = run(root, "git", &["commit", "-qm", "merged"]);
    assert!(said(&output).contains("SECRET two"), "{}", said(&output));
    assert!(!said(&output).contains("colleague"), "{}", said(&output));
}

#[test]
fn a_note_below_a_line_that_stays_is_named() {
    let old = [
        ("a.ts", "#> old\nx\n", "#> old\n#> SECRET\nx\n"),
        ("b.lua", "--> old\nx\n", "--> old\n--> SECRET\nx\n"),
        ("c.css", "/*> old */\nx\n", "/*> old */\n/*>SECRET*/\nx\n"),
        ("d.R", "#> [1] 3\nx\n", "#> [1] 3\n\n#> SECRET\nx\n"),
        ("e.R", "#> old\nx\n", "#> new\n#> old\n#> SECRET\nx\n"),
    ];
    for (name, before, after) in old {
        let folder = project(&[(name, before)]);
        let root = folder.path();
        fs::write(root.join(name), after).unwrap();
        let output = run(root, "git", &["commit", "-qam", "next"]);
        assert!(
            said(&output).contains("SECRET"),
            "{name}: {}",
            said(&output)
        );
    }
    both(&[("a.py", "#> [1] SECRET\nx\n", "x\n")]);
}

#[test]
fn renaming_many_files_keeps_their_first_lines() {
    let folder = project(&[]);
    let root = folder.path();
    fs::create_dir(root.join("old")).unwrap();
    for number in 0..130 {
        fs::write(
            root.join(format!("old/{number}.ts")),
            format!("//> real {number}\ncode\n"),
        )
        .unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qnm", "real"]);
    git(root, &["mv", "old", "new"]);
    let output = run(root, "git", &["commit", "-qm", "moved"]);
    assert_eq!(said(&output), "");
    for number in 0..130 {
        assert_eq!(
            git(root, &["show", &format!("HEAD:new/{number}.ts")]),
            format!("//> real {number}\ncode\n")
        );
    }
}

#[cfg(unix)]
#[test]
fn the_way_back_does_not_take_other_files_along() {
    for program in ["git", env!("CARGO_BIN_EXE_paradox")] {
        let folder = project(&[("d.tsx", "base\n")]);
        let root = folder.path();
        for name in ["[id].tsx", ":c.tsx"] {
            fs::write(root.join(name), "x\n//> SECRET\n").unwrap();
        }
        git(root, &["add", "-A"]);
        let text = said(&run(root, program, &["commit", "-qm", "next"]));
        let line = text
            .lines()
            .find(|line| line.contains("--amend --no-edit"))
            .unwrap_or_else(|| panic!("{text}"));
        for name in ["[id].tsx", ":c.tsx"] {
            fs::write(root.join(name), "x\n").unwrap();
        }
        fs::write(root.join("d.tsx"), "not yet\n").unwrap();
        let args: Vec<_> = line
            .split_whitespace()
            .skip(1)
            .map(|word| word.trim_matches('\''))
            .collect();
        let output = px(root, &args);
        assert!(output.status.success(), "{args:?} {}", said(&output));
        assert_eq!(git(root, &["show", "HEAD:[id].tsx"]), "x\n");
        assert_eq!(git(root, &["show", "HEAD::c.tsx"]), "x\n");
        assert_eq!(git(root, &["show", "HEAD:d.tsx"]), "base\n");
    }
}
