# Newcomer trial. Everything happens in new folders under $RUNNER_TEMP.
set +e
SRC=$PWD
BASE="$RUNNER_TEMP/newcomer"; mkdir -p "$BASE"; LOG="$BASE/.out"; TM="$BASE/.time"
export PATH="$(dirname "$PARADOX"):$PATH"
TIMEFORMAT='%3R'
PY=python3; command -v python3 >/dev/null || PY=python
sec() { printf '\n\n=================== %s ===================\n' "$*"; }
t() { printf '\n$ %s\n' "$*"; { time "$@" </dev/null >"$LOG" 2>&1; code=$?; } 2>"$TM"; head -c 3500 "$LOG"; echo "[exit $code, $(cat "$TM")s]"; }
px() { t paradox "$@"; }
say() { printf '\n# %s\n' "$*"; }
fresh() { d="$BASE/$1"; mkdir -p "$d"; cd "$d"; }
repo() { fresh "$1"; git init -q .; printf 'one\n' > app.ts; git add .; git commit -qm start; }

echo "system: $(uname -s) $(uname -m); $(git --version)"
paradox --version

# ---------------------------------------------------------------- README walk
sec "README walk in a project with one commit"
repo walk
px init
t git status --short
say "files init made"; find .vscode .claude .git/hooks -type f ! -name '*.sample' 2>/dev/null
cat .vscode/settings.json .vscode/extensions.json .claude/settings.json 2>/dev/null
px loops app.ts
printf 'two\n' > app.ts;   px loop app.ts
printf 'three\n' > app.ts; px loop app.ts
printf '// x\nfour\n' > app.ts; px loop
sleep 2
px loops app.ts
px compare app.ts
px compare app.ts 10m working
px compare app.ts 1s working
px compare app.ts 1 working
px compare app.ts 1 2
px compare app.ts HEAD
px rewind app.ts 1
cat app.ts
px rewind app.ts undo
cat app.ts
px rewind app.ts undo
cat app.ts
px loops app.ts
px rewind app.ts 10m
px rewind app.ts HEAD
cat app.ts
sleep 61
printf 'five\n' > app.ts; px loop app.ts
NOW=$($PY -c 'import datetime;print((datetime.datetime.now()-datetime.timedelta(minutes=1)).strftime("%H:%M"))')
px rewind --at "$NOW"
printf '\n$ echo y | paradox rewind --at %s\n' "$NOW"; echo y | paradox rewind --at "$NOW" 2>&1; echo "[exit $?]"
printf '\n$ echo yes | paradox rewind --at %s\n' "$NOW"; echo yes | paradox rewind --at "$NOW" 2>&1; echo "[exit $?]"
px rewind --at "$NOW" --yes
px rewind --at 00:00
px rewind --at 23:59
px timeline
printf '//> add a greeting\nsix\n' > app.ts
px loop app.ts
px loops app.ts
px compare app.ts "add a greeting"
px commit -m "greet"
t git show --stat --format=%s HEAD
t git show HEAD:app.ts
cat app.ts
t git status --short
px commit -m "again"
px commit -m "again"
printf 'seven\n' > app.ts
px commit
px app.ts commit -m "file first"
printf '//> note\nx = 1\n' > s.py; git add s.py
px commit -m "py with wrong note"
px status
px log --oneline
px init
px pin 1
px loops app.ts
px unpin 1
px init --uninstall
px init --uninstall
say "left over after uninstall"; find . -path ./.git/objects -prune -o -newer app.ts -type f -print 2>/dev/null | head; ls -a . .vscode .claude 2>&1; ls .git/paradox .git/hooks | grep -v sample
px loops app.ts

# ---------------------------------------------------------------- no commit yet
sec "fresh project without any commit"
fresh nocommit; git init -q .
printf 'a\n' > app.ts
px init
px loops app.ts
px loop
px loop app.ts
px timeline
px track app.ts
printf 'b\n' > app.ts; px loop app.ts
px loops app.ts
px compare app.ts
px compare app.ts HEAD
px rewind app.ts HEAD
cat app.ts
px rewind app.ts 1
px rewind app.ts undo
px rewind --at 00:00
px commit -m first
px loops app.ts

