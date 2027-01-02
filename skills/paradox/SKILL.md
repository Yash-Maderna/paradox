---
name: paradox
description: Undo for the time between commits. Paradox keeps every save of a file, so a broken edit can be taken back without losing other work. Use it when the user wants to install or set up Paradox, asks to go back to an earlier version of a file ("before you broke it", "how it was 10 minutes ago"), asks what changed recently, or when you are about to edit files in a project where Paradox is set up (its Git hook "pre-commit" mentions paradox).
license: MIT
---

# Paradox

Paradox keeps a private copy of every save of a file inside the project's Git
folder. Nothing leaves the computer. You can list the versions of a file, compare
them, and put one file back without touching any other file.

## 1. Is it ready?

```sh
paradox --help
git rev-parse --git-path hooks
```

- `paradox` is not found: go to **Install**.
- The second command prints the folder of the Git hooks. There is no file `pre-commit`
  in it, or it does not mention paradox: look into the folder `paradox` inside the one
  that `git rev-parse --git-common-dir` prints.
  - It holds a file `setup-*.json` other than `setup-hooks.json`: Paradox is set up, but
    this project shares its hooks. Go to **Before you edit**, and commit with `paradox commit` only.
  - There are saved versions but no such file: it was used here and may have been taken
    out on purpose. Say so and go to **Set up** only if the user wants it back.
  - There is no such folder: go to **Set up**.
- The second command fails: this is not a Git project. Ask before creating one.
- Both are fine: go to **Before you edit**.

## 2. Install

Ask the user first: "May I install Paradox? It downloads one program from its
GitHub releases, for your user only. It is not signed." Continue only after a yes.

macOS and Linux:

```sh
curl -fsSL https://github.com/Yash-Maderna/paradox/releases/latest/download/install.sh -o paradox-install.sh
sh paradox-install.sh
rm paradox-install.sh
```

Windows PowerShell:

```powershell
Invoke-WebRequest -UseBasicParsing https://github.com/Yash-Maderna/paradox/releases/latest/download/install.ps1 -OutFile paradox-install.ps1
powershell -ExecutionPolicy Bypass -File paradox-install.ps1
Remove-Item paradox-install.ps1
```

The script checks the download and prints where the program is. If a new terminal
is needed before `paradox` is found, use the printed full path until then, and ask
the user to run the line the script printed: editors and Claude Code call `paradox`
by its name, and save nothing until they find it. Some terminals do not read the
file named in that line. The program is normally `~/.local/bin/paradox`, on Windows
`%LOCALAPPDATA%\Programs\Paradox\paradox.exe`.

If you are not allowed to run the script, give the user the lines above to run
themselves. If it stops, show the user its message. Do not work around a failed check.

## 3. Set up a project

Ask the user first, unless they just asked for exactly this: "May I set up Paradox in
this project? It adds two Git hooks and, in `.vscode` and `.claude`, entries that save
a copy after each edit. Your own settings stay." After a yes, in the project folder:

```sh
paradox init
```

VS Code and Cursor also need the extension "Run on Save" (`emeraldwalk.runonsave`). If
the editor does not offer it, as can happen in Cursor, use the watcher below. Setting files that are new
show up in `git status`. Leave it to the user whether to commit them.

Then check it: run `paradox loop` and `paradox loop --stats`. The second one prints
how many versions are saved; 0 is normal while nothing has changed since the last
commit. Tell the user only what you saw.

## 4. Before you edit

Once the project is set up, Claude Code saves a copy after each edit with its own edit
tools. Changes by commands it runs in a terminal are not covered by that, and neither
is any other tool. They need the watcher, which saves each change whoever makes it:

```sh
paradox watch --status
paradox watch --background
```

Start it if it is not running. It stops by itself after 30 quiet minutes, so check
again when you start new work. If it cannot start, run `paradox loop` before and
after your edits, and tell the user.

After creating a file, run `paradox track <file>`. New files are not covered before
that. Never track files that hold passwords or keys.

You may put a short note on the first line of a file you edit, for example
`//> fix the total` (`#>` in Python or shell, `/*> ... */` in CSS). It becomes the name
of that version, and Paradox keeps it out of commits. Do not add one to HTML, where a
browser shows it on the page, or to XML, JSON or a kind of file not named here.

## 5. Go back

```sh
paradox loops src/cart.ts
paradox compare src/cart.ts 12 working
paradox rewind src/cart.ts 12
paradox rewind src/cart.ts undo
```

1. List the versions and find the right one. A version is a number from the list, a
   time such as `10m` or `2h`, or `HEAD` for the last commit. Prefer the number.
   The top row is normally the file as it is now, so "before the last edit" is the
   row below it. If that was the first edit since the last commit, it is `HEAD`.
2. Compare it with `working` (the file as it is now) and tell the user in plain
   words what would change.
3. Ask, unless the user already named this exact step or told you not to ask.
4. Go back. Only this file changes, and its present state is saved first.
5. Read the file to check it, and say that `undo` brings the other version back.

The user may have changed a file by hand after you did. Look for versions newer than
your own edit before you go back, also when it is about many files: go back only in the
files you changed, keep the user's lines, and tell them.

To put every file back to a time of day, `paradox rewind --at 14:30` shows the full
list and waits for `yes`. Show the user that list and get a clear yes before you
run it with `--yes`.

The user can do all this in the browser with `paradox ui`. Offer it when they want
to look around for themselves.

## 6. Take it out

Only when the user asks:

```sh
paradox watch --stop
paradox init --uninstall
```

The saved versions stay in the folder `paradox` inside the Git directory. Pass on what
the second command prints, above all that plain `git commit` now commits private notes.

To remove Paradox from the computer as well, take it out of every project first, then
delete the program `~/.local/bin/paradox` and the folder `~/.local/share/paradox` with
its licences. On Windows both are in `%LOCALAPPDATA%\Programs\Paradox`.

## Rules

- Never throw work away with `git reset --hard`, `git checkout -- <file>`,
  `git restore` or `git clean`. Use the steps above.
- Commit only when the user asks. `paradox commit -m "message"` adds every change,
  so name the files to commit only those. If it stops because a file looks like it
  holds a password or key, show the user and let them decide.
- Never edit or delete the `paradox` folder inside the Git directory.
- Paradox does not keep binary files, files over 2 MB or files that look secret.
  Say so when one of those cannot be brought back.
