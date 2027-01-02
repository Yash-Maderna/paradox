//! Ways a save could go missing without a word.
use paradox_core::{repo::Repo, store::LoopStore};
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

fn open(root: &Path) -> Repo {
    Repo::discover(&["-C".into(), root.as_os_str().to_owned()]).unwrap()
}
fn text(root: &Path, file: &str) -> String {
    use paradox_core::blob::BlobStore;
    let store = store(root);
    let newest = store.loops(file).unwrap().into_iter().next().unwrap();
    String::from_utf8(store.blobs.get(&newest.blob_hash).unwrap()).unwrap()
}

#[test]
fn a_save_in_another_worktree_survives_a_commit() {
    let home = started(&[]);
    let (main, side) = (home.path().join("main"), home.path().join("side"));
    fs::create_dir(&main).unwrap();
    git(&main, &["init", "-q", "--initial-branch=main"]);
    fs::write(main.join("both.ts"), "base\n").unwrap();
    git(&main, &["add", "-A"]);
    git(&main, &["commit", "-qm", "start"]);
    git(&main, &["worktree", "add", "-q", "../side"]);
    ok(px(&main, &["init"]));
    for (here, there, name) in [(&main, &side, "side.ts"), (&side, &main, "main.ts")] {
        fs::write(there.join(name), "base\n").unwrap();
        git(there, &["add", name]);
        fs::write(there.join(name), "precious\n").unwrap();
        // What a save does that finds the store busy with the commit.
        paradox_core::pending::enqueue(&open(there), &[there.join(name)]).unwrap();
        fs::write(here.join("both.ts"), format!("for {name}\n")).unwrap();
        git(here, &["add", "both.ts"]);
        git(here, &["commit", "-qm", "busy"]);
        assert_eq!(text(there, name), "precious\n");
    }
}

#[cfg(unix)]
#[test]
fn a_save_that_failed_is_told_and_tried_again() {
    use std::os::unix::fs::PermissionsExt;
    let root = started(&[("a.ts", "base\n"), ("b.ts", "base\n")]);
    let root = root.path();
    ok(px(root, &["loop"]));
    let file = root.join("a.ts");
    fs::write(&file, "precious\n").unwrap();
    let rights = |mode| fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    rights(0o000);
    if fs::read(&file).is_ok() {
        return; // The system's own user may read everything.
    }
    assert!(errors(&px(root, &["loop"])).contains("a.ts was not saved: "));
    let folder = errors(&px(root, &["loop", "."]));
    assert!(folder.contains("a.ts was not saved: "), "{folder}");
    paradox_core::pending::enqueue(&open(root), std::slice::from_ref(&file)).unwrap();
    ok(px(root, &["loop", "b.ts"]));
    rights(0o644);
    assert!(store(root).loops("a.ts").unwrap().is_empty());
    assert_eq!(text(root, "a.ts"), "precious\n");
}

#[test]
fn contents_outlive_a_lost_list() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    fs::write(root.join("a.ts"), "precious\n").unwrap();
    ok(px(root, &["loop", "a.ts"]));
    let folder = root.join(".git/paradox");
    for name in ["index.sqlite3", "index.sqlite3-wal", "index.sqlite3-shm"] {
        let _ = fs::remove_file(folder.join(name));
    }
    fs::write(root.join("a.ts"), "later\n").unwrap();
    let said = errors(&px(root, &["loop", "a.ts"]));
    assert!(said.contains("the old contents are kept in"), "{said}");
    ok(px(root, &["loop", "--gc"]));
    let kept = fs::read_dir(&folder)
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("blobs-kept-")
        })
        .unwrap();
    let hash = blake3_of(b"precious\n");
    assert!(kept.path().join(&hash[..2]).join(&hash[2..]).is_file());
    assert_eq!(text(root, "a.ts"), "later\n");
}
fn blake3_of(bytes: &[u8]) -> String {
    let root = started(&[("x.ts", "base\n")]);
    fs::write(root.path().join("x.ts"), bytes).unwrap();
    let mut store = store(root.path());
    store.capture(&["x.ts".into()]).unwrap();
    store.loops("x.ts").unwrap()[0].blob_hash.clone()
}

