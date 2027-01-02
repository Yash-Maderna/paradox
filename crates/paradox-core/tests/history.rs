use paradox_core::blob::BlobStore;
use paradox_core::history::RewindPlan;
use paradox_core::repo::Repo;
use paradox_core::store::{LoopStore, now};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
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

fn save(store: &mut LoopStore, file: &str, bytes: &[u8]) -> i64 {
    fs::write(store.repo.root.join(file), bytes).unwrap();
    assert_eq!(store.capture(&[PathBuf::from(file)]).unwrap().saved, 1);
    store.loops(file).unwrap()[0].id
}

#[test]
fn per_file_rewind_is_undoable_and_self_writes_do_not_create_loops() {
    let root = fixture();
    let mut store = open(root.path());
    let good = b"//> fix good\r\ngood\r\n";
    let bad = b"//> fix broken\r\nbroken\r\n";
    let first = save(&mut store, "a.ts", good);
    let second = save(&mut store, "a.ts", bad);
    store.pin_loop(first, true).unwrap();
    fs::write(root.path().join("b.ts"), b"other draft\n").unwrap();
    let old = store.resolve("a.ts", &first.to_string()).unwrap();
    let new = store.resolve("a.ts", &second.to_string()).unwrap();
    let diff = store.compare("a.ts", &old, &new).unwrap();
    assert!(diff.contains("-good") && diff.contains("+broken"), "{diff}");
    let safety = store
        .rewind_file(Path::new("a.ts"), &first.to_string())
        .unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), good);
    assert_eq!(
        fs::read(root.path().join("b.ts")).unwrap(),
        b"other draft\n"
    );
    let records = store.loops("a.ts").unwrap();
    let backup = records.iter().find(|record| record.id == safety).unwrap();
    assert_eq!(
        (backup.kind.as_str(), backup.message.as_str()),
        ("safety", "before rewind")
    );
    assert_eq!(store.blobs.get(&backup.blob_hash).unwrap(), bad);
    assert!(
        records
            .iter()
            .find(|record| record.id == first)
            .unwrap()
            .pinned
    );
    assert_eq!(store.capture(&[]).unwrap().saved, 0);
    drop(store);
    let mut store = open(root.path());
    assert_eq!(store.capture(&[]).unwrap().saved, 0);
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), bad);
    assert_eq!(
        fs::read(root.path().join("b.ts")).unwrap(),
        b"other draft\n"
    );
    assert_eq!(
        store
            .index
            .query_row("SELECT COUNT(*) FROM operation_pins", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn selectors_use_file_scoped_ids_times_messages_and_head() {
    let root = fixture();
    let mut store = open(root.path());
    let first = save(&mut store, "a.ts", b"//> fix first\nfirst\n");
    let second = save(&mut store, "a.ts", b"//> fix second\nsecond\n");
    let current = now().unwrap();
    store
        .index
        .execute(
            "UPDATE loops SET ts=?1 WHERE id=?2",
            [current - 1_200_000, first],
        )
        .unwrap();
    store
        .index
        .execute(
            "UPDATE loops SET ts=?1 WHERE id=?2",
            [current - 300_000, second],
        )
        .unwrap();
    assert_eq!(store.resolve("a.ts", "10m").unwrap().id, Some(first));
    assert_eq!(store.resolve("a.ts", "0s").unwrap().id, Some(second));
    let head = store.resolve("a.ts", "1h").unwrap();
    assert_eq!(store.version_bytes("a.ts", &head).unwrap(), b"base a\n");
    assert_eq!(store.resolve("a.ts", "fix first").unwrap().id, Some(first));
    assert!(store.resolve("a.ts", "fix").is_err());
    assert!(store.resolve("b.ts", &first.to_string()).is_err());
    assert!(store.resolve("a.ts", "9999999999999999999999h").is_err());
    assert!(store.resolve("a.ts", "").is_err());
    assert!(store.resolve("a.ts", "undo").is_err());
}

#[test]
fn tracking_is_explicit_ignored_paths_are_skipped_and_untrack_keeps_history() {
    let root = fixture();
    fs::create_dir_all(root.path().join("fresh/ignored")).unwrap();
    fs::write(root.path().join(".gitignore"), b"fresh/ignored/\n*.tmp\n").unwrap();
    for (path, bytes) in [
        ("fresh/one.ts", b"one\n".as_slice()),
        ("fresh/.env", b"secret\n"),
        ("fresh/no.tmp", b"ignored\n"),
        ("fresh/ignored/deep.ts", b"ignored\n"),
    ] {
        fs::write(root.path().join(path), bytes).unwrap();
    }
    let mut store = open(root.path());
    assert_eq!(store.capture(&[]).unwrap().saved, 0);
    assert!(!store.repo.tracked(&[]).unwrap().contains("fresh/one.ts"));
    assert_eq!(
        store.track_paths(&[PathBuf::from("fresh")], false).unwrap(),
        1
    );
    assert_eq!(store.capture(&[]).unwrap().saved, 1);
    assert_eq!(store.repo.extra_tracked().unwrap().len(), 1);
    assert!(store.loops("fresh/.env").unwrap().is_empty());
    assert_eq!(
        save(&mut store, "fresh/one.ts", b"changed\n"),
        store.loops("fresh/one.ts").unwrap()[0].id
    );
    assert_eq!(
        store.track_paths(&[PathBuf::from("fresh")], true).unwrap(),
        1
    );
    fs::write(root.path().join("fresh/one.ts"), b"untracked change\n").unwrap();
    assert_eq!(store.capture(&[]).unwrap().saved, 0);
    assert_eq!(store.loops("fresh/one.ts").unwrap().len(), 2);
    git(root.path(), &["add", "fresh/one.ts"]);
    assert_eq!(store.capture(&[]).unwrap().saved, 1);
    assert!(
        store
            .track_paths(&[PathBuf::from("../../escape")], false)
            .is_err()
    );
}

#[test]
fn tracking_the_root_registers_only_extra_paths_and_can_be_cleared() {
    let root = fixture();
    fs::write(root.path().join("fresh.ts"), b"fresh\n").unwrap();
    let mut store = open(root.path());
    assert_eq!(store.track_paths(&[PathBuf::from(".")], false).unwrap(), 1);
    assert!(store.repo.extra_tracked().unwrap().contains("fresh.ts"));
    assert!(!store.repo.extra_tracked().unwrap().contains("a.ts"));
    assert_eq!(store.track_paths(&[PathBuf::from(".")], true).unwrap(), 1);
    let tracked = store.repo.tracked(&[]).unwrap();
    assert!(tracked.contains("a.ts"));
    assert!(!tracked.contains("fresh.ts"));
}

#[test]
fn missing_files_are_recreated_and_undo_restores_absence() {
    let root = fixture();
    let mut store = open(root.path());
    let first = save(&mut store, "a.ts", b"saved\n");
    fs::remove_file(root.path().join("a.ts")).unwrap();
    let safety = store
        .rewind_file(Path::new("a.ts"), &first.to_string())
        .unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"saved\n");
    assert!(
        store
            .loops("a.ts")
            .unwrap()
            .iter()
            .find(|record| record.id == safety)
            .unwrap()
            .deleted
    );
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert!(!root.path().join("a.ts").exists());
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"saved\n");
}

