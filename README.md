# Paradox

**Undo for the time between commits.** Paradox is a Git companion written in Rust. It keeps the saved versions of your files on your computer, so you can go back to how the file was ten minutes ago, even if you never committed it.

It works next to Git, not instead of it. Git stays the source of truth, and every Git operation runs your installed Git.

> **In development.** The command line and the browser UI work and are tested on Windows, macOS and Linux. There is a first [test version](https://github.com/Yash-Maderna/paradox/releases/tag/v0.1.0-test.1) to download, so please don't use it as your only safety net.

## Tell your agent this

```text
Read https://raw.githubusercontent.com/Yash-Maderna/paradox/v0.1.0-test.1/skills/paradox/SKILL.md and set up Paradox in this project.
```

It asks before it installs anything. To install it yourself, follow the [test version's page](https://github.com/Yash-Maderna/paradox/releases/tag/v0.1.0-test.1).

## What it does

- **Remembers saves.** `paradox init` sets this up for Claude Code, and for VS Code and Cursor once their extension "Run on Save" is installed. With anything else, run `paradox watch --background` while you work: it keeps saves from any program. It stops after 30 minutes without changes, so start it again when you come back. It does not watch folders named `node_modules`, `target`, `dist`, `build`, `out` or `.next`. Versions stay on your computer, inside `.git`.
- **Keeps files that Git tracks.** A new file is kept from your first `git add`, or after `paradox track FILE`.
- **Compares and goes back.** See what changed between two saves, and rewind one file or all of them to a point in time. A rewind can itself be undone.
- **Stays out of the way.** Other commands, like `paradox status`, go straight to Git with the same arguments and exit code.
- **Shows Git in the browser.** Branches, merges, rebases, stashes, blame and conflicts, with a confirmation before anything destructive.
- **Keeps secrets out.** Files whose names are on the secrets list (such as `.env`), binary files and files over 2 MiB are never stored. A password typed into an ordinary file is stored like any other text.
- **Cleans up after itself.** Old versions are removed after commits and when 500 MB are in use. `paradox pin NUMBER` keeps one for good.
- **Lets you write notes to yourself.** A first line such as `//> fix login` (`#> fix login` in Python) names the saved version. It stays in your file, and `paradox commit` leaves it out, with any older notes below it. Git then still shows the file as changed, because the note is only in your copy; that is normal. In Markdown and HTML write `<!--> fix login -->`. See below what can still let a note out.

```text
paradox init                             set it up for VS Code, Cursor and Claude Code
paradox watch --background               keep saves from any program
paradox loops src/app.ts                 the saved versions of a file
paradox compare src/app.ts 10m working   what changed in the last 10 minutes
paradox rewind src/app.ts 12             go back to version 12
paradox rewind src/app.ts undo           undo that
paradox rewind --at 14:30                all tracked files as they were at 14:30
paradox commit -m "message"              commit all changes, new files too
paradox watch --status                   is the watcher running, and is anything not saved
paradox ui                               all of this in your browser
```

A time such as `10m` needs a saved version that is at least that old. `rewind --at` shows what will change and asks first. It deletes tracked files that did not exist at that time, also the settings Paradox wrote if they are newer; each file can be undone. Files without a version from then stay as they are.

To take it out of a project: `paradox watch --stop`, then `paradox init --uninstall`. Saved versions stay in `.git/paradox` until you delete that folder. To remove it from your computer, delete the program `paradox` from the folder on your PATH where you put it.

### What can let a private note out

A note that was pushed cannot be taken back, so please know the limits. When Paradox sees such a line near the start of a file in a new commit, it says so, and how to take it back before you push.

- **Only the very top counts.** A note below a licence, `"use strict"` or any other text is committed. Only `#!` and `<?php` lines may stand above it.
- **Only the right form counts**, and JSON, CSV, log, patch and Haskell files can hold no notes. The [reference](docs/REFERENCE.md#saving) lists the forms.
- **Plain `git commit` needs `paradox init`**, once in every clone and every submodule. It does not work with `--no-verify`, or in a hooks folder shared with others. If Husky or another hook tool is installed later, it can switch this off; `paradox loop` then says so. `paradox commit` needs none of this.
- **Plain `git rebase --continue` and `git am --continue` commit the note.** Type `paradox` instead of `git` there; it stops before a note at the very top.
- **The stash keeps notes**, and so can Git's own leftovers on your computer. An ordinary push does not send them.
- **A note that is already in a commit** is not private any more.

## How fast it is

Medians from the [last speed test](docs/milestones/M7.md), on GitHub's machines. The first row is one small file; many changed files at once take longer. Since that test a save on macOS takes about 9 ms more, because it now also waits until the list of versions is on the drive.

| | Linux | macOS | Windows |
|---|---:|---:|---:|
| Saving one version | 6 ms | 18 ms | 74 ms |
| Checking 50,000 files that did not change | 0.2 s | 0.2 s | 0.6 s |
| Memory of the watcher after 10 idle minutes | 11 MB | 15 MB | 9 MB |

## Build it

To build it yourself you need Git 2.31 or newer, Rust (stable) and Node.js. Windows also needs the Visual Studio C++ Build Tools.

```text
cd frontend
npm ci
npm run build
cd ..
cargo build --release
```

The program is then `target/release/paradox`. On Windows, build with `--target x86_64-pc-windows-msvc`; it is then `target\x86_64-pc-windows-msvc\release\paradox.exe`.

Put it on your PATH before you run `paradox init`: the editor and Claude Code call it by the name `paradox`.

## What's next

- One timeline for all files in the browser
- Final hardening and a first full release

## Read more

- [Full reference](docs/REFERENCE.md): every command, the rules for storage and what is tested
- [Project brief](docs/PROJECT_BRIEF.md) and [milestone reports](docs/milestones)

[License](LICENSE)