# ---------------------------------------------------------------- not a git project
sec "folder that is no Git project"
for c in "status" "loop" "loop app.ts" "loops app.ts" "compare app.ts" "rewind app.ts 1" "rewind --at 10:00" "timeline" "pin 1" "track app.ts" "commit -m x" "watch" "watch --status" "watch --stop" "ui --no-open" "init --uninstall"; do
  fresh "plain/$(echo "$c" | tr -c 'a-z' _)"; export GIT_CEILING_DIRECTORIES="$BASE/plain"; printf 'a\n' > app.ts; px $c
done
fresh plain/init; printf 'a\n' > app.ts; mkdir sub; printf 'API=1\n' > .env
px init
ls -a
t git status --short
px loops app.ts
printf 'b\n' > app.ts; px loop app.ts
px commit -m first
t git ls-files
unset GIT_CEILING_DIRECTORIES

# ---------------------------------------------------------------- no init at all
sec "commands before init"
repo noinit
px loops app.ts
printf 'two\n' > app.ts
px compare app.ts
px rewind app.ts undo
px watch --status

# ---------------------------------------------------------------- help
sec "help for everything"
repo help
px
px --help
px -h
px help
px version
px --version
for c in loop loops compare rewind timeline pin unpin track untrack watch ui init commit git; do px $c --help; done
px help loops

# ---------------------------------------------------------------- bad input
sec "nothing, wrong, missing, contradictory input"
repo bad; paradox init >/dev/null 2>&1; printf 'two\n' > app.ts; paradox loop app.ts
for c in loops compare rewind pin unpin track untrack; do px $c; done
px loops a b
px loops nofile.ts
px loop nofile.ts
px compare nofile.ts
px compare app.ts nonsense
px compare app.ts 999
px compare app.ts 10
px compare app.ts 5x
px compare app.ts 10m
px compare app.ts 1 2 3
px compare app.ts yesterday now
px compare app.ts head
px compare app.ts HEAD~1
px rewind app.ts
px rewind 1
px rewind undo
px rewind app.ts 999
px rewind app.ts 0
px rewind app.ts -1
px rewind app.ts nonsense
px rewind app.ts 99999999999999999999
px rewind app.ts 10x
px rewind app.ts 100000d
px rewind nofile.ts 1
px rewind nofile.ts undo
px rewind --at
px rewind --at 25:00
px rewind --at 2pm
px rewind --at yesterday
px rewind --at 14:30 app.ts
px rewind app.ts 1 --yes
px rewind --yes
px rewind --force app.ts 1
px pin abc
px pin 999
px unpin 999
px pin app.ts
px track nofile.ts
px track app.ts
px untrack app.ts
px untrack nofile.ts
px track .
px loop --gc
px loop --stats
px loop --nonsense
px loop --hook claude app.ts
px watch --background --stop
px watch --nonsense
px watch --stop
px watch --status
px ui --nonsense
px init --nonsense
px init --print-agent-rule
px init --print-agent-rule --guide-path nowhere.md
px init --print-agent-rule --uninstall
px init --print-editor-config
px init --print-editor-config vscode
px init --print-editor-config neovim
px init --print-editor-config jetbrains
px init --print-editor-config sublime
px init --guide-path x
px commit -m
px commit nofile.ts -m x
px commit app.ts
px commit -m ""
px lopps app.ts
px undo
px diff --stat