#[test]
fn preview_changes_nothing_and_batch_changes_only_listed_files() {
    let root = fixture();
    let mut store = open(root.path());
    let a = save(&mut store, "a.ts", b"old a\n");
    let b = save(&mut store, "b.ts", b"old b\n");
    let cut = now().unwrap() - 60_000;
    store
        .index
        .execute("UPDATE loops SET ts=?1", [cut - 1000])
        .unwrap();
    let a_new = save(&mut store, "a.ts", b"new a\n");
    let b_new = save(&mut store, "b.ts", b"new b\n");
    fs::write(root.path().join("untracked.ts"), b"leave alone\n").unwrap();
    let preview = store.preview_at(cut).unwrap();
    assert_eq!(preview.plans.len(), 2);
    assert!(preview.skipped.is_empty());
    assert_eq!(preview.plans[0].version.id, Some(a));
    assert_eq!(preview.plans[1].version.id, Some(b));
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"new a\n");
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"new b\n");
    let completed = store.apply_rewinds(&preview.plans).unwrap();
    assert_eq!(completed.len(), 2);
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"old a\n");
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"old b\n");
    assert_eq!(
        fs::read(root.path().join("untracked.ts")).unwrap(),
        b"leave alone\n"
    );
    assert!(
        store
            .loops("a.ts")
            .unwrap()
            .iter()
            .any(|record| record.id == a_new)
    );
    assert!(
        store
            .loops("b.ts")
            .unwrap()
            .iter()
            .any(|record| record.id == b_new)
    );
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"new a\n");
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"old b\n");
}

