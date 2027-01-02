use crate::blob::{atomic_write, directory, reject_link};
use crate::repo::Repo;
use crate::store::LoopStore;
use anyhow::{Context, Result, ensure};
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// A name as a person can type it into a terminal.
pub fn typed(name: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/\\._-:".contains(c);
    if name.chars().all(plain) && (cfg!(windows) || !name.contains('\\')) {
        name.to_owned()
    } else if cfg!(windows) {
        format!("\"{name}\"")
    } else {
        shell_quote(name)
    }
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let _ = path;
    Ok(())
}

/// Follow existing hook links, preserving native Git's executable eligibility.
pub fn runnable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        use std::io::Read;
        let mut prefix = [0; 2];
        fs::File::open(path)
            .and_then(|mut f| f.read_exact(&mut prefix))
            .is_ok()
            && matches!(&prefix, b"#!" | b"MZ")
    }
}

pub fn hooks_dir(repo: &Repo) -> Result<PathBuf> {
    let output = repo.git(&["rev-parse", "--path-format=absolute", "--git-path", "hooks"])?;
    Ok(PathBuf::from(
        std::str::from_utf8(&output.stdout)?.trim_end_matches(['\r', '\n']),
    ))
}

/// Husky and others can take the place of our hook after `init`.
pub fn notes_unguarded(repo: &Repo) -> Option<String> {
    let manifest = repo.store.join("setup-hooks.json");
    if !manifest.exists() || load_manifest_at(&manifest).ok()?.hooks.is_empty() {
        return None;
    }
    let hook = hooks_dir(repo).ok()?.join("pre-commit");
    let ours = |path: &Path| {
        runnable(path) && fs::read_to_string(path).is_ok_and(|text| text.contains(MANAGED))
    };
    // The tool pre-commit keeps the hook it found under this name and runs it.
    if ours(&hook) || ours(&hook.with_file_name("pre-commit.legacy")) {
        return None;
    }
    let what = if shared_hooks(repo, hook.parent()?).unwrap_or(false) {
        "use `paradox commit`"
    } else {
        "run `paradox init` again, or use `paradox commit`"
    };
    Some(format!(
        "plain `git commit` does not leave private notes out, because the Git hook of Paradox is not in use: {what}"
    ))
}

// Renaming a shell hook must not change basename "$0" (used by Husky).
// Other interpreters and native executables keep their existing delegation.
fn renamed_shell_hook(previous: &Path) -> Option<(String, PathBuf)> {
    use std::io::Read;
    let name = previous
        .file_name()?
        .to_str()?
        .strip_suffix(".paradox-original")?;
    let original = previous.with_file_name(name);
    let source = if previous.exists() {
        previous
    } else {
        &original
    };
    let mut prefix = Vec::new();
    fs::File::open(source)
        .ok()?
        .take(65_536)
        .read_to_end(&mut prefix)
        .ok()?;
    // A hook that looks for its own file, or is too long to hand over as an
    // argument, has to run from its real file.
    if prefix.len() >= 65_536
        || prefix
            .windows(b"BASH_SOURCE".len())
            .any(|part| part == b"BASH_SOURCE")
    {
        return None;
    }
    let header = std::str::from_utf8(prefix.split(|byte| *byte == b'\n').next()?).ok()?;
    let words: Vec<_> = header
        .strip_prefix("#!")?
        .split_ascii_whitespace()
        .collect();
    let interpreter = match words.as_slice() {
        [interpreter]
            if matches!(
                Path::new(interpreter).file_name()?.to_str()?,
                "sh" | "bash" | "dash"
            ) =>
        {
            *interpreter
        }
        [env, interpreter]
            if Path::new(env).file_name()?.to_str()? == "env"
                && matches!(*interpreter, "sh" | "bash" | "dash") =>
        {
            *interpreter
        }
        _ => return None,
    };
    Some((interpreter.to_string(), original))
}