#[test]
fn a_full_store_keeps_the_last_text_of_a_deleted_file() {
    let root = started(&[("gone.ts", "base\n"), ("busy.ts", "base\n")]);
    let root = root.path();
    let mut store = store(root);
    fs::write(root.join("gone.ts"), "precious\n").unwrap();
    store.capture(&["gone.ts".into()]).unwrap();
    fs::remove_file(root.join("gone.ts")).unwrap();
    store.capture(&["gone.ts".into()]).unwrap();
    for number in 0..40 {
        fs::write(root.join("busy.ts"), format!("text {number}\n")).unwrap();
        store.capture(&["busy.ts".into()]).unwrap();
    }
    store.config.store_cap_bytes = 200_000;
    store.gc().unwrap();
    assert!(store.loops("busy.ts").unwrap().len() < 40);
    let gone = store.loops("gone.ts").unwrap();
    assert!(gone.iter().any(|copy| !copy.deleted), "{}", gone.len());
}

#[test]
fn changes_hidden_from_git_are_saved() {
    let root = started(&[("a.ts", "base\n"), ("b.ts", "base\n")]);
    let root = root.path();
    ok(px(root, &["loop"]));
    git(root, &["update-index", "--assume-unchanged", "a.ts"]);
    git(root, &["update-index", "--skip-worktree", "b.ts"]);
    fs::write(root.join("a.ts"), "precious\n").unwrap();
    fs::write(root.join("b.ts"), "dear\n").unwrap();
    ok(px(root, &["loop"]));
    assert_eq!(text(root, "a.ts"), "precious\n");
    assert_eq!(text(root, "b.ts"), "dear\n");
}

#[test]
fn a_file_of_an_inner_project_is_explained() {
    let root = started(&[]);
    let inner = root.path().join("mod");
    fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q", "--initial-branch=main"]);
    fs::write(inner.join("a.ts"), "base\n").unwrap();
    git(&inner, &["add", "-A"]);
    git(&inner, &["commit", "-qm", "start"]);
    git(root.path(), &["add", "mod"]);
    fs::write(inner.join("a.ts"), "precious\n").unwrap();
    let said = errors(&px(root.path(), &["loop", "mod/a.ts"]));
    assert!(said.contains("belongs to the project inside mod"), "{said}");
}