#[test]
fn unsafe_current_content_and_mismatched_plans_are_refused_before_writing() {
    let root = fixture();
    let mut store = open(root.path());
    fs::write(root.path().join("untracked.ts"), b"never adopted\n").unwrap();
    assert!(
        store
            .rewind_file(Path::new("untracked.ts"), "HEAD")
            .is_err()
    );
    assert_eq!(
        fs::read(root.path().join("untracked.ts")).unwrap(),
        b"never adopted\n"
    );
    assert!(store.loops("untracked.ts").unwrap().is_empty());
    let id = save(&mut store, "a.ts", b"saved\n");
    fs::write(root.path().join("a.ts"), b"binary\0current").unwrap();
    assert!(
        store
            .rewind_file(Path::new("a.ts"), &id.to_string())
            .is_err()
    );
    assert_eq!(
        fs::read(root.path().join("a.ts")).unwrap(),
        b"binary\0current"
    );
    let version = store.resolve("a.ts", &id.to_string()).unwrap();
    assert!(
        store
            .apply_rewinds(&[RewindPlan {
                path: "b.ts".into(),
                version
            }])
            .is_err()
    );
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), b"base b\n");
    let large = vec![b'x'; 2_097_153];
    fs::write(root.path().join("a.ts"), &large).unwrap();
    assert!(
        store
            .rewind_file(Path::new("a.ts"), &id.to_string())
            .is_err()
    );
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), large);
    assert_eq!(
        store
            .index
            .query_row("SELECT COUNT(*) FROM operation_pins", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn linked_targets_are_refused_and_modes_survive_deleted_file_restore() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = fixture();
    let outside = tempfile::tempdir().unwrap();
    let mut store = open(root.path());
    fs::set_permissions(root.path().join("a.ts"), fs::Permissions::from_mode(0o751)).unwrap();
    let id = save(&mut store, "a.ts", b"executable\n");
    fs::remove_file(root.path().join("a.ts")).unwrap();
    fs::write(outside.path().join("file"), b"outside\n").unwrap();
    symlink(outside.path().join("file"), root.path().join("a.ts")).unwrap();
    assert!(
        store
            .rewind_file(Path::new("a.ts"), &id.to_string())
            .is_err()
    );
    assert_eq!(fs::read(outside.path().join("file")).unwrap(), b"outside\n");
    fs::remove_file(root.path().join("a.ts")).unwrap();
    store
        .rewind_file(Path::new("a.ts"), &id.to_string())
        .unwrap();
    assert_eq!(
        fs::metadata(root.path().join("a.ts"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o751
    );
    fs::set_permissions(root.path().join("a.ts"), fs::Permissions::from_mode(0o640)).unwrap();
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    assert_eq!(
        fs::metadata(root.path().join("a.ts"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
}

#[test]
fn temporary_pin_recovery_does_not_clear_permanent_user_pins() {
    let root = fixture();
    let mut store = open(root.path());
    let permanent = save(&mut store, "a.ts", b"permanent\n");
    let temporary = save(&mut store, "a.ts", b"temporary\n");
    store.pin_loop(permanent, true).unwrap();
    store.pin_loop(temporary, true).unwrap();
    store
        .index
        .execute("INSERT INTO operation_pins VALUES(?1)", [temporary])
        .unwrap();
    drop(store);
    let store = open(root.path());
    let records = store.loops("a.ts").unwrap();
    assert!(
        records
            .iter()
            .find(|record| record.id == permanent)
            .unwrap()
            .pinned
    );
    assert!(
        !records
            .iter()
            .find(|record| record.id == temporary)
            .unwrap()
            .pinned
    );
}

#[test]
fn version_one_store_migrates_without_losing_content_or_ids() {
    let root = fixture();
    let mut store = open(root.path());
    let id = save(&mut store, "a.ts", b"existing M2 data\n");
    let hash = store.loops("a.ts").unwrap()[0].blob_hash.clone();
    store.index.execute_batch("DROP TABLE operation_pins; ALTER TABLE loops DROP COLUMN mode; ALTER TABLE loops DROP COLUMN deleted; UPDATE schema_version SET version=1;").unwrap();
    drop(store);
    let store = open(root.path());
    let records = store.loops("a.ts").unwrap();
    assert_eq!(records[0].id, id);
    assert_eq!(records[0].blob_hash, hash);
    assert!(!records[0].deleted);
    assert_eq!(store.blobs.get(&hash).unwrap(), b"existing M2 data\n");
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
            .query_row("SELECT version FROM schema_version", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        3
    );
}

#[test]
fn git_reported_rename_keeps_history_and_stale_message_rules() {
    let root = fixture();
    let mut store = open(root.path());
    let original = save(&mut store, "a.ts", b"//> rename label\nfirst\n");
    store.capture(&[]).unwrap();
    git(root.path(), &["mv", "a.ts", "renamed.ts"]);
    let next = save(&mut store, "renamed.ts", b"//> rename label\nsecond\n");
    let records = store.loops("renamed.ts").unwrap();
    assert!(records.iter().any(|record| record.id == original));
    assert!(
        records
            .iter()
            .find(|record| record.id == next)
            .unwrap()
            .auto_label
    );
    // The copy made under the old name is found there too, the newer one is not.
    let old_name = store.loops("a.ts").unwrap();
    assert_eq!(old_name.len(), 1);
    assert_eq!(old_name[0].id, original);
    store
        .rewind_file(Path::new("renamed.ts"), &original.to_string())
        .unwrap();
    assert_eq!(
        fs::read(root.path().join("renamed.ts")).unwrap(),
        b"//> rename label\nfirst\n"
    );
    assert!(!root.path().join("a.ts").exists());
    let head = store.head_version("renamed.ts").unwrap();
    assert!(!head.deleted);
    assert_eq!(
        store.version_bytes("renamed.ts", &head).unwrap(),
        b"base a\n"
    );
    store.rewind_file(Path::new("renamed.ts"), "HEAD").unwrap();
    assert_eq!(
        fs::read(root.path().join("renamed.ts")).unwrap(),
        b"base a\n"
    );
    assert!(!root.path().join("a.ts").exists());
}

#[test]
fn committed_rename_uses_gits_file_history_for_older_time_baselines() {
    let root = fixture();
    git(root.path(), &["mv", "a.ts", "renamed.ts"]);
    let date = format!("@{} +0000", (now().unwrap() - 300_000) / 1000);
    let output = Command::new("git")
        .args(["commit", "-qm", "rename"])
        .current_dir(root.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.path().join("no-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let store = open(root.path());
    let old = store.resolve("renamed.ts", "1h").unwrap();
    assert!(!old.deleted);
    assert_eq!(
        store.version_bytes("renamed.ts", &old).unwrap(),
        b"base a\n"
    );
}

#[test]
fn tracked_lists_and_version_ids_are_isolated_between_worktrees() {
    let root = fixture();
    let other = tempfile::tempdir().unwrap();
    let worktree = other.path().join("worktree");
    git(
        root.path(),
        &["worktree", "add", "-b", "other", worktree.to_str().unwrap()],
    );
    let mut store = open(root.path());
    fs::write(root.path().join("extra.ts"), b"main extra\n").unwrap();
    store
        .track_paths(&[PathBuf::from("extra.ts")], false)
        .unwrap();
    let id = save(&mut store, "a.ts", b"main loop\n");
    let location = store.repo.store.clone();
    drop(store);
    let other_store = open(&worktree);
    assert_eq!(other_store.repo.store, location);
    assert!(other_store.repo.extra_tracked().unwrap().is_empty());
    assert!(other_store.resolve("a.ts", &id.to_string()).is_err());
    assert!(other_store.pin_loop(id, true).is_err());
}

#[test]
fn empty_file_presence_is_visible_and_binary_targets_are_refused() {
    let root = fixture();
    let mut store = open(root.path());
    let empty = save(&mut store, "a.ts", b"");
    fs::remove_file(root.path().join("a.ts")).unwrap();
    store
        .rewind_file(Path::new("a.ts"), &empty.to_string())
        .unwrap();
    let absent = store.resolve("a.ts", "undo").unwrap();
    let working = store.resolve("a.ts", "working").unwrap();
    let diff = store.compare("a.ts", &absent, &working).unwrap();
    assert!(diff.contains("absent -> present"), "{diff}");
    drop(store);
    fs::write(root.path().join("a.ts"), b"binary\0HEAD\n").unwrap();
    git(root.path(), &["add", "a.ts"]);
    git(root.path(), &["commit", "-qm", "binary HEAD"]);
    let mut store = open(root.path());
    save(&mut store, "a.ts", b"safe current text\n");
    assert!(store.rewind_file(Path::new("a.ts"), "HEAD").is_err());
    assert_eq!(
        fs::read(root.path().join("a.ts")).unwrap(),
        b"safe current text\n"
    );
}

fn noisy_text(seed: u32) -> Vec<u8> {
    let mut bytes = vec![0; 100_000];
    let mut hash = blake3::Hasher::new();
    hash.update(&seed.to_le_bytes());
    hash.finalize_xof().fill(&mut bytes);
    for byte in &mut bytes {
        *byte = 33 + *byte % 94;
    }
    let mut text = b"value ".to_vec();
    text.extend(bytes);
    text
}

#[test]
fn batch_rewind_above_soft_cap_keeps_durable_undo_and_user_pins() {
    let root = fixture();
    let mut store = open(root.path());
    let old_a = save(&mut store, "a.ts", &noisy_text(0));
    let old_b = save(&mut store, "b.ts", &noisy_text(1));
    store.pin_loop(old_a, true).unwrap();
    store.pin_loop(old_b, true).unwrap();
    let new_a = noisy_text(2);
    let new_b = noisy_text(3);
    save(&mut store, "a.ts", &new_a);
    save(&mut store, "b.ts", &new_b);
    let plans = [
        RewindPlan {
            path: "a.ts".into(),
            version: store.resolve("a.ts", &old_a.to_string()).unwrap(),
        },
        RewindPlan {
            path: "b.ts".into(),
            version: store.resolve("b.ts", &old_b.to_string()).unwrap(),
        },
    ];
    store.config.store_cap_bytes = 150_000;
    let completed = store.apply_rewinds(&plans).unwrap();
    assert_eq!(completed.len(), 2);
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), noisy_text(0));
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), noisy_text(1));
    assert!(store.bytes().unwrap() > store.config.store_cap_bytes);
    let log = fs::read_to_string(store.repo.store.join("log")).unwrap();
    assert!(log.contains("Storage cap cannot be met"), "{log}");
    drop(store);

    // Reopening proves that every displaced working version was persisted,
    // rather than merely retained in the batch's in-memory protection list.
    let mut store = open(root.path());
    store.config.store_cap_bytes = 150_000;
    for (path, id) in &completed {
        let backup = store.resolve(path, &id.to_string()).unwrap();
        let expected = if path == "a.ts" { &new_a } else { &new_b };
        assert_eq!(store.version_bytes(path, &backup).unwrap(), *expected);
        let records = store.loops(path).unwrap();
        assert_eq!(
            records.iter().find(|row| row.id == *id).unwrap().kind,
            "safety"
        );
    }
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    store.rewind_file(Path::new("b.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), new_a);
    assert_eq!(fs::read(root.path().join("b.ts")).unwrap(), new_b);
    for (path, id, bytes) in [
        ("a.ts", old_a, noisy_text(0)),
        ("b.ts", old_b, noisy_text(1)),
    ] {
        let target = store.resolve(path, &id.to_string()).unwrap();
        assert_eq!(store.version_bytes(path, &target).unwrap(), bytes);
        assert!(
            store
                .loops(path)
                .unwrap()
                .iter()
                .find(|row| row.id == id)
                .unwrap()
                .pinned
        );
    }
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
    for path in ["a.ts", "b.ts"] {
        for record in store.loops(path).unwrap() {
            if !record.deleted {
                store.blobs.get(&record.blob_hash).unwrap();
            }
        }
    }
}

fn git_at(root: &Path, minutes_ago: i64, args: &[&str]) {
    let date = format!("@{} +0000", now().unwrap() / 1000 - minutes_ago * 60);
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn saved_at(store: &mut LoopStore, minutes_ago: i64, file: &str, bytes: &[u8]) -> i64 {
    let id = save(store, file, bytes);
    store
        .index
        .execute(
            "UPDATE loops SET ts=?1 WHERE id=?2",
            [now().unwrap() - minutes_ago * 60_000, id],
        )
        .unwrap();
    id
}

#[test]
fn a_commit_of_another_file_does_not_hide_a_newer_save() {
    let root = fixture();
    let mut store = open(root.path());
    let edited = saved_at(&mut store, 10, "a.ts", b"edited a\n");
    fs::write(root.path().join("new.ts"), b"never committed\n").unwrap();
    store
        .track_paths(&[PathBuf::from("new.ts")], false)
        .unwrap();
    let created = saved_at(&mut store, 10, "new.ts", b"first draft\n");
    fs::write(root.path().join("b.ts"), b"committed b\n").unwrap();
    git_at(root.path(), 5, &["commit", "-qm", "only b", "--", "b.ts"]);

    drop(store);
    let mut store = open(root.path());
    assert_eq!(store.resolve("a.ts", "1m").unwrap().id, Some(edited));
    let draft = store.resolve("new.ts", "1m").unwrap();
    assert_eq!((draft.id, draft.deleted), (Some(created), false));

    fs::write(root.path().join("a.ts"), b"broken a\n").unwrap();
    fs::write(root.path().join("new.ts"), b"broken draft\n").unwrap();
    let preview = store.preview_at(now().unwrap() - 60_000).unwrap();
    assert!(preview.skipped.is_empty(), "{:?}", preview.skipped);
    store.apply_rewinds(&preview.plans).unwrap();
    let read = |file: &str| fs::read(root.path().join(file)).unwrap();
    assert_eq!(read("a.ts"), b"edited a\n");
    assert_eq!(read("new.ts"), b"first draft\n");
    assert_eq!(read("b.ts"), b"committed b\n");
}

#[test]
fn a_newer_commit_of_the_same_file_still_wins_over_an_older_save() {
    let root = fixture();
    let mut store = open(root.path());
    saved_at(&mut store, 10, "a.ts", b"older save\n");
    fs::write(root.path().join("a.ts"), b"committed later\n").unwrap();
    git_at(root.path(), 5, &["commit", "-qam", "change a"]);
    fs::write(root.path().join("b.ts"), b"committed b\n").unwrap();
    git_at(root.path(), 3, &["commit", "-qam", "then b"]);
    drop(store);
    let store = open(root.path());
    let version = store.resolve("a.ts", "1m").unwrap();
    assert_eq!(
        store.version_bytes("a.ts", &version).unwrap(),
        b"committed later\n"
    );
}

#[test]
fn a_merge_counts_from_when_it_changed_the_file_here() {
    let root = fixture();
    git(root.path(), &["switch", "-qc", "side"]);
    fs::write(root.path().join("a.ts"), b"from the side branch\n").unwrap();
    git_at(root.path(), 20, &["commit", "-qam", "side change"]);
    git(root.path(), &["switch", "-q", "main"]);
    let mut store = open(root.path());
    saved_at(&mut store, 10, "a.ts", b"before the merge\n");
    git(root.path(), &["restore", "a.ts"]);
    git_at(
        root.path(),
        5,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    drop(store);
    let store = open(root.path());
    let version = store.resolve("a.ts", "1m").unwrap();
    assert_eq!(
        store.version_bytes("a.ts", &version).unwrap(),
        b"from the side branch\n"
    );
}

#[test]
fn a_renamed_file_keeps_its_own_commit_times() {
    let root = fixture();
    let mut store = open(root.path());
    saved_at(&mut store, 10, "a.ts", b"older save\n");
    fs::write(root.path().join("a.ts"), b"committed later\n").unwrap();
    git_at(root.path(), 5, &["commit", "-qam", "change a"]);
    git(root.path(), &["mv", "a.ts", "renamed.ts"]);
    drop(store);
    let mut store = open(root.path());
    store.capture(&[]).unwrap();
    assert!(!store.loops("renamed.ts").unwrap().is_empty());
    let version = store.resolve("renamed.ts", "1m").unwrap();
    assert!(!version.deleted);
    assert_eq!(
        store.version_bytes("renamed.ts", &version).unwrap(),
        b"committed later\n"
    );
}

#[test]
fn going_back_to_the_last_commit_gives_the_line_endings_git_would_give() {
    let root = fixture();
    git(root.path(), &["config", "core.autocrlf", "true"]);
    fs::write(root.path().join("a.ts"), b"changed\r\n").unwrap();
    let mut store = open(root.path());
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"base a\r\n");
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"changed\r\n");
}

fn commit_at(root: &Path, time: &str, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global"))
        .env("GIT_AUTHOR_NAME", "Paradox Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Paradox Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .env("GIT_AUTHOR_DATE", time)
        .env("GIT_COMMITTER_DATE", time)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
}

#[test]
fn a_damaged_or_missing_copy_does_not_stop_later_saves_and_is_healed() {
    let root = fixture();
    let mut store = open(root.path());
    save(&mut store, "a.ts", b"one\n");
    let hash = store.loops("a.ts").unwrap()[0].blob_hash.clone();
    let file = store.blobs.path(&hash).unwrap();
    fs::write(&file, b"garbage").unwrap();
    save(&mut store, "a.ts", b"two\n");
    fs::remove_file(&file).unwrap();
    save(&mut store, "a.ts", b"one\n");
    assert_eq!(store.blobs.get(&hash).unwrap(), b"one\n");
    fs::write(&file, b"").unwrap();
    fs::write(root.path().join("a.ts"), b"one\n").unwrap();
    store.capture(&[PathBuf::from("a.ts")]).unwrap();
    assert_eq!(store.blobs.get(&hash).unwrap(), b"one\n");
}

#[test]
fn a_huge_change_is_saved_and_compared_quickly() {
    let root = fixture();
    let mut store = open(root.path());
    let text = |letter: char| -> Vec<u8> {
        (0..60_000)
            .flat_map(|line| format!("{letter}{line}\n").into_bytes())
            .collect()
    };
    let begun = std::time::Instant::now();
    let first = save(&mut store, "a.ts", &text('x'));
    let second = save(&mut store, "a.ts", &text('y'));
    let old = store.resolve("a.ts", &first.to_string()).unwrap();
    let new = store.resolve("a.ts", &second.to_string()).unwrap();
    assert!(
        store
            .compare("a.ts", &old, &new)
            .unwrap()
            .contains("+y59999")
    );
    assert!(begun.elapsed().as_secs() < 30, "{:?}", begun.elapsed());
}

#[test]
fn going_back_by_time_knows_what_an_earlier_rewind_put_back() {
    let root = fixture();
    let mut store = open(root.path());
    let good = save(&mut store, "a.ts", b"good\n");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    save(&mut store, "a.ts", b"bad\n");
    store
        .rewind_file(Path::new("a.ts"), &good.to_string())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3000));
    save(&mut store, "a.ts", b"later\n");
    let age = now().unwrap() - store.loops("a.ts").unwrap()[0].ts;
    store.rewind_file(Path::new("a.ts"), "2s").unwrap();
    let got = fs::read(root.path().join("a.ts")).unwrap();
    println!("AGE before asking {age} ms, got {:?}", String::from_utf8_lossy(&got));
    assert_eq!(got, b"good\n");
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    store.rewind_file(Path::new("a.ts"), "0s").ok();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"base a\n");
}

#[test]
fn slow_going_back_by_time_knows_what_an_earlier_rewind_put_back() {
    let root = fixture();
    let mut store = open(root.path());
    let good = save(&mut store, "a.ts", b"good\n");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    save(&mut store, "a.ts", b"bad\n");
    store
        .rewind_file(Path::new("a.ts"), &good.to_string())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3000));
    save(&mut store, "a.ts", b"later\n");
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let age = now().unwrap() - store.loops("a.ts").unwrap()[0].ts;
    store.rewind_file(Path::new("a.ts"), "2s").unwrap();
    let got = fs::read(root.path().join("a.ts")).unwrap();
    println!("AGE before asking {age} ms, got {:?}", String::from_utf8_lossy(&got));
    assert_eq!(got, b"good\n");
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    store.rewind_file(Path::new("a.ts"), "0s").ok();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"base a\n");
}

#[test]
fn undo_skips_copies_equal_to_the_file_and_ignores_the_clock() {
    let root = fixture();
    let mut store = open(root.path());
    fs::write(root.path().join("a.ts"), b"my work\n").unwrap();
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"my work\n");
    store
        .index
        .execute("UPDATE loops SET ts=ts+86400000", [])
        .unwrap();
    fs::write(root.path().join("a.ts"), b"new and important\n").unwrap();
    store.rewind_file(Path::new("a.ts"), "HEAD").unwrap();
    store.rewind_file(Path::new("a.ts"), "undo").unwrap();
    assert_eq!(
        fs::read(root.path().join("a.ts")).unwrap(),
        b"new and important\n"
    );
}