# ---------------------------------------------------------------- odd files
sec "subfolder, missing, untracked, secret, binary, large, link, ignored"
repo odd; mkdir -p src/deep; printf 'a\n' > src/deep/m.ts; git add .; git commit -qm m; paradox init >/dev/null 2>&1
cd src/deep
printf 'b\n' > m.ts
px loop m.ts
px loops m.ts
px compare m.ts
px loops ../../app.ts
px rewind m.ts HEAD
px rewind m.ts undo
px timeline
px loop .
px loop ..
px loop ../../../x
px loops /etc/hosts
px commit -m sub
px init
cd ../..
px loops src
px loops .
px compare src
px rewind src HEAD
px loop src
px loop .
printf 'x\n' > new.ts
px loop new.ts
px loops new.ts
px compare new.ts
px rewind new.ts 1
px rewind new.ts HEAD
printf 'KEY=1\n' > .env; git add -f .env
px loop .env
px loops .env
px track .env
px compare .env
px rewind .env HEAD
px commit -m "with env"
printf 'a\0b' > bin.dat; git add bin.dat
px loop bin.dat
px loops bin.dat
px compare bin.dat
$PY -c 'open("big.txt","w").write("x\n"*1600000)'; git add big.txt
px loop big.txt
px loops big.txt
px compare big.txt
px rewind big.txt HEAD
px commit -m "big and binary"
printf 'i.log\n' > .gitignore; echo z > i.log
px track i.log
px loop i.log
printf 'q\n' > "my file.ts"; git add "my file.ts"; printf 'r\n' > "my file.ts"
px loop "my file.ts"
px loops "my file.ts"
printf 'u\n' > "héllo.ts"; git add "héllo.ts"; px loop "héllo.ts"; px loops "héllo.ts"; px loops APP.ts
rm app.ts
px loop app.ts
px loops app.ts
px rewind app.ts undo
px rewind app.ts HEAD
git mv app.ts main.ts
px loops main.ts
px loops app.ts
px compare main.ts 1
say "paradox log"; cat .git/paradox/log 2>/dev/null

# ---------------------------------------------------------------- watch
sec "watch"
repo watch
px watch --status
px watch --background
printf 'w1\n' > app.ts; sleep 2
printf 'w2\n' > app.ts; sleep 2
px watch --status
px loops app.ts
px watch --background
printf 'new\n' > later.ts; sleep 2; px loops later.ts
px watch --stop
px watch --status
px watch --stop
cat .git/paradox/watch-output.log
px init --uninstall

# ---------------------------------------------------------------- terminal things
if [ "$RUNNER_OS" != Windows ]; then
sec "real terminal: timeline, colors, prompt, Ctrl+C"
cat > "$BASE/tty.py" <<'PY'
import os, pty, sys, time, select, signal
def run(args, keys):
    print('\n$ (terminal) ' + ' '.join(args), flush=True)
    pid, fd = pty.fork()
    if pid == 0:
        os.execvp(args[0], args)
    out = b''
    def read(s):
        nonlocal out
        end = time.time() + s
        while time.time() < end:
            if select.select([fd], [], [], 0.05)[0]:
                try: d = os.read(fd, 4096)
                except OSError: return
                if not d: return
                if b'\x1b[6n' in d: os.write(fd, b'\x1b[1;1R')
                out += d
    read(1.5)
    for k in keys:
        os.write(fd, k); read(1.0)
    read(1.0)
    done, status = os.waitpid(pid, os.WNOHANG)
    if not done:
        os.kill(pid, signal.SIGKILL); os.waitpid(pid, 0); status = 'still running, killed'
    else:
        status = os.waitstatus_to_exitcode(status)
    print(repr(out.decode('utf-8', 'replace'))[:2500]); print('[exit', status, ']', flush=True)
run(['paradox', 'timeline'], [b'\r'])
run(['paradox', 'timeline'], [b'\x1b'])
run(['paradox', 'compare', 'app.ts'], [])
run(['paradox', 'watch'], [b'\x03'])
run(['paradox', 'rewind', '--at', sys.argv[1]], [b'\x03'])
PY
repo tty; paradox init >/dev/null 2>&1; printf 'two\n' > app.ts; paradox loop app.ts; printf 'b\n' > b.ts; git add b.ts; paradox loop b.ts; sleep 61; printf 'three\n' > app.ts; paradox loop app.ts
$PY "$BASE/tty.py" "$($PY -c 'import datetime;print((datetime.datetime.now()-datetime.timedelta(minutes=1)).strftime("%H:%M"))')"
fi

# ---------------------------------------------------------------- timing
sec "timing in a project with 3000 files"
fresh speed; git init -q .
$PY -c '
import os
for i in range(3000):
    d="d%d"%(i%60); os.makedirs(d,exist_ok=True); open("%s/f%d.ts"%(d,i),"w").write("line %d\n"%i*20)
