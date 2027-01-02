# Paradox: full reference

Paradox keeps saved versions of single files next to Git and shows a project in
the browser. Git remains the source of truth; every Git operation uses the
installed Git.

**Status:** everything described here works and is tested on Linux, Windows and
macOS. The newest version is on the
[releases page](https://github.com/Yash-Maderna/paradox/releases/latest). How each part was accepted, with its measured
results, is in the [milestone reports](milestones) and the
[contention benchmark](../benchmarks/pending.csv).

`paradox ui` opens on
**Go back**: one file's saved versions as a timeline, compared with the file as
it is now or with another version, going back with a confirmation and an undo,
and keeping a version. The page has no timeline of all files and no `--at` yet.
The sign at the bottom left says whether saves are being kept. It reports a
problem when a changed tracked file has no saved copy after 15 seconds, or when
neither `paradox init` nor a watcher covers the project. **Fix it** saves the
current files and starts `paradox watch --background`, which stops when idle as
usual. Looking at the page never saves or sets up anything by itself.
Do not alias `git` to Paradox.

## Build on GitHub (preferred for this project)

Local editing needs no Rust, C++ tools or extra Node installation. Push this
project to GitHub and open **Actions → Build and test Paradox**. The workflow
builds and tests on GitHub's Windows, Linux and macOS machines. After a successful
run, download the matching `paradox-Windows-X64`, `paradox-Linux-X64` or macOS
artifact from that run. Extract it and run the binary locally with Git on PATH.
The macOS runner architecture is shown in the artifact name.
The Linux artifact is built on the newest Ubuntu and needs a recent system and a
processor with AVX2. Release downloads are built for older ones too.

If Windows blocks a development binary launched through Node, see the
[Windows development guide](WINDOWS_DEVELOPMENT.md) before changing settings.

Artifacts expire after seven days. The workflow supports manual runs as well as
pushes and pull requests. GitHub Actions availability and billing depend on your
repository and account; no paid build service has been enabled by this project.

A download can exist although the browser, terminal or speed checks failed. Use one
from a fully green run.

## Optional local build

For contributors who choose to compile locally, install Git and Rust stable with
rustfmt and clippy. On Windows, install Visual
Studio C++ Build Tools with the Windows SDK. Node.js builds the embedded
browser files.

```text
cd frontend
npm ci
npm run build
cd ..
cargo build --release
```

The binary is `target/release/paradox` (`paradox.exe` on Windows). It requires the
real Git executable on PATH. Shell aliases named `git` do not affect subprocess
resolution. Do not replace the Git executable with Paradox or create a `git`
executable shim pointing back to Paradox.

On Windows use `cargo build --release --target x86_64-pc-windows-msvc`.
The binary is then under `target/x86_64-pc-windows-msvc/release/`. Explicit target
selection keeps host proc macros separate from the static Windows CRT build.
Release builds use fat LTO, one codegen unit, abort-on-panic and stripped symbols.

```text
paradox status
paradox log --graph --oneline
paradox -C /path/to/repo diff
paradox git commit -m "use plain Git"
paradox --help
```

## Pass-through

Pass-through commands preserve the original operating-system arguments and inherit
stdin/stdout/stderr, environment and terminal handles. They do no repository scan
and open no loop store. Unix uses process replacement. Windows starts Git in the
same console process group, waits, and returns its exit code; its console handler
lets Git handle Ctrl+C and Ctrl+Break. Git controls colors, pagers and editors.

The global-option routing follows the [Git command reference](https://git-scm.com/docs/git).
Unknown and incomplete global options are delegated to Git for validation.
`paradox --version` prints Git's version; `paradox --help` and `paradox -h` describe
Paradox. `paradox git <args>` removes only the `git` escape token and preserves
preceding global options.

Use `paradox git commit` and `paradox git init` for pure Git behavior. Help
requests for Git's `commit` and `init` still go to Git without doing setup.
File-first commit routing recognizes explicit path syntax (a dot or path separator).
Owned command names take priority over file names. To commit a file named
`loop`, use `paradox -- loop commit -m "message"`; for a file named `commit`,
use `paradox -- commit commit -m "message"`.

Pass-through reads no Paradox configuration unless the shared store contains
`safety_enabled`. After changing the opt-in `safety_loop_commands` configuration,
run `paradox init` or another owned store command to synchronize that flag.

## Saving

```text
paradox loop src/file.ts
paradox loop
paradox loop --stats
paradox loop --gc
```

The store lives at `<git-common-dir>/paradox` (`.git/paradox` in a normal repo),
shared by worktrees and outside their working trees. It needs no `info/exclude`
entry. `paradox init` moves a legacy in-tree `.paradox` store intact; stop older
Paradox commands/watchers first. Migration refuses to overwrite a second store
and never falls back to copying and deleting its contents.

Explicit saves only consider tracked paths. A scan with no file arguments examines
the tracked set and records changed files; untracked directories are not traversed.
Secret-denylisted paths, binary files, symlinks and files above the size limit are
skipped. When a file was named, `loop` prints `X was not saved: <reason>`; a folder
means its tracked files and `.` the whole project. Repeated identical content is
deduped, and a damaged or missing copy is written again when the same content comes
back. Save errors are nonfatal and go to the bounded `<git-common-dir>/paradox/log`.

`rewind FILE undo` never uses a copy that now belongs to another, renamed file.

Copies belong to a working tree. They follow it when its folder is renamed or moved.

On contention, `loop` tries the lock for 15 ms, writes a tiny pending path marker,
and exits successfully. The lock holder drains markers using current file
contents before releasing; repeated saves coalesce. Editor saves run asynchronously.
A tracked file disappearing records a `deleted` loop without a blob. Reappearing
at the same path continues its history; rewind can restore a pre-deletion version.

### The order of the steps, and a power cut

1. The contents of a version are written to a new file, which is handed to the drive
   and only then gets its final name. The folder is handed to the drive as well.
2. Paradox waits until the drive itself has the contents. On Linux and Windows every
   file waits for that by itself (`fsync`, `FlushFileBuffers`). On macOS a single save
   waits with `F_FULLFSYNC`; many files at once are each handed over with `fsync`, and
   one `F_FULLFSYNC` of a new small file then empties the cache of the whole drive, as
   in Git's batch mode. If that fails, none of them counts, and each is saved by itself.
3. Only then does the list (SQLite) name the versions.
4. The list itself is on the drive before the command ends, on macOS with
   `F_FULLFSYNC` as well.

So the list never names a version whose contents are not on the drive. The other way
round is possible: after a power cut between steps 2 and 4, contents can lie there
that the list does not name. The command had not ended then, the file still counts as
changed, and the next look saves it. When another Paradox command is busy, `loop` only
leaves a note, and that command makes the copy just after.

A drive that says it has written something and has not can break any program's promise.
The simulated power cuts run on Linux (ext4, XFS, btrfs). For macOS the order of the
steps is checked, and for Windows only ended programs; no plug was ever pulled.

Messages use `//>`, `#>`, `-->`, `-- >`, `;>`, `%>`, `/*> message */` or
`<!--> message -->` on the first line. After `#!` and `<?php` lines it is the next
line. Closed markers must end on that line; code after a closing delimiter
is not a marker. Many kinds of file accept only their own forms:
`#>` is a note in Python but text in Markdown, and `.txt` files accept only `//>`.
In kinds that Paradox does not know, and in C-like languages, `//>`, `#>`, `/*>`
and `<!-->` all count, and that line is left out of commits.
Notes that stand together at the top are all left out of a commit, also indented and with
empty lines, `#!` or `<?php` between them; only the first names the version. Only whole,
correctly written note lines go. A line stays when the last commit already has it in that
file, in a file that is removed or renamed in the same commit, or in the commit that is
being merged, picked, rebased or reverted: it is not private any more. A note below a line
that stays is committed and named. After `merge --squash`, `reset --soft`, or when a file
is copied or taken from another branch, Paradox cannot know that, and a real first line
that looks like a note is left out. When more than one line of a file is left out, the
message says how many. Nothing in your own file changes. Output in R files (`#> [1] 3`),
`--> statement-breakpoint` in SQL and `%> @file` in MATLAB are no notes.

After a commit Paradox looks at the first 20 lines of the changed files. If a new line
looks like a note, it names the first one in each file, for up to five files, with the
command that takes it back before a push. It looks for every form at the top, below that
for `//>` everywhere and for the other forms where they are rarely anything else. It cannot look where no hook runs: after `git am`,
`git rebase --apply`, or in a clone without `paradox init`; and not into files that a Git
filter packs or whose names are not UTF-8 or contain line breaks.
In Scala and Java `//> using` is real content and is committed; so are markers
without text. An unchanged message line gets an automatic diff label instead.
JSON always gets an automatic label. No working file is edited by capture.
Loop storage requires UTF-8 paths. Repository paths containing line breaks are
refused because discovery output would be ambiguous; Git pass-through still
preserves its original operating-system arguments.

## History and rewind

```text
paradox loops src/file.ts
paradox compare src/file.ts HEAD working
paradox compare src/file.ts 10m working
paradox compare src/file.ts 12 18
paradox rewind src/file.ts 12
paradox rewind src/file.ts undo
paradox rewind src/file.ts HEAD
paradox rewind --at 14:30
paradox rewind --at 14:30 --yes
paradox pin 12
paradox unpin 12
paradox track new/file.ts
paradox untrack new/file.ts
paradox timeline
```

IDs and message substrings select versions of the named file in the current
worktree. Ambiguous messages fail with a request to use an ID. Relative times
accept seconds, minutes, hours or days (`30s`, `10m`, `2h`, `1d`), using the newest
known loop or committed version at/before that time. Only commits that changed
the file count, so committing other files never hides a newer save. The list
shows each version's number, local time, age and name, `(kept)` for a pinned one, and
the last commit as `HEAD`. It is made for reading; its form can change.
`compare` uses a unified diff, with colors on a terminal; `NO_COLOR` disables them.
The `timeline` picker lists tracked files with uncommitted changes or a net
change since `HEAD~3` (the root commit when fewer ancestors exist). Type to
filter, select with Enter, or cancel with Esc/Ctrl+C. Unborn repositories use
only eligible uncommitted paths. Raw untracked directories are ignored. The
picker holds no loop-store lock while waiting; selecting opens the same loops
view. The [M5 verification report](milestones/M5.md) records accepted
cross-platform functional, native terminal and performance results.
A comparison without selectors first captures pending edits and can therefore
be empty. Use explicit versions to inspect earlier changes.

Each rewind protects its target and records a durable `before rewind` safety
loop before replacing only the named file. If another program saves the file at that
moment, its version stays and the rewind stops. `undo` restores that safety state;
it can also undo recreating a deleted file. Binary, oversized, secret-denylisted
or linked working files cannot be safely backed up and are refused. Binary or
oversized targets are refused too, so the result remains eligible for undo. Existing
file permissions are retained; saved modes are used when recreating files on Unix.
A path with no current tracking or historical version is refused rather than
adopted or deleted by a rewind. Restoring known history remains possible after
untracking or a staged deletion.

Batch time means the most recent local occurrence of `HH:MM`; ambiguous or
nonexistent daylight-saving times are refused. The preview names every planned
restore/deletion and reports skipped unsupported or unavailable paths. Confirmation
requires typing `yes`, or `--yes`. The prompt holds no repository lock. All target
versions and safety loops are protected before any working file changes. A batch
that encounters an I/O error can finish partially; each completed file is undoable.

`track` adds eligible explicit paths without staging them. Directory enumeration
uses Git's ignore rules and happens only when requested. Registrations are stored
per worktree in `<git-common-dir>/paradox/tracked.toml`; unrelated new directories remain ignored.
`untrack` removes only explicit registration: files in `git ls-files` remain tracked.
Existing loops remain available after untracking. Git-reported renames carry loop
history to the new path, and back again when the rename is undone or the other
branch still has the old name. Otherwise branch changes do not move loops; each
loop retains its recorded commit SHA. A rename that plain Git commits before
Paradox sees it is followed the next time Paradox looks at the project, if the
branch grew from the last commit Paradox saw there. After more than 200 new commits
only the newest 200 are searched.

M3 migrates the M2 index transactionally while preserving IDs and blobs. Temporary
rewind pins recover after a crash without clearing permanent user pins. A short
per-worktree writing marker supports recovery and suppresses Paradox's own writes;
it is consumed so later external edits are captured normally. These commands
never install hooks or start a watcher.

## Setup and commits

```text
paradox init
paradox commit -m "commit all changes"
paradox commit src/a.ts src/b.ts -m "commit selected files"
paradox src/a.ts commit -m "file first"
paradox init --print-agent-rule --guide-path docs/PARADOX_AGENT_GUIDE.md
paradox init --print-editor-config neovim
paradox init --uninstall
```

Init merges an asynchronous (`isAsync: true`) `paradox loop "${file}"` command
into VS Code/Cursor's Run-on-Save settings, recommends `emeraldwalk.runonsave`,
and merges a Claude PostToolUse hook for Edit/Write/MultiEdit. Install/enable the
recommended extension in the editor for its save event to run. The AI adapter
reads JSON from stdin and passes edited file paths directly to capture without
shell interpolation. Tools without an edit hook use the manually started
watcher; init never starts it. Print-only options install nothing and
work outside a Git repository. Other snippet choices are `jetbrains` and `sublime`.

Existing editor settings, JSONC comments/trailing commas and unrelated hooks are
preserved. Git hooks honor `core.hooksPath` and run existing executable hooks
first. A hooks folder that Git tracks or that lies outside the project is shared
with others, so init leaves it alone and says so. Shared Git hooks have repository-wide ownership; editor/AI config belongs
to each worktree. Uninstall removes only matching owned entries and restores
original hooks after their last initialized worktree uninstalls. Edited managed
hooks are retained with a message. Saved versions stay after uninstall. A settings
file and its folder go too if init made them and nothing else is in them.

Commit auto-stages everything, or only the supplied paths. Git prepares the commit
normally; Paradox then strips valid message lines from the staged bytes while
preserving modes and all remaining bytes. Working files keep their message lines,
so Git can report them modified after commit. Capture failures are logged;
stripping errors, and a project folder Paradox cannot read, stop the commit to prevent
message leakage. `paradox commit
--no-verify` skips user pre-commit/commit-msg checks while still stripping; raw
`git commit --no-verify` retains Git's normal hook-bypass behavior. A normal raw
Git commit uses the installed stripping and retention hooks.

After commit, retention is evaluated per file. Keep a loop if it is newer than
that file's latest commit, belongs to its last three file-touching commits, is
under `retention_hours` (default 24), is among its newest `retention_min_loops`
(default 20), or is pinned. Unknown provenance is retained conservatively.
Unrelated commits and pulls never shorten this window. Size-cap eviction removes
oldest unpinned loops but never a file's newest loop; if protected history exceeds
the cap, Paradox warns and keeps it. Other worktrees purge their own loops.

The page, its messages and command log, Paradox's own error messages and its log
file hide passwords in remote addresses (`https://•••@host/...`). The stored address
is not changed, and commands passed on to Git, such as `paradox remote -v`, print
what Git prints.

VS Code runs the save command through a shell. Files whose name contains `$`, a
backtick or `"` are therefore left out there; the watcher and commits still save them.

A note in a file of a multi-commit `git cherry-pick`, `revert` or rebase stays in the
working file after Git made the commit. Git then sees a local change and can stop at the
next commit; remove the note line and continue.

A pull in the page previews with what was fetched last. Files that only the newly
fetched commits would overwrite are not named in that preview.

Paradox needs Git 2.31 or newer.

## Verification

All tests that execute Paradox create OS temporary repositories **outside** this
project. They never invoke Paradox on this project or an existing user repository.
Git fixtures disable global/system config and existing hooks, use fixed test-only
identities and dates, and never contact external remotes. Hook push fixtures use
disposable local bare repositories.

```text
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --locked --features paradox-cli/fault-injection
cargo test --release --test performance --locked -- --ignored --nocapture
cargo test --release --test capture_performance --locked -- --ignored --nocapture
cargo audit
```

Goal G3 in the [project brief](PROJECT_BRIEF.md) requires under 5 ms median
pass-through overhead on Linux/macOS and under 20 ms on Windows. Unix replaces
the process with `exec`; Windows has no `exec` and must spawn Git and wait to
preserve its terminal behavior and exit code. The Windows exception was accepted
on October 15, 2026.

Capture has separate accepted budgets on 50,000 tracked files: single-file saves
under 50 ms and warm scans under 500 ms on Linux/macOS; under 100 ms and 1 second
on Windows. The Windows allowance accounts for NTFS metadata, Defender and fsync
costs. Atomic blob writes, fsync, SQLite `synchronous=FULL` and repository locking
stay enabled for single saves. Many files at once are written side by side and
their index rows reach the disk together before the command or the watcher goes on.
These measurements do not isolate the cost of Defender separately.
[Capture baselines](../benchmarks/capture.csv) record every OS and enforce the
smaller of its limit and its observed median plus 50% and 1 ms scheduling variance.
Baselines never increase automatically. M4's Run-on-Save configuration uses
`isAsync: true`, so an editor save does not wait for capture.

The release test measures 201 samples of each executable per assessment, after
16 warm-up samples each, for both version and status on all three OSes. Git and
Paradox runs are interleaved with counterbalanced pair order in one test process
within each assessment. CI schedules three consecutive assessments on fresh
hosted runners, using the same precompiled release binary and Rust timing harness.
A command fails only when at least two median signed paired differences exceed
its ceiling. All three assessments always run; their raw pairs, binary hashes
and results are retained. Missing or invalid reports fail the gate. This also
covers noise affecting an entire runner, without selectively retrying failures.
Direct local release tests use three consecutive rounds in one process.
Capture performance remains a separate strict gate with no rerun voting.
[Stored baselines](../benchmarks/passthrough.csv) also catch
regressions: the ceiling is the smaller of the OS limit and the recorded baseline
plus 50% and 1 ms scheduling allowance. Point observations are recorded separately;
the allowance and two-of-three rule absorb shared-runner noise. OS thresholds
currently remain 5 ms for Linux/macOS and 20 ms for Windows; baselines do not
increase automatically.
New [pass-through observations](../benchmarks/passthrough-observations.csv) and
[capture observations](../benchmarks/capture-observations.csv) record later results,
including failures, separately from the reviewed gate baselines. Full raw
pass-through pairs are retained in each CI run's assessment artifacts.

During development, a performance or memory overage under 10% may receive a
documented exception once all functional tests pass. Record the original limit,
measurement, percentage miss, reason and new OS-specific threshold and baseline;
CI must still reject subsequent baseline regressions. Larger misses and any
safety/durability tradeoff require the owner's decision. Test runs never adjust
their own limits, and an exception cannot waive a functional failure.

On macOS, FSEvents and local-timezone framework calls load on demand. Ordinary
Git pass-through therefore avoids initializing those frameworks. The native
watcher and timezone algorithms remain unchanged. The focused patches for
`fsevent-sys` 4.1.0, `notify` 8.2.0 and `iana-time-zone` 0.1.65 are retained with
their upstream licenses under `vendor/`. Dependency updates must
preserve those patches or replace them with an upstream equivalent; CI checks
framework dependencies, native behavior and timing. The lockfile pins the tested
versions. These patches do not change Linux or Windows native implementations.

CI uses Windows, Linux and the fixed macOS 15 ARM64 runner, with the same strict
macOS limits and stored baselines. The [M4 report](milestones/M4.md) retains
failed measurements from the floating macOS runner and the fixed-host checks.
A local Windows test run is not
evidence that those remote jobs have run. Terminal interaction and signal delivery
also need platform-specific verification; captured output tests alone cannot
establish all interactive behavior.

To measure a downloaded binary on a machine with Node.js already available,
without a compiler, run:

```text
node scripts/benchmark_host.mjs /absolute/path/to/paradox
```

This script also uses a new temporary repository outside the project and removes
that repository on exit. It enforces the same stored per-OS ceiling.

## Rebase with notes

Rebase conflict continuation has one safety restriction: remove any first-line
note from each resolved working file and stage it again before using
Continue. The browser page and `paradox rebase --continue` check this; plain
`git rebase --continue` commits what was staged, including a marker. So does plain
`git am --continue`; `paradox am --continue` stops first, if the note stands at the very top. In the `edit` step of
`git rebase -i`, commit with `--amend` before you continue. They refuse a file with a note without changing files or the
index, because Git requires working/index equality and may select its commit
tree before running commit hooks. A rebase `prepare-commit-msg` hook that changes
what is staged also stops the browser page; that user hook may already
have changed the index, so inspect `git diff --cached` before continuing in the
terminal. Marker-free resolutions retain native hooks and rejection behavior.

## Watcher

The [watcher](milestones/M4.5-watch.md) covers agents/tools with no edit
hook. Start it explicitly with `paradox watch` or `paradox watch --background`;
stop it with Ctrl+C or `paradox watch --stop`, and inspect it with `--status`.
It is never automatic and never installed as a service. Idle sessions stop after
30 minutes by default; set `watch_idle_minutes = 0` in `<git-common-dir>/paradox/config.toml` to
disable idle exit. Only folders with tracked files are watched, never
`node_modules`, `target`, `dist`, `build`, `out` or `.next`, and no files that
`.gitignore` names; `--status` says how many tracked files that leaves out, and
`paradox loop` still saves them. There is a
300 ms per-file debounce. When more than 50 files change at once, such as on a
branch switch, saving them starts after one quiet second, at the latest after
eight, and goes on in groups, for a very big change up to several minutes. What you
save yourself meanwhile goes first. A version that is overwritten before its turn is
not kept. Linux users get an exact
coverage warning if the inotify watch limit is too low; `--status` repeats it. Raise
`fs.inotify.max_user_watches` with `sysctl` as the warning describes.
A file that changes all the time is still saved every few seconds, and stopping
first saves what is waiting. The session ends when its project folder is moved.
What was changed before the start is saved first.
One watcher runs per repository; it does not watch the other worktrees, and files
of a submodule are saved only by running Paradox inside that submodule.
Stop it before you eject a drive: on Linux and macOS a running watcher holds it.
A file that another program holds for a moment is tried again for about a minute.
Windows and macOS can miss changes when many come at once, so the other files in a
changed folder are checked there as well.

A USB stick formatted as FAT or exFAT has no protection against a power cut: what
was saved just before can be lost or damaged there, the versions as well.

Background notices go to `<git-common-dir>/paradox/watch-output.log`; capture errors go to
`<git-common-dir>/paradox/log`. See the [M4.5 verification report](milestones/M4.5.md).