#[test]
fn going_back_by_time_follows_this_branch_not_a_merged_one() {
    let root = fixture();
    let path = root.path();
    git(path, &["checkout", "-qb", "side"]);
    fs::write(path.join("b.ts"), b"side\n").unwrap();
    commit_at(path, "2026-01-01T12:00:00Z", &["commit", "-qam", "side"]);
    git(path, &["checkout", "-q", "main"]);
    fs::write(path.join("a.ts"), b"v2\n").unwrap();
    commit_at(path, "2026-01-01T11:00:00Z", &["commit", "-qam", "v2"]);
    commit_at(
        path,
        "2026-01-01T13:00:00Z",
        &["merge", "-q", "--no-edit", "side"],
    );
    fs::write(path.join("a.ts"), b"now\n").unwrap();
    let mut store = open(path);
    // 2026-01-01 12:30 UTC
    let preview = store.preview_at(1_767_270_600_000).unwrap();
    let plan = preview
        .plans
        .iter()
        .find(|plan| plan.path == "a.ts")
        .unwrap();
    assert_eq!(store.version_bytes("a.ts", &plan.version).unwrap(), b"v2\n");
}

#[test]
fn copies_follow_a_rename_back_and_between_branches() {
    let root = fixture();
    let path = root.path();
    let text = "one\ntwo\nthree\nfour\nfive\nsix\n";
    fs::write(path.join("a.ts"), text).unwrap();
    git(path, &["commit", "-qam", "longer"]);
    let mut store = open(path);
    let id = save(&mut store, "a.ts", format!("{text}seven\n").as_bytes());
    git(path, &["mv", "a.ts", "c.ts"]);
    store.capture(&[]).unwrap();
    assert!(store.resolve("c.ts", &id.to_string()).is_ok());
    git(path, &["mv", "c.ts", "a.ts"]);
    store.capture(&[]).unwrap();
    assert!(store.resolve("a.ts", &id.to_string()).is_ok());
    git(path, &["checkout", "-qb", "renamed"]);
    git(path, &["mv", "a.ts", "c.ts"]);
    store.capture(&[]).unwrap();
    git(path, &["commit", "-qam", "rename"]);
    git(path, &["checkout", "-q", "main"]);
    store.capture(&[]).unwrap();
    assert!(store.resolve("a.ts", &id.to_string()).is_ok());
    git(path, &["checkout", "-q", "renamed"]);
    store.capture(&[]).unwrap();
    assert!(store.resolve("c.ts", &id.to_string()).is_ok());
}