/// A moved program is looked up again. When it is gone the commit goes ahead,
/// unless a message line that Paradox would have removed is about to be committed.
const MISSING_BEFORE_COMMIT: &str = r#"if [ ! -x "$paradox_exe" ] && ! paradox_exe=$(command -v paradox); then
  if git diff --cached --text --unified=3 --no-color --no-ext-diff --no-textconv -- ':(top)' ':(top,exclude,icase)*.json' | LC_ALL=C awk '
    function note(text) {
      sub(/^\357\273\277/, "", text)
      if (text !~ /^(\/\/>|#>|;>|%>|\/\*>|<!-->|--[ \t]*>)[ \t]*[^ \t]/ ) return 0
      if (text ~ /^\/\/> using / && file ~ /\.(scala|sc|java)$/) return 0
      if (file ~ /\.(log|csv|tsv|patch|diff|hs|lhs)$/) return 0
      if (file ~ /\.(txt|text|rst|adoc|org)$/) return text ~ /^\/\/>/
      if (file ~ /\.(md|markdown|mdx|html|htm|xhtml|xml|svg|xaml)$/) return text ~ /^<!-->/
      return 1
    }
    # Lines that have to stand before everything else, so a note comes after them.
    function start(text) {
      sub(/^\357\273\277/, "", text)
      return text ~ /^#!/ || (tolower(substr(text, 1, 5)) == "<?php" && text !~ /\?>/)
    }
    /^diff --git / { line = 0; top = 1; file = ""; next }
    /^\+\+\+ / && !line { file = tolower($0); sub(/[" \t]+$/, "", file); next }
    /^@@/ { split($3, at, /[+,]/); line = at[2]; next }
    /^[+ ]/ && line {
      if (/^\+/ && (line <= 2 || line == top) && note(substr($0, 2))) found = 1
      if (line == top && start(substr($0, 2))) top++
      line++
    }
    END { exit !found }'
  then
    echo 'paradox: the program was moved or removed, so its message lines (such as //> note) cannot be taken out. Nothing was committed. Remove those lines, or install Paradox again and run: paradox init' >&2
    exit 1
  fi
  echo 'paradox: the program was moved or removed. This commit goes ahead, but saves are not being kept. Install it again and run: paradox init' >&2
  exit 0
fi
"#;

const MANAGED: &str = "# Paradox managed hook";

/// Git executes hooks through sh on all supported platforms, including Windows.
pub fn hook_script(exe: &Path, previous: Option<&Path>, event: Option<&str>) -> Result<String> {
    script_for(exe, previous, event, false)
}

/// An installed hook finds the person's own hook beside itself, so that both
/// keep working when the project folder is renamed or moved.
fn script_for(
    exe: &Path,
    previous: Option<&Path>,
    event: Option<&str>,
    beside: bool,
) -> Result<String> {
    let mut script = format!("#!/bin/sh\n{MANAGED}\n");
    if let (true, Some(previous)) = (beside, previous) {
        let backup = previous
            .file_name()
            .and_then(|name| name.to_str())
            .context("hook path must be UTF-8")?;
        let name = backup.trim_end_matches(".paradox-original");
        let run = if let Some((interpreter, _)) = renamed_shell_hook(previous) {
            format!(
                "( paradox_hook_body=$(cat -- \"$paradox_here\"/{}) || exit $?; {} -c \"$paradox_hook_body\" \"$paradox_here\"/{} \"$@\" )",
                shell_quote(backup),
                shell_quote(&interpreter),
                shell_quote(name)
            )
        } else {
            format!("\"$paradox_here\"/{} \"$@\"", shell_quote(backup))
        };
        let stop = if event == Some("post-commit") {
            ""
        } else {
            " || exit $?"
        };
        script.push_str(&format!(
            "paradox_here=$(dirname -- \"$0\")\nif [ -e \"$paradox_here\"/{} ]; then\n  {run}{stop}\nelse\n  echo 'paradox: your own {name} hook is missing, so it did not run' >&2\nfi\n",
            shell_quote(backup)
        ));
    } else if let Some(previous) = previous {
        let invocation = if let Some((interpreter, original)) = renamed_shell_hook(previous) {
            let previous = previous.to_str().context("hook path must be UTF-8")?;
            let original = original.to_str().context("hook path must be UTF-8")?;
            let previous = if cfg!(windows) {
                previous.replace('\\', "/")
            } else {
                previous.to_string()
            };
            let original = if cfg!(windows) {
                original.replace('\\', "/")
            } else {
                original.to_string()
            };
            format!(
                "( paradox_hook_body=$(cat -- {}) || exit $?; {} -c \"$paradox_hook_body\" {} \"$@\" )",
                shell_quote(&previous),
                shell_quote(&interpreter),
                shell_quote(&original)
            )
        } else {
            format!(
                "{} \"$@\"",
                shell_quote(previous.to_str().context("hook path must be UTF-8")?)
            )
        };
        script.push_str(&format!(
            "{invocation}{}\n",
            if event == Some("post-commit") {
                ""
            } else {
                " || exit $?"
            }
        ));
    }
    if let Some(event) = event {
        script.push_str(&format!(
            "paradox_exe={}\n",
            shell_quote(exe.to_str().context("binary path must be UTF-8")?)
        ));
        script.push_str(if event == "pre-commit" {
            MISSING_BEFORE_COMMIT
        } else {
            "[ -x \"$paradox_exe\" ] || paradox_exe=$(command -v paradox) || exit 0\n"
        });
        script.push_str(&format!("exec \"$paradox_exe\" loop --hook {event}\n"));
    }
    Ok(script)
}

#[derive(Default, Serialize, Deserialize)]
struct Manifest {
    edits: Vec<Edit>,
    hooks: Vec<Hook>,
}
#[derive(Serialize, Deserialize)]
struct Edit {
    file: String,
    parents: Vec<String>,
    key: String,
    value: Value,
    /// How much of the way was there before us: the file, each parent and the
    /// list itself. Uninstalling takes away only what it made, and only if empty.
    #[serde(default)]
    existed: Option<usize>,
    /// The folder of the file was not there before us.
    #[serde(default)]
    made_folder: bool,
}
#[derive(Serialize, Deserialize)]
struct Hook {
    path: PathBuf,
    backup: Option<PathBuf>,
    script: String,
    #[serde(default)]
    owners: Vec<String>,
}

fn manifest_path(repo: &Repo) -> PathBuf {
    repo.store.join(format!("setup-{}.json", repo.worktree))
}
fn save_manifest(store: &LoopStore, manifest: &Manifest) -> Result<()> {
    write_manifest(store, &manifest_path(&store.repo), manifest)
}
fn write_manifest(store: &LoopStore, path: &Path, manifest: &Manifest) -> Result<()> {
    reject_link(path)?;
    if manifest.edits.is_empty() && manifest.hooks.is_empty() {
        if path.exists() {
            fs::remove_file(path)?;
            #[cfg(unix)]
            fs::File::open(&store.repo.store)?.sync_all()?;
        }
        return Ok(());
    }
    let bytes = serde_json::to_vec_pretty(manifest)?;
    let old = fs::metadata(path).map_or(0, |m| m.len().max(4096));
    let new = (bytes.len() as u64).max(4096);
    ensure!(
        new <= old
            || store.bytes()?.saturating_sub(old).saturating_add(new)
                <= store.config.store_cap_bytes,
        "the storage limit leaves no room for the setup; unpin versions and run `paradox loop --gc`, or raise the limit"
    );
    atomic_write(path, &bytes)
}
fn load_manifest(repo: &Repo) -> Result<Manifest> {
    let path = manifest_path(repo);
    load_manifest_at(&path)
}
fn load_manifest_at(path: &Path) -> Result<Manifest> {
    reject_link(path)?;
    if path.exists() {
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    } else {
        Ok(Manifest::default())
    }
}
fn input(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(v) => CstInputValue::Bool(*v),
        Value::Number(v) => CstInputValue::Number(v.to_string()),
        Value::String(v) => CstInputValue::String(v.clone()),
        Value::Array(v) => CstInputValue::Array(v.iter().map(input).collect()),
        Value::Object(v) => {
            CstInputValue::Object(v.iter().map(|(k, v)| (k.clone(), input(v))).collect())
        }
    }
}

fn config_path(repo: &Repo, file: &str) -> Result<PathBuf> {
    ensure!(
        matches!(
            file,
            ".vscode/settings.json" | ".vscode/extensions.json" | ".claude/settings.json"
        ),
        "invalid managed config path"
    );
    let path = repo.root.join(file);
    reject_link(path.parent().context("missing settings directory")?)?;
    reject_link(&path)?;
    Ok(path)
}

fn edit_config(repo: &Repo, edit: &Edit, uninstall: bool) -> Result<bool> {
    let path = config_path(repo, &edit.file)?;
    if uninstall && !path.exists() {
        return Ok(false);
    }
    let before = if path.exists() {
        fs::read_to_string(&path)?
    } else {
        "{}\n".into()
    };
    let document = CstRootNode::parse(&before, &Default::default())?;
    let mut object = document
        .object_value_or_create()
        .context("settings root must be an object")?;
    let mut chain = vec![object.clone()];
    for parent in &edit.parents {
        if uninstall {
            let Some(child) = object.object_value(parent) else {
                return Ok(false);
            };
            object = child;
        } else {
            object = object
                .object_value_or_create(parent)
                .context("existing settings property must be an object")?;
        }
        chain.push(object.clone());
    }
    let array = if uninstall {
        let Some(array) = object.array_value(&edit.key) else {
            return Ok(false);
        };
        array
    } else {
        object
            .array_value_or_create(&edit.key)
            .context("existing settings property must be an array")?
    };
    let existing = array
        .elements()
        .into_iter()
        .find(|node| node.to_serde_value().as_ref() == Some(&edit.value));
    if uninstall {
        let Some(existing) = existing else {
            return Ok(false);
        };
        existing.remove();
        if let Some(existed) = edit.existed
            && existed < edit.parents.len() + 2
            && array.elements().is_empty()
        {
            let mut name = edit.key.as_str();
            for level in (0..chain.len()).rev() {
                if let Some(property) = chain[level].get(name) {
                    property.remove();
                }
                // `level` is also the place of this object on the way.
                if level == 0 || existed > level || !chain[level].properties().is_empty() {
                    break;
                }
                name = edit.parents[level - 1].as_str();
            }
            if existed == 0 && chain[0].properties().is_empty() {
                ensure!(
                    fs::read_to_string(&path)? == before,
                    "settings changed concurrently; retry init"
                );
                fs::remove_file(&path)?;
                return Ok(true);
            }
        }
    } else {
        if existing.is_some() {
            return Ok(false);
        }
        array.append(input(&edit.value));
    }
    // Preserve all unrelated CST nodes, comments and trailing commas.
    let after = document.to_string();
    if path.exists() {
        ensure!(
            fs::read_to_string(&path)? == before,
            "settings changed concurrently; retry init"
        );
    }
    directory(path.parent().context("missing settings directory")?)?;
    atomic_write(&path, after.as_bytes())?;
    Ok(true)
}

/// Hooks that belong to more than this copy of the project are left alone:
/// they would carry this computer's paths to other people or other projects.
fn shared_hooks(repo: &Repo, hooks: &Path) -> Result<bool> {
    if hooks.starts_with(&repo.common) || hooks.starts_with(&repo.git_dir) {
        return Ok(false);
    }
    let Ok(inside) = hooks.strip_prefix(&repo.root) else {
        return Ok(true);
    };
    let inside = inside.to_str().context("hook path must be UTF-8")?;
    let tracked = repo.git(&["--literal-pathspecs", "ls-files", "-z", "--", inside])?;
    Ok(!tracked.stdout.is_empty())
}

fn additions() -> [Edit; 3] {
    [
        Edit {
            file: ".vscode/settings.json".into(),
            parents: vec!["emeraldwalk.runonsave".into()],
            key: "commands".into(),
            value: json!({"match":"^[^$`\"]*$", "cmd":"paradox loop \"${file}\"", "isAsync":true}),
            existed: None,
            made_folder: false,
        },
        Edit {
            file: ".vscode/extensions.json".into(),
            parents: vec![],
            key: "recommendations".into(),
            value: json!("emeraldwalk.runonsave"),
            existed: None,
            made_folder: false,
        },
        Edit {
            file: ".claude/settings.json".into(),
            parents: vec!["hooks".into()],
            key: "PostToolUse".into(),
            value: json!({"matcher":"Edit|Write|MultiEdit", "hooks":[{"type":"command", "command":"paradox loop --hook claude"}]}),
            existed: None,
            made_folder: false,
        },
    ]
}

/// Find a broken settings file before anything is changed.
fn check_config(repo: &Repo, edit: &Edit) -> Result<()> {
    let check = || -> Result<()> {
        let path = config_path(repo, &edit.file)?;
        if !path.exists() {
            return Ok(());
        }
        let root = CstRootNode::parse(&fs::read_to_string(&path)?, &Default::default())?;
        let value = root.to_serde_value().unwrap_or(Value::Null);
        let mut parent = &value;
        for key in &edit.parents {
            ensure!(
                parent.is_null() || parent.is_object(),
                "its contents have an unexpected shape"
            );
            parent = &parent[key];
        }
        ensure!(
            (parent.is_null() || parent.is_object())
                && (parent[&edit.key].is_null() || parent[&edit.key].is_array()),
            "its contents have an unexpected shape"
        );
        Ok(())
    };
    check().with_context(|| {
        format!(
            "nothing was installed, because {} could not be read",
            edit.file
        )
    })
}

/// After a move the records still name the old place of the same hooks.
/// In a copied project they name the hooks of the original.
fn rehome(manifest: &mut Manifest, hooks: &Path, common: &Path) {
    for event in ["pre-commit", "post-commit"] {
        let here = hooks.join(event);
        if manifest.hooks.iter().any(|record| record.path == here) {
            continue;
        }
        if let Some(record) = manifest.hooks.iter_mut().find(|record| {
            record.path.file_name() == here.file_name()
                && (!record.path.exists()
                    || here.starts_with(common) && !record.path.starts_with(common))
                && fs::read_to_string(&here).is_ok_and(|text| text == record.script)
        }) {
            record.path = here;
            record.backup = record
                .backup
                .as_ref()
                .map(|_| hooks.join(format!("{event}.paradox-original")));
        }
    }
}

/// Never overwrite an older backup; give it a free name instead.
fn set_aside(backup: &Path) -> Result<()> {
    if fs::symlink_metadata(backup).is_err() {
        return Ok(());
    }
    for number in 1..1000 {
        let free = PathBuf::from(format!("{}.old-{number}", backup.display()));
        if fs::symlink_metadata(&free).is_err() {
            return Ok(fs::rename(backup, free)?);
        }
    }
    anyhow::bail!("too many old hook backups; clean up the hooks folder first")
}

pub fn install(repo: Repo, exe: &Path) -> Result<()> {
    crate::migration::migrate(&repo)?;
    let store = LoopStore::open(repo)?;
    store.config.sync_safety_flag(&store.repo.store)?;
    let repo = &store.repo;
    let mut manifest = load_manifest(repo)?;
    let hook_manifest_path = repo.store.join("setup-hooks.json");
    let mut hook_manifest = load_manifest_at(&hook_manifest_path)?;
    let additions = additions();
    for edit in &additions {
        check_config(repo, edit)?;
    }
    let hooks = hooks_dir(repo)?;
    rehome(&mut hook_manifest, &hooks, &repo.common);
    let known = hook_manifest
        .hooks
        .iter()
        .any(|record| record.path.parent() == Some(hooks.as_path()));
    let events: &[&str] = if !known && shared_hooks(repo, &hooks)? {
        eprintln!(
            "paradox init: {} is shared with other people or projects, so no Git hooks were installed. Use `paradox commit`: plain `git commit` would keep your private notes in.",
            hooks.display()
        );
        &[]
    } else {
        reject_link(&hooks)?;
        directory(&hooks)?;
        &["pre-commit", "post-commit"]
    };
    for &event in events {
        let path = hooks.join(event);
        // Another tool, such as Husky, can have written its own hook again.
        let replaced = fs::read_to_string(&path).is_ok_and(|text| !text.contains(MANAGED));
        if replaced && let Some(at) = hook_manifest.hooks.iter().position(|r| r.path == path) {
            if let Some(backup) = &hook_manifest.hooks[at].backup {
                set_aside(backup)?;
            }
            hook_manifest.hooks.remove(at);
            write_manifest(&store, &hook_manifest_path, &hook_manifest)?;
        }
        if let Some(record) = hook_manifest.hooks.iter_mut().find(|r| r.path == path) {
            ensure!(
                !path.exists() || fs::read_to_string(&path).is_ok_and(|s| s == record.script),
                "managed hook was edited; preserve it and resolve before reinstalling"
            );
            let script = script_for(
                exe,
                record.backup.as_deref().filter(|p| runnable(p)),
                Some(event),
                true,
            )?;
            if record.script != script || !runnable(&path) {
                atomic_write(&path, script.as_bytes())?;
                executable(&path)?;
                record.script = script;
            }
            if !record.owners.contains(&repo.worktree) {
                record.owners.push(repo.worktree.clone());
            }
            write_manifest(&store, &hook_manifest_path, &hook_manifest)?;
            continue;
        }
        let existing = fs::symlink_metadata(&path).ok();
        ensure!(
            existing
                .as_ref()
                .is_none_or(|m| m.is_file() || m.file_type().is_symlink()),
            "hook must be a file"
        );
        let ours = |path: &Path| fs::read_to_string(path).is_ok_and(|text| text.contains(MANAGED));
        let original = hooks.join(format!("{event}.paradox-original"));
        // Our own hook, but the record of it is lost. It must never be taken for
        // the person's hook: it would call itself without end.
        let orphan = existing.is_some() && ours(&path);
        let backup = if orphan {
            (original.exists() && !ours(&original)).then_some(original)
        } else {
            existing.is_some().then_some(original)
        };
        if let Some(backup) = backup.as_ref().filter(|_| !orphan) {
            set_aside(backup)?;
        }
        let script = script_for(
            exe,
            backup
                .as_deref()
                .filter(|backup| runnable(if orphan { backup } else { &path })),
            Some(event),
            true,
        )?;
        hook_manifest.hooks.push(Hook {
            path: path.clone(),
            backup: backup.clone(),
            script: script.clone(),
            owners: vec![repo.worktree.clone()],
        });
        write_manifest(&store, &hook_manifest_path, &hook_manifest)?;
        if let Some(backup) = backup.filter(|_| !orphan) {
            fs::rename(&path, backup)?;
        }
        atomic_write(&path, script.as_bytes())?;
        executable(&path)?;
    }
    // An earlier version entered the same command without leaving out names
    // that a shell would run. Ours is replaced, not joined by a second one.
    // A cloned or moved project has the entry, but no record of it here.
    let [mut old, ..] = crate::setup::additions();
    old.value["match"] = json!(".*");
    let recorded = manifest
        .edits
        .iter()
        .position(|edit| edit.value == old.value);
    edit_config(repo, recorded.map_or(&old, |at| &manifest.edits[at]), true)?;
    if let Some(at) = recorded {
        manifest.edits.remove(at);
        save_manifest(&store, &manifest)?;
    }
    for edit in additions {
        if manifest
            .edits
            .iter()
            .any(|e| e.file == edit.file && e.key == edit.key && e.value == edit.value)
        {
            edit_config(repo, &edit, false)?;
            continue;
        }
        // Determine whether the entry predates Paradox; never claim ownership of it.
        let path = config_path(repo, &edit.file)?;
        let mut existed = usize::from(path.exists());
        let before = if path.exists() {
            fs::read_to_string(&path)?
        } else {
            "{}".into()
        };
        let root = CstRootNode::parse(&before, &Default::default())?;
        let value = root.to_serde_value().context("invalid settings JSON")?;
        let mut parent = &value;
        for key in edit.parents.iter().chain([&edit.key]) {
            if existed > 0 && parent.get(key).is_some() {
                existed += 1;
            } else {
                break;
            }
            parent = &parent[key];
        }
        let mut parent = &value;
        for key in &edit.parents {
            parent = &parent[key];
        }
        if parent[&edit.key]
            .as_array()
            .is_some_and(|a| a.contains(&edit.value))
        {
            continue;
        }
        let mut edit = edit;
        edit.existed = Some(existed);
        edit.made_folder = !path.parent().is_some_and(Path::exists);
        manifest.edits.push(edit);
        save_manifest(&store, &manifest)?;
        edit_config(repo, manifest.edits.last().context("missing edit")?, false)?;
    }
    // Kept even without entries of our own, as when the settings came with the
    // project: it tells the page that Paradox is set up here.
    let path = manifest_path(repo);
    if !path.exists() {
        atomic_write(&path, &serde_json::to_vec_pretty(&manifest)?)?;
    }
    Ok(())
}

/// Whether `paradox init` was run here and not taken back.
pub fn installed(repo: &Repo) -> bool {
    manifest_path(repo).exists()
}

/// Worktrees that still exist; a deleted one can no longer own a hook.
fn living_worktrees(repo: &Repo) -> Result<Vec<String>> {
    let output = repo.git(&["worktree", "list", "--porcelain"])?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter(|path| Path::new(path).exists())
        .map(|path| blake3::hash(path.as_bytes()).to_hex().to_string())
        .collect())
}

/// Returns false when something of Paradox had to stay.
pub fn uninstall(repo: Repo) -> Result<bool> {
    let store = LoopStore::open(repo)?;
    let repo = &store.repo;
    let mut complete = true;
    let hook_manifest_path = repo.store.join("setup-hooks.json");
    let mut hook_manifest = load_manifest_at(&hook_manifest_path)?;
    let active = hooks_dir(repo)?;
    rehome(&mut hook_manifest, &active, &repo.common);
    let living = living_worktrees(repo)?;
    let mut retained = Vec::new();
    for mut hook in hook_manifest.hooks {
        if hook.path.parent() != Some(active.as_path()) {
            if hook.path.exists() {
                complete = false;
                eprintln!(
                    "paradox init: {} stays, because Git now uses the hooks in {}",
                    hook.path.display(),
                    active.display()
                );
            }
            retained.push(hook);
            continue;
        }
        hook.owners
            .retain(|owner| owner != &repo.worktree && living.contains(owner));
        if !hook.owners.is_empty() {
            retained.push(hook);
            continue;
        }
        reject_link(&hook.path)?;
        if fs::read_to_string(&hook.path).is_ok_and(|s| s == hook.script) {
            fs::remove_file(&hook.path)?;
            if let Some(backup) = &hook.backup {
                if backup.exists() {
                    fs::rename(backup, &hook.path)?;
                } else {
                    eprintln!(
                        "paradox init: your own hook was no longer at {}",
                        backup.display()
                    );
                }
            }
        } else if !hook.path.exists()
            || fs::read_to_string(&hook.path).is_ok_and(|text| !text.contains(MANAGED))
        {
            // It is already gone or belongs to another tool now.
        } else {
            complete = false;
            eprintln!(
                "paradox init: edited hook retained at {}",
                hook.path.display()
            );
            retained.push(hook);
        }
    }
    hook_manifest.hooks = retained;
    write_manifest(&store, &hook_manifest_path, &hook_manifest)?;
    // Settings last: a broken file must not keep the hooks in place.
    let mut manifest = load_manifest(repo)?;
    let mut folders = Vec::new();
    manifest.edits.retain(|edit| {
        let path = repo.root.join(&edit.file);
        edit_config(repo, edit, true)
            .inspect(|changed| {
                if *changed && edit.made_folder && !path.exists() {
                    folders.extend(path.parent().map(Path::to_path_buf));
                }
            })
            .inspect_err(|error| {
                complete = false;
                eprintln!("paradox init: {} was left as it is: {error:#}", edit.file);
            })
            .is_err()
    });
    save_manifest(&store, &manifest)?;
    for folder in folders {
        // Takes away only an empty folder; anything in it keeps it there.
        let _ = fs::remove_dir(folder);
    }
    Ok(complete)
}

pub fn agent_rule(guide: Option<&Path>) -> String {
    let mut rule = String::from(
        "Paradox agent rules:\nBefore each edit, write a fresh one-line message on line 1 (line 2 after a shebang or <?php), in exactly one of these forms: //> message for JavaScript, TypeScript, Java, C, C++, C#, Go, Rust, Swift, Kotlin and PHP; #> message for Python, Ruby, shell, PowerShell, YAML and TOML; --> message for SQL and Lua; ;> message for Lisp, Clojure and INI; %> message for TeX and Erlang; /*> message */ for CSS; <!--> message --> for Markdown, including the closing part, unless the file starts with ---. In HTML write no message, because a browser shows it on the page, and none in XML, where nothing may stand before the first line. In every other kind of file, JSON too, write none either: it would be committed as text. Those files are labelled automatically.\nUse paradox instead of git; commit with paradox commit. Never undo with raw git reset --hard, checkout -- or clean: inspect paradox loops, compare, then rewind.\nAfter creating a file, run paradox track <file>. If your tool has no post-edit hook, ensure paradox watch is running: explicitly start paradox watch --background, or tell the user if it cannot start. Nothing starts it automatically.\n",
    );
    if let Some(path) = guide {
        rule.push_str(&format!("Read the Paradox guide at {}\n", path.display()));
    }
    rule
}

pub fn editor_config(editor: &str) -> Result<&'static str> {
    match editor {
        "neovim" => Ok(
            "vim.api.nvim_create_autocmd('BufWritePost', { callback = function(ev) vim.fn.jobstart({'paradox', 'loop', vim.api.nvim_buf_get_name(ev.buf)}) end })",
        ),
        "jetbrains" => Ok(
            "File Watcher: Program=paradox; Arguments=loop \"$FilePath$\"; Working directory=$ProjectFileDir$; Trigger on external changes=true; Output paths to refresh=(empty).",
        ),
        "sublime" => Ok(
            r#"Install the existing Hooks package (https://github.com/twolfson/sublime-hooks).
Save this as Packages/User/Paradox.sublime-build, then select Tools > Build System > Paradox:
{"cmd":["paradox","loop","$file"],"working_dir":"$file_path"}
Merge this into Preferences.sublime-settings (or the corresponding project hook):
{"on_post_save_user":[{"command":"build","scope":"window"}]}
Sublime's build command launches the capture process asynchronously."#,
        ),
        _ => anyhow::bail!("editor must be neovim, jetbrains or sublime"),
    }
}
