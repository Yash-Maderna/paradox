use fs2::FileExt;
use paradox_core::repo::Repo;
use paradox_core::{store::LoopStore, watch};
use std::ffi::OsString;
use std::fs;
use std::process::Command;

#[test]
fn a_session_that_is_starting_or_stopping_is_not_an_error() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.path().join("absent-global"))
            .status()
            .unwrap()
            .success()
    );
    let repo = Repo::discover(&[OsString::from("-C"), root.path().into()]).unwrap();
    drop(LoopStore::open(repo.clone()).unwrap());
    let lock = fs::File::create(repo.store.join("watch.lock")).unwrap();
    lock.try_lock_exclusive().unwrap();
    assert!(watch::status(&repo).unwrap().is_none());
    assert!(
        watch::stop(&repo, std::time::Duration::ZERO)
            .unwrap()
            .is_none()
    );
    // Damaged status files are still reported.
    fs::write(repo.store.join("watch.json"), "damaged").unwrap();
    assert!(watch::status(&repo).is_err());
}

#[test]
fn a_status_that_cannot_be_read_for_a_moment_is_read_again() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.path().join("absent-global"))
            .status()
            .unwrap()
            .success()
    );
    let repo = Repo::discover(&[OsString::from("-C"), root.path().into()]).unwrap();
    drop(LoopStore::open(repo.clone()).unwrap());
    let lock = fs::File::create(repo.store.join("watch.lock")).unwrap();
    lock.try_lock_exclusive().unwrap();
    let file = repo.store.join("watch.json");
    let writer = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        fs::write(
            file,
            r#"{"pid":7,"session":"s","started_ms":1,"loops_created":0,"tracked_files":1,"idle_minutes":30}"#,
        )
        .unwrap();
    });
    assert_eq!(watch::status(&repo).unwrap().unwrap().pid, 7);
    writer.join().unwrap();
}