#[test]
fn versions_that_differ_only_in_unreadable_characters_are_not_called_equal() {
    let root = fixture();
    let mut store = open(root.path());
    let first = save(&mut store, "a.ts", b"caf\xe9\n");
    let second = save(&mut store, "a.ts", b"caf\xe8\n");
    let old = store.resolve("a.ts", &first.to_string()).unwrap();
    let new = store.resolve("a.ts", &second.to_string()).unwrap();
    assert!(!store.compare("a.ts", &old, &new).unwrap().is_empty());
}

#[test]
fn files_left_out_by_a_sparse_checkout_are_not_deleted_files() {
    let root = fixture();
    let path = root.path();
    fs::create_dir(path.join("big")).unwrap();
    fs::write(path.join("big/one.ts"), b"one\n").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "big"]);
    git(
        path,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/big/"],
    );
    assert!(!path.join("big/one.ts").exists());
    let mut store = open(path);
    store.capture(&[]).unwrap();
    assert!(store.loops("big/one.ts").unwrap().is_empty());
    let preview = store.preview_at(now().unwrap()).unwrap();
    assert!(preview.plans.iter().all(|plan| plan.path != "big/one.ts"));
}

#[test]
fn a_full_store_is_trimmed_quickly() {
    let root = fixture();
    let mut store = open(root.path());
    save(&mut store, "a.ts", b"start\n");
    store.index.execute_batch("BEGIN").unwrap();
    for id in 0..30_000 {
        store
            .index
            .execute("INSERT INTO blobs VALUES(?1,8192)", [format!("{id:064}")])
            .unwrap();
        store.index.execute("INSERT INTO loops(worktree,path,blob_hash,ts,message,auto_label,head_sha,pinned,size,kind,deleted,mode) VALUES(?1,'b.ts',?2,?3,'x',1,'',0,1,'save',0,420)", rusqlite::params![store.repo.worktree, format!("{id:064}"), id]).unwrap();
    }
    store
        .index
        .execute(
            "UPDATE meta SET value=CAST(value AS INTEGER)+30000*8192 WHERE key='blob_bytes'",
            [],
        )
        .unwrap();
    store.index.execute_batch("COMMIT").unwrap();
    store.config.store_cap_bytes = 200_000_000;
    let begun = std::time::Instant::now();
    save(&mut store, "a.ts", b"next\n");
    assert!(store.bytes().unwrap() <= 180_000_000);
    assert!(begun.elapsed().as_secs() < 30, "{:?}", begun.elapsed());
}

