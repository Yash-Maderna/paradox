use paradox_core::{
    repo::Repo,
    store::LoopStore,
    ui_loops::{self, KeepRequest, RewindRequest},
};
use serde_json::Value;
use std::{
    ffi::OsString,
    fs,
    process::Command,
    time::{Duration, SystemTime},
};

struct Fixture(tempfile::TempDir);
impl Fixture {
    fn new() -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        fixture.git(&["init", "-q", "--initial-branch=main"]);
        for (key, value) in [
            ("user.name", "Fixture"),
            ("user.email", "fixture@example.invalid"),
            ("core.autocrlf", "false"),
            ("commit.gpgsign", "false"),
            ("core.hooksPath", ".git/no-hooks"),
        ] {
            fixture.git(&["config", key, value]);
        }
        fixture.write("a.ts", "base\n");
        fixture.write("b.ts", "other\n");
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-qm", "initial work"]);
        fixture
    }
    fn git(&self, args: &[&str]) -> String {
        let mut command = Command::new("git");
        command.current_dir(self.0.path()).args(args);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        let output = command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.0.path().join("absent"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
    fn repo(&self) -> Repo {
        Repo::discover(&[OsString::from("-C"), self.0.path().as_os_str().to_owned()]).unwrap()
    }
    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.path().join(path), text).unwrap();
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.path().join(path)).unwrap()
    }
    /// Written long enough ago that a working save hook would have kept it.
    fn write_old(&self, path: &str, bytes: &[u8]) {
        let path = self.0.path().join(path);
        fs::write(&path, bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }
    fn save(&self, path: &str, text: &str) {
        self.write(path, text);
        LoopStore::open(self.repo())
            .unwrap()
            .capture(&[self.0.path().join(path)])
            .unwrap();
    }
    fn versions(&self, path: &str) -> Value {
        ui_loops::versions(self.repo(), path).unwrap()
    }
    fn state(&self) -> Value {
        ui_loops::overview(self.repo()).unwrap()["protection"].clone()
    }
}

#[test]
fn looking_at_an_unprepared_project_creates_nothing_and_says_so() {
    let f = Fixture::new();
    f.write_old("a.ts", b"edited\n");
    let value = ui_loops::overview(f.repo()).unwrap();
    assert_eq!(value["protection"]["state"], "off");
    assert!(value["files"].as_array().unwrap().is_empty());
    assert!(!f.0.path().join(".git/paradox").exists());
}