#[test]
fn a_save_within_the_same_rough_second_is_seen() {
    let root = started(&[("a.ts", "base\n")]);
    let file = root.path().join("a.ts");
    let now = std::time::UNIX_EPOCH
        + std::time::Duration::from_secs(std::time::UNIX_EPOCH.elapsed().unwrap().as_secs());
    for body in ["one\n", "two\n"] {
        fs::write(&file, body).unwrap();
        let open = fs::OpenOptions::new().write(true).open(&file).unwrap();
        open.set_modified(now).unwrap();
        drop(open);
        ok(px(root.path(), &["loop", "a.ts"]));
        assert_eq!(text(root.path(), "a.ts"), body);
    }
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn another_spelling_of_the_same_file_is_known() {
    let root = started(&[("Foo.ts", "base\n")]);
    let root = root.path();
    fs::rename(root.join("Foo.ts"), root.join("foo.ts")).unwrap();
    fs::write(root.join("foo.ts"), "precious\n").unwrap();
    ok(px(root, &["loop", "foo.ts"]));
    assert_eq!(text(root, "Foo.ts"), "precious\n");
    fs::write(root.join("foo.ts"), "worse\n").unwrap();
    ok(px(root, &["rewind", "foo.ts", "1"]));
    assert_eq!(
        fs::read_to_string(root.join("foo.ts")).unwrap(),
        "precious\n"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn accents_written_in_two_ways_are_one_file() {
    let (whole, parts) = ("caf\u{e9}.ts", "cafe\u{301}.ts");
    let root = started(&[(whole, "base\n")]);
    let root = root.path();
    git(root, &["config", "core.precomposeunicode", "true"]);
    fs::rename(root.join(whole), root.join("between.ts")).unwrap();
    fs::rename(root.join("between.ts"), root.join(parts)).unwrap();
    fs::write(root.join(parts), "precious\n").unwrap();
    ok(px(root, &["loop", parts]));
    assert_eq!(text(root, whole), "precious\n");
    fs::write(root.join(parts), "worse\n").unwrap();
    ok(px(root, &["rewind", parts, "1"]));
    assert_eq!(fs::read_to_string(root.join(parts)).unwrap(), "precious\n");
}

#[cfg(windows)]
#[test]
fn a_long_folder_path_still_keeps_copies() {
    let home = tempfile::tempdir().unwrap();
    let mut root = home.path().to_path_buf();
    while root.as_os_str().len() < 175 {
        root.push("a-long-folder-name");
    }
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "--initial-branch=main"]);
    fs::write(root.join("a.ts"), "base\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "start"]);
    fs::write(root.join("a.ts"), "precious\n").unwrap();
    ok(px(&root, &["loop", "a.ts"]));
    assert_eq!(text(&root, "a.ts"), "precious\n");
    fs::write(root.join("a.ts"), "worse\n").unwrap();
    ok(px(&root, &["rewind", "a.ts", "1"]));
    assert_eq!(fs::read_to_string(root.join("a.ts")).unwrap(), "precious\n");
}

#[test]
fn a_waiting_save_survives_a_commit_of_other_files() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    ok(px(root, &["init"]));
    fs::write(root.join("new.ts"), "base\n").unwrap();
    git(root, &["add", "new.ts"]);
    fs::write(root.join("new.ts"), "precious\n").unwrap();
    paradox_core::pending::enqueue(&open(root), &[root.join("new.ts")]).unwrap();
    fs::write(root.join("a.ts"), "done\n").unwrap();
    git(root, &["commit", "-qm", "only one", "--", "a.ts"]);
    assert_eq!(text(root, "new.ts"), "precious\n");
}

#[test]
fn naming_a_folder_copies_only_what_changed() {
    let root = started(&[]);
    let root = root.path();
    fs::create_dir(root.join("src")).unwrap();
    for name in ["src/a.ts", "src/b.ts"] {
        fs::write(root.join(name), "base\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "more"]);
    ok(px(root, &["loop"]));
    fs::write(root.join("src/a.ts"), "changed\n").unwrap();
    ok(px(root, &["loop", "src"]));
    assert_eq!(store(root).loops("src/a.ts").unwrap().len(), 1);
    assert!(store(root).loops("src/b.ts").unwrap().is_empty());
}

#[test]
fn what_is_never_saved_is_named() {
    let root = started(&[
        ("big.sql", "1\n"),
        ("picture.bin", "1\n"),
        (".env", "a=1\n"),
        ("quiet.bin", "\0\n"),
    ]);
    let root = root.path();
    let inner = root.join("mod");
    fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q", "--initial-branch=main"]);
    fs::write(inner.join("a.ts"), "base\n").unwrap();
    git(&inner, &["add", "-A"]);
    git(&inner, &["commit", "-qm", "start"]);
    git(root, &["add", "mod"]);
    git(root, &["commit", "-qm", "inner"]);
    fs::write(root.join("big.sql"), "x\n".repeat(1_200_000)).unwrap();
    fs::write(root.join("picture.bin"), "a\0b").unwrap();
    fs::write(root.join(".env"), "a=2\n").unwrap();
    for args in [&["loop"][..], &["loop", "."]] {
        let said = errors(&px(root, args));
        for line in [
            "larger than 2048 KB: big.sql",
            "not text: picture.bin",
            "passwords or keys: .env",
            "inside another project; run Paradox in there: mod",
        ] {
            assert!(said.contains(line), "{line}\n{said}");
        }
        assert!(!said.contains("quiet.bin"), "{said}");
    }
    ok(px(&inner, &["loop"]));
    assert!(!errors(&px(root, &["loop"])).contains("mod"));
}

#[test]
fn changes_that_a_filter_takes_out_are_saved() {
    let root = started(&[(".gitattributes", "*.nb filter=noise\n")]);
    let root = root.path();
    git(root, &["config", "filter.noise.clean", "sed /^#out/d"]);
    fs::write(root.join("a.nb"), "base\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "notebook"]);
    ok(px(root, &["loop"]));
    fs::write(root.join("a.nb"), "base\n#out precious\n").unwrap();
    ok(px(root, &["loop"]));
    assert_eq!(text(root, "a.nb"), "base\n#out precious\n");
}

#[test]
fn a_commit_without_copies_says_so() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    ok(px(root, &["loop"]));
    fs::write(
        root.join(".git/paradox/index.sqlite3"),
        "broken".repeat(900),
    )
    .unwrap();
    fs::write(root.join("a.ts"), "next\n").unwrap();
    let done = px(root, &["commit", "-m", "next"]);
    assert!(
        errors(&done).contains("no copies could be kept"),
        "{}",
        errors(&done)
    );
    ok(done);
}

#[test]
fn many_changed_files_are_all_kept_by_one_look() {
    let root = started(&[]);
    let root = root.path();
    for number in 0..600 {
        fs::write(root.join(format!("{number}.ts")), "base\n").unwrap();
    }
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "many"]);
    ok(px(root, &["loop"]));
    for number in 0..600 {
        fs::write(root.join(format!("{number}.ts")), format!("new {number}\n")).unwrap();
    }
    let start = std::time::Instant::now();
    ok(px(root, &["loop"]));
    println!("600 changed files: {:?}", start.elapsed());
    for number in [0, 1, 299, 599] {
        let name = format!("{number}.ts");
        assert_eq!(text(root, &name), format!("new {number}\n"));
    }
}

#[test]
fn an_empty_list_says_why_and_a_deletion_is_called_so() {
    let root = started(&[("a.ts", "base\n")]);
    let root = root.path();
    fs::write(root.join("new.ts"), "text\n").unwrap();
    assert!(errors(&px(root, &["loops", "new.ts"])).contains("paradox track new.ts"));
    assert_eq!(errors(&px(root, &["loops", "a.ts"])), "");
    assert!(errors(&px(root, &["rewind", "b.ts", "1"])).contains("there is no file"));
    assert!(errors(&px(root, &["watch", "--status"])).contains("watch --background"));
}

#[test]
fn all_notes_at_the_top_stay_private() {
    let root = started(&[
        ("a.ts", "base\n"),
        ("b.py", "#!/bin/python\nbase\n"),
        ("c.ts", "base\n"),
    ]);
    let root = root.path();
    fs::write(
        root.join("a.ts"),
        "//> new\n//> older\r\n//> oldest\nnext\n//> text\n",
    )
    .unwrap();
    fs::write(root.join("b.py"), "#!/bin/python\n#> new\n#> older\nnext\n").unwrap();
    fs::write(root.join("c.ts"), "//> new\n//> older").unwrap();
    ok(px(root, &["commit", "-m", "next"]));
    assert_eq!(git(root, &["show", "HEAD:a.ts"]), "next\n//> text\n");
    assert_eq!(git(root, &["show", "HEAD:b.py"]), "#!/bin/python\nnext\n");
    assert_eq!(git(root, &["show", "HEAD:c.ts"]), "");
    assert!(
        fs::read_to_string(root.join("a.ts"))
            .unwrap()
            .starts_with("//> new\n//> older")
    );
}