#[cfg(unix)]
#[test]
fn an_edit_that_keeps_size_and_file_time_is_noticed() {
    let root = fixture();
    let mut store = open(root.path());
    save(&mut store, "a.ts", b"aaa\n");
    let path = root.path().join("a.ts");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&path, b"bbb\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert_eq!(store.capture(&[]).unwrap().saved, 1);
}

/// An editor saves again and again while the file is put back. Every version it
/// wrote must be in the file or among the copies.
#[test]
fn a_save_made_while_going_back_is_never_lost() {
    let root = fixture();
    let mut store = open(root.path());
    let path = root.path().join("a.ts");
    for round in 0..60_u64 {
        save(&mut store, "a.ts", format!("draft {round}\n").as_bytes());
        let (target, edit) = (path.clone(), format!("edit {round}\n"));
        let beside = root.path().join("editor.tmp");
        let bytes = edit.clone();
        let editor = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_micros(round * 700));
            fs::write(&beside, bytes).unwrap();
            // Windows refuses while the other side has the file open.
            while fs::rename(&beside, &target).is_err() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        });
        let _ = store.rewind_file(Path::new("a.ts"), "HEAD");
        editor.join().unwrap();
        let kept = fs::read(&path).unwrap() == edit.as_bytes()
            || store.loops("a.ts").unwrap().iter().any(|row| {
                store
                    .blobs
                    .get(&row.blob_hash)
                    .is_ok_and(|bytes| bytes == edit.as_bytes())
            });
        assert!(kept || cfg!(windows), "round {round} was lost");
    }
}