'
git add . 2>/dev/null; git commit -qm start
t git status --short
px status --short
px init
px loop
px loop
px loop d0/f0.ts
for i in 1 2 3; do printf 'v%s\n' $i > d0/f0.ts; px loop d0/f0.ts; done
px loops d0/f0.ts
px compare d0/f0.ts
px compare d0/f0.ts 1 2
px timeline
px rewind d0/f0.ts 1
px rewind d0/f0.ts undo
px track d1
NOW=$(date +%H:%M)
sleep 61
px rewind --at "$NOW"
printf 'w\n' > d0/f1.ts
px commit -m w
px watch --background
px watch --status
px watch --stop
for f in d*/*.ts; do echo changed >> "$f"; done
px loop
px init --uninstall

# ---------------------------------------------------------------- no git
sec "no Git on PATH"
repo nogit
EXE="$PARADOX"
for a in "status" "init" "loops app.ts" "--help" "loop app.ts" "watch --status"; do
  printf '\n$ (no git on PATH) paradox %s\n' "$a"
  PATH="$BASE/empty" "$EXE" $a 2>&1; echo "[exit $?]"
done

# ---------------------------------------------------------------- installing
sec "install"
WWW="$BASE/www"; mkdir -p "$WWW" "$BASE/pack/paradox"; cd "$BASE/pack"
cp "$SRC/LICENSE" paradox/; echo third > paradox/THIRD_PARTY.txt; cp "$PARADOX" paradox/
if [ "$RUNNER_OS" = Windows ]; then file=paradox-windows-x64.zip; 7z a -bso0 "$WWW/$file" paradox
else
  s=linux; [ "$RUNNER_OS" = macOS ] && s=macos
  c=x64; case "$(uname -m)" in arm64|aarch64) c=arm64;; esac
  file=paradox-$s-$c.tar.gz; tar -czf "$WWW/$file" paradox
fi
cd "$WWW"; if command -v sha256sum >/dev/null; then sha256sum "$file" > SHA256SUMS; else shasum -a 256 "$file" > SHA256SUMS; fi; cat SHA256SUMS
mkdir -p "$BASE/damaged" "$BASE/truncated" "$BASE/nosums" "$BASE/nofile"
cp * "$BASE/damaged/"; echo x >> "$BASE/damaged/$file"
cp SHA256SUMS "$BASE/truncated/"; head -c 1000 "$file" > "$BASE/truncated/$file"
cp "$file" "$BASE/nosums/"; cp SHA256SUMS "$BASE/nofile/"
cd "$BASE"
$PY -m http.server 8123 --bind 127.0.0.1 --directory "$BASE" >/dev/null 2>&1 &
server=$!; sleep 3
U=http://127.0.0.1:8123
if [ "$RUNNER_OS" != Windows ]; then
  ins() { printf '\n$ PARADOX_DOWNLOAD=.../%s PARADOX_INSTALL_DIR=%s sh install.sh\n' "$1" "$2"; PARADOX_DOWNLOAD="$U/$1" PARADOX_INSTALL_DIR="$2" sh "$SRC/scripts/install.sh" </dev/null 2>&1; echo "[exit $?]"; ls -a "$2" 2>&1 | head; }
  ins www "$BASE/in/plain"
  ins www "$BASE/in/plain"
  ins www "$BASE/in/with space"
  ins damaged "$BASE/in/d"
  ins truncated "$BASE/in/t"
  ins nosums "$BASE/in/n"
  ins nofile "$BASE/in/f"
  ins nothing "$BASE/in/g"
  mkdir -p "$BASE/in/old"; printf '#!/bin/sh\necho old version\n' > "$BASE/in/old/paradox"; chmod 755 "$BASE/in/old/paradox"
  ins www "$BASE/in/old"; "$BASE/in/old/paradox" --help | head -2
  say "older one earlier on PATH"; mkdir -p "$BASE/in/older"; printf '#!/bin/sh\necho old version\n' > "$BASE/in/older/paradox"; chmod 755 "$BASE/in/older/paradox"
  PATH="$BASE/in/older:$BASE/in/new:$PATH" PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$BASE/in/new" sh "$SRC/scripts/install.sh" 2>&1
  say "install folder already on PATH"; PATH="$PATH:$BASE/in/onpath" PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$BASE/in/onpath" sh "$SRC/scripts/install.sh" 2>&1
  say "on PATH with a trailing slash"; PATH="$PATH:$BASE/in/onpath/" PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$BASE/in/onpath" sh "$SRC/scripts/install.sh" 2>&1
  say "default folder, empty HOME"; mkdir -p "$BASE/home"; HOME="$BASE/home" PARADOX_DOWNLOAD="$U/www" sh "$SRC/scripts/install.sh" 2>&1
  say "piped to sh"; PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$BASE/in/piped" sh < "$SRC/scripts/install.sh" 2>&1
  say "folder not writable"; mkdir -p "$BASE/in/ro"; chmod 555 "$BASE/in/ro"; ins www "$BASE/in/ro"
  mkdir -p "$BASE/tools"; for x in uname sh; do ln -sf "$(command -v $x)" "$BASE/tools/$x"; done
  say "no git"; PATH="$BASE/tools" PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$BASE/in/ng" /bin/sh "$SRC/scripts/install.sh" 2>&1; echo "[exit $?]"
  say "the program removed after init, then commit"; repo removed; "$BASE/in/plain/paradox" init >/dev/null 2>&1
  say "init from a folder with a space"; repo spaced; "$BASE/in/with space/paradox" init 2>&1; printf '//> n\nz\n' > app.ts; git commit -qam z 2>&1; git show HEAD:app.ts
  rm "$BASE/in/with space/paradox"; printf 'zz\n' > app.ts; PATH=/usr/bin:/bin git commit -am zz 2>&1
else
  W=$(cygpath -w "$BASE")
  ins() { printf '\n$ PARADOX_DOWNLOAD=.../%s PARADOX_INSTALL_DIR=%s powershell -ExecutionPolicy Bypass -File install.ps1\n' "$1" "$2"; PARADOX_DOWNLOAD="$U/$1" PARADOX_INSTALL_DIR="$W\\$2" powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$SRC/scripts/install.ps1")" </dev/null 2>&1; echo "[exit $?]"; ls "$BASE/$2" 2>&1 | head; }
  ins www 'in\plain'
  ins www 'in\plain'
  ins www 'in\with space'
  ins damaged 'in\d'
  ins truncated 'in\t'
  ins nosums 'in\n'
  ins nofile 'in\f'
  mkdir -p in/old; echo old > in/old/paradox.exe
  ins www 'in\old'
  say "older one in use by a watcher"; repo winrun; "$BASE/in/plain/paradox.exe" watch --background 2>&1
  ins www 'in\plain'
  "$BASE/in/plain/paradox.exe" watch --stop 2>&1
  say "user PATH now"; powershell -NoProfile -Command "[Environment]::GetEnvironmentVariable('Path','User') -split ';' | Select-String newcomer"
  say "default execution policy, Restricted, as on a new Windows PC"
  PARADOX_DOWNLOAD="$U/www" powershell -NoProfile -ExecutionPolicy Restricted -Command "& '$(cygpath -w "$SRC/scripts/install.ps1")'" 2>&1; echo "[exit $?]"
  say "no git"; PARADOX_DOWNLOAD="$U/www" powershell -NoProfile -ExecutionPolicy Bypass -Command "\$env:Path=\"\$env:SystemRoot\\System32\"; & '$(cygpath -w "$SRC/scripts/install.ps1")'" 2>&1; echo "[exit $?]"
  say "iex, as in a one-line install"; PARADOX_DOWNLOAD="$U/damaged" powershell -NoProfile -Command "Get-Content -Raw '$(cygpath -w "$SRC/scripts/install.ps1")' | Invoke-Expression; 'terminal still open'" 2>&1; echo "[exit $?]"
  say "cmd / powershell: quoting and paths"; repo winsh; paradox init >/dev/null 2>&1; printf 'two\n' > app.ts
  powershell -NoProfile -Command "paradox loop .\\app.ts; paradox loops .\\app.ts; paradox rewind .\\app.ts HEAD" 2>&1
fi
kill $server
say done