#[test]
fn lists_versions_and_commits_and_marks_the_current_one() {
    let f = Fixture::new();
    f.save("a.ts", "//> first idea\none\n");
    f.save("a.ts", "two\n");
    let overview = ui_loops::overview(f.repo()).unwrap();
    assert_eq!(overview["files"][0]["path"], "a.ts");
    assert_eq!(overview["files"][0]["versions"], 2);
    assert_eq!(overview["protection"]["today"], 2);
    let value = f.versions("a.ts");
    let rows = value["versions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["current"], true);
    assert_eq!(rows[1]["current"], false);
    assert_eq!(rows[1]["message"], "first idea");
    assert_eq!(value["committed"], true);
    assert_eq!(value["commits"][0]["subject"], "initial work");
}

#[test]
fn compares_with_now_with_the_commit_and_with_another_version() {
    let f = Fixture::new();
    f.save("a.ts", "one\n");
    f.save("a.ts", "two\n");
    let rows = f.versions("a.ts");
    let newest = rows["versions"][0]["id"].to_string();
    let oldest = rows["versions"][1]["id"].to_string();
    let now = ui_loops::compare(f.repo(), "a.ts", &oldest, None).unwrap();
    assert_eq!(
        (now["old_text"].as_str(), now["new_text"].as_str()),
        (Some("one\n"), Some("two\n"))
    );
    assert_eq!(now["identical"], false);
    let same = ui_loops::compare(f.repo(), "a.ts", &newest, None).unwrap();
    assert_eq!(same["identical"], true);
    let commit = ui_loops::compare(f.repo(), "a.ts", "HEAD", Some(&oldest)).unwrap();
    assert_eq!(
        (commit["old_text"].as_str(), commit["new_text"].as_str()),
        (Some("base\n"), Some("one\n"))
    );
    // Only exact versions of this very file may be named.
    for selector in ["", "working", "undo", "10m", "-1", "one"] {
        assert!(ui_loops::compare(f.repo(), "a.ts", selector, None).is_err());
    }
    assert!(ui_loops::compare(f.repo(), "b.ts", &oldest, None).is_err());
    assert!(ui_loops::versions(f.repo(), "../a.ts").is_err());
}

#[test]
fn going_back_changes_one_file_keeps_unsaved_work_and_can_be_undone() {
    let f = Fixture::new();
    f.save("a.ts", "good\n");
    f.save("a.ts", "broken\n");
    f.write("a.ts", "broken and never saved\n");
    f.write("b.ts", "unrelated edit\n");
    let good = f.versions("a.ts")["versions"][1]["id"].to_string();
    let result = ui_loops::rewind(
        f.repo(),
        &RewindRequest {
            path: "a.ts".into(),
            version: good,
        },
    )
    .unwrap();
    assert_eq!(f.read("a.ts"), "good\n");
    assert_eq!(f.read("b.ts"), "unrelated edit\n");
    ui_loops::rewind(
        f.repo(),
        &RewindRequest {
            path: "a.ts".into(),
            version: result["undo"].to_string(),
        },
    )
    .unwrap();
    assert_eq!(f.read("a.ts"), "broken and never saved\n");
    ui_loops::rewind(
        f.repo(),
        &RewindRequest {
            path: "a.ts".into(),
            version: "HEAD".into(),
        },
    )
    .unwrap();
    assert_eq!(f.read("a.ts"), "base\n");
}

#[test]
fn keeping_a_version_is_reversible_and_belongs_to_its_file() {
    let f = Fixture::new();
    f.save("a.ts", "one\n");
    let id = f.versions("a.ts")["versions"][0]["id"].as_i64().unwrap();
    let request = |path: &str, keep| KeepRequest {
        path: path.into(),
        id,
        keep,
    };
    ui_loops::keep(f.repo(), &request("a.ts", true)).unwrap();
    assert_eq!(f.versions("a.ts")["versions"][0]["pinned"], true);
    assert!(ui_loops::keep(f.repo(), &request("b.ts", false)).is_err());
    ui_loops::keep(f.repo(), &request("a.ts", false)).unwrap();
    assert_eq!(f.versions("a.ts")["versions"][0]["pinned"], false);
}

#[test]
fn protection_reports_missed_saves_but_not_files_skipped_on_purpose() {
    let f = Fixture::new();
    f.save("a.ts", "saved\n");
    assert_eq!(f.state()["state"], "off");
    let setup = f
        .repo()
        .store
        .join(format!("setup-{}.json", f.repo().worktree));
    fs::write(setup, "{}").unwrap();
    assert_eq!(f.state()["state"], "hooks");
    // A fresh edit still has time to be saved by its hook.
    f.write("a.ts", "edited just now\n");
    assert_eq!(f.state()["state"], "hooks");
    f.write_old("a.ts", b"edited a minute ago\n");
    f.write_old("b.ts", b"\0binary");
    f.write_old(".env", b"SECRET=1\n");
    f.git(&["add", "-f", ".env"]);
    let missed = f.state();
    assert_eq!(missed["state"], "missed");
    assert_eq!(missed["missed"], 1);
    // Asking must not quietly save: the count stays until something saves it.
    assert_eq!(f.state()["missed"], 1);
    LoopStore::open(f.repo()).unwrap().capture(&[]).unwrap();
    assert_eq!(f.state()["state"], "hooks");
}