#[test]
fn two_files_that_git_takes_for_a_rename_keep_their_own_copies() {
    let root = fixture();
    let path = root.path();
    let text = "one\ntwo\nthree\nfour\nfive\nsix\n";
    fs::write(path.join("a.ts"), text).unwrap();
    fs::write(path.join("b.ts"), text).unwrap();
    git(path, &["commit", "-qam", "alike"]);
    let mut store = open(path);
    let a = save(&mut store, "a.ts", format!("{text}a\n").as_bytes());
    let b = save(&mut store, "b.ts", format!("{text}b\n").as_bytes());
    // One is deleted and the other renamed: Git cannot know which is which.
    fs::remove_file(path.join("a.ts")).unwrap();
    git(path, &["rm", "-q", "--cached", "a.ts"]);
    git(path, &["mv", "b.ts", "c.ts"]);
    store.capture(&[]).unwrap();
    git(path, &["mv", "c.ts", "b.ts"]);
    store.capture(&[]).unwrap();
    for (file, id, last) in [("a.ts", a, "a"), ("b.ts", b, "b")] {
        store.rewind_file(Path::new(file), &id.to_string()).unwrap();
        assert_eq!(
            fs::read_to_string(path.join(file)).unwrap(),
            format!("{text}{last}\n")
        );
    }
}

#[test]
fn saving_the_same_text_again_after_a_rewind_is_remembered() {
    let root = fixture();
    let mut store = open(root.path());
    let first = save(&mut store, "a.ts", b"v1\n");
    save(&mut store, "a.ts", b"v3\n");
    store
        .rewind_file(Path::new("a.ts"), &first.to_string())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    save(&mut store, "a.ts", b"v3\n");
    std::thread::sleep(std::time::Duration::from_millis(2000));
    save(&mut store, "a.ts", b"v4\n");
    store.rewind_file(Path::new("a.ts"), "1s").unwrap();
    assert_eq!(fs::read(root.path().join("a.ts")).unwrap(), b"v3\n");
}

#[test]
fn worktrees_keep_their_own_copies_when_copied_or_replaced() {
    let root = fixture();
    let place = tempfile::tempdir().unwrap();
    let at = |name: &str| place.path().join(name).join("task");
    git(
        root.path(),
        &["worktree", "add", "-qb", "one", at("x").to_str().unwrap()],
    );
    let id = save(&mut open(&at("x")), "a.ts", b"branch one\n");
    // Moved by Git: the copies come along.
    fs::create_dir(place.path().join("y")).unwrap();
    git(
        root.path(),
        &[
            "worktree",
            "move",
            at("x").to_str().unwrap(),
            at("y").to_str().unwrap(),
        ],
    );
    assert!(open(&at("y")).resolve("a.ts", &id.to_string()).is_ok());
    // Copied by hand: both exist, and the first keeps its own.
    fs::create_dir(at("z").parent().unwrap()).unwrap();
    fs::create_dir(at("z")).unwrap();
    for name in [".git", "a.ts", "b.ts"] {
        fs::copy(at("y").join(name), at("z").join(name)).unwrap();
    }
    assert!(open(&at("z")).loops("a.ts").unwrap().is_empty());
    assert_eq!(open(&at("y")).loops("a.ts").unwrap().len(), 1);
    fs::remove_dir_all(at("z")).unwrap();
    // Removed, and a new one with the same name: a fresh start.
    git(
        root.path(),
        &["worktree", "remove", "--force", at("y").to_str().unwrap()],
    );
    git(
        root.path(),
        &["worktree", "add", "-qb", "two", at("x").to_str().unwrap()],
    );
    fs::write(at("x").join("b.ts"), b"new\n").unwrap();
    assert!(
        open(&at("x"))
            .loops("a.ts")
            .unwrap()
            .iter()
            .all(|row| row.id != id)
    );
}

#[test]
fn undo_on_a_new_file_never_brings_back_the_file_that_had_its_name() {
    let root = fixture();
    let path = root.path();
    let text = "one\ntwo\nthree\nfour\nfive\nsix\n";
    fs::write(path.join("b.ts"), text).unwrap();
    git(path, &["commit", "-qam", "long"]);
    let mut store = open(path);
    save(&mut store, "b.ts", format!("{text}more\n").as_bytes());
    store.rewind_file(Path::new("b.ts"), "HEAD").unwrap();
    git(path, &["mv", "b.ts", "c.ts"]);
    store.capture(&[]).unwrap();
    git(path, &["commit", "-qm", "moved"]);
    fs::write(path.join("b.ts"), "brand new\n").unwrap();
    git(path, &["add", "b.ts"]);
    store.capture(&[]).unwrap();
    assert!(store.rewind_file(Path::new("b.ts"), "undo").is_err());
    assert_eq!(fs::read(path.join("b.ts")).unwrap(), b"brand new\n");
    store.rewind_file(Path::new("c.ts"), "undo").unwrap();
    assert_eq!(
        fs::read_to_string(path.join("c.ts")).unwrap(),
        format!("{text}more\n")
    );
}

#[test]
fn two_renames_without_a_commit_keep_all_copies() {
    let root = fixture();
    let path = root.path();
    let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
    fs::write(path.join("a.ts"), text).unwrap();
    git(path, &["commit", "-qam", "long"]);
    let mut store = open(path);
    let first = save(&mut store, "a.ts", format!("{text}0\n").as_bytes());
    git(path, &["mv", "a.ts", "m.ts"]);
    let second = save(&mut store, "m.ts", format!("{text}1\n").as_bytes());
    git(path, &["mv", "m.ts", "n.ts"]);
    let third = save(&mut store, "n.ts", format!("{text}2\n").as_bytes());
    let ids: Vec<_> = store
        .loops("n.ts")
        .unwrap()
        .iter()
        .map(|row| row.id)
        .collect();
    for id in [first, second, third] {
        assert!(ids.contains(&id), "{id} is not in {ids:?}");
    }
}

#[test]
fn a_new_worktree_at_the_old_place_does_not_take_the_moved_ones_copies() {
    for new_one_first in [true, false] {
        let root = fixture();
        let place = tempfile::tempdir().unwrap();
        let (a, b) = (place.path().join("a"), place.path().join("b"));
        let (a_text, b_text) = (a.to_str().unwrap(), b.to_str().unwrap());
        git(root.path(), &["worktree", "add", "-qb", "one", a_text]);
        let id = save(&mut open(&a), "a.ts", b"branch one\n");
        git(root.path(), &["worktree", "move", a_text, b_text]);
        git(root.path(), &["worktree", "add", "-qb", "two", a_text]);
        let has = |path: &Path| {
            open(path)
                .loops("a.ts")
                .unwrap()
                .iter()
                .any(|row| row.id == id)
        };
        for _ in 0..2 {
            if new_one_first {
                assert!(!has(&a), "the new one took the copies");
            }
            assert!(has(&b), "the moved one lost its copies");
            assert!(!has(&a), "the new one took the copies");
        }
    }
}

#[test]
fn a_rename_committed_before_paradox_looked_is_followed() {
    let root = fixture();
    let path = root.path();
    let mut store = open(path);
    let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\n";
    let id = save(&mut store, "a.ts", text.as_bytes());
    git(path, &["commit", "-qam", "text"]);
    store.capture(&[]).unwrap();
    drop(store);
    git(path, &["mv", "a.ts", "between.ts"]);
    git(path, &["commit", "-qm", "moved"]);
    git(path, &["mv", "between.ts", "moved.ts"]);
    git(path, &["commit", "-qm", "moved again"]);
    let mut store = open(path);
    store.capture(&[]).unwrap();
    assert!(
        store
            .loops("moved.ts")
            .unwrap()
            .iter()
            .any(|row| row.id == id)
    );
    // Another branch still has the old name, and its copies with it.
    drop(store);
    git(path, &["checkout", "-q", "-b", "side", "HEAD~2"]);
    let mut store = open(path);
    store.capture(&[]).unwrap();
    assert!(store.loops("a.ts").unwrap().iter().any(|row| row.id == id));
}

#[test]
fn copies_stay_in_the_order_they_were_made_when_the_clock_goes_back() {
    let root = fixture();
    let mut store = open(root.path());
    let first = save(&mut store, "a.ts", b"first\n");
    store
        .index
        .execute("UPDATE loops SET ts=ts+86400000", [])
        .unwrap();
    let second = save(&mut store, "a.ts", b"second\n");
    let ids: Vec<_> = store
        .loops("a.ts")
        .unwrap()
        .iter()
        .map(|row| row.id)
        .collect();
    assert_eq!(ids, [second, first]);
    // The first text again is a new save, not the one already known.
    let third = save(&mut store, "a.ts", b"first\n");
    assert!(third > second);
}

#[test]
fn a_note_in_an_old_encoding_is_shown_as_the_label() {
    let root = fixture();
    let mut store = open(root.path());
    save(&mut store, "a.ts", b"//> caf\xe9 opened\ncode\n");
    let rows = store.loops("a.ts").unwrap();
    assert_eq!(rows[0].message, "caf\u{fffd} opened");
    assert!(!rows[0].auto_label);
}
