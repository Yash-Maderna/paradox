# Newcomer trial, second pass. Everything happens in new folders under $RUNNER_TEMP.
set +e
SRC=$PWD
BASE="$RUNNER_TEMP/newcomer2"; mkdir -p "$BASE"; LOG="$BASE/.out"; TM="$BASE/.time"
export PATH="$(dirname "$PARADOX"):$PATH"
TIMEFORMAT='%3R'
PY=python3; command -v python3 >/dev/null || PY=python
sec() { printf '\n\n=================== %s ===================\n' "$*"; }
t() { printf '\n$ %s\n' "$*"; { time "$@" </dev/null >"$LOG" 2>&1; code=$?; } 2>"$TM"; head -c 2500 "$LOG"; echo; echo "[exit $code, $(cat "$TM")s, $(wc -l < "$LOG") lines]"; }
px() { t paradox "$@"; }
say() { printf '\n# %s\n' "$*"; }
fresh() { d="$BASE/$1"; mkdir -p "$d"; cd "$d"; }
repo() { fresh "$1"; git init -q .; git config core.autocrlf false; printf 'one\n' > app.ts; git add .; git commit -qm start; }
hm() { date +%H:%M; }
nextmin() { sleep $((61 - 10#$(date +%S))); }

sec "README only: save twice, no loop, no watch, no hook"
repo readme; paradox init >/dev/null 2>&1
printf 'good idea\n' > app.ts; sleep 1; printf 'broken\n' > app.ts
px loops app.ts
px rewind app.ts 1
cat app.ts

sec "a batch that works, and its undo"
repo batch; printf 'b1\n' > b.ts; git add b.ts; git commit -qm b; paradox init >/dev/null 2>&1
printf 'a-good\n' > app.ts; printf 'b-good\n' > b.ts; paradox loop
nextmin; AT=$(hm); nextmin
printf 'a-bad\n' > app.ts; printf 'b-bad\n' > b.ts; printf 'new\n' > c.ts; git add c.ts; paradox loop
t date
px loops app.ts
printf '\n$ paradox rewind --at %s   (answer: n)\n' "$AT"; echo n | paradox rewind --at "$AT" 2>&1; echo "[exit $?]"
printf '\n$ paradox rewind --at %s   (answer: YES)\n' "$AT"; echo YES | paradox rewind --at "$AT" 2>&1; echo "[exit $?]"
printf '\n$ paradox rewind --at %s   (answer: yes)\n' "$AT"; echo yes | paradox rewind --at "$AT" 2>&1; echo "[exit $?]"
px rewind undo
px rewind --undo
px rewind --at undo

if [ "$RUNNER_OS" != Windows ]; then
sec "time zone: India, UTC+5:30"
repo tz; paradox init >/dev/null 2>&1
export TZ=Asia/Kolkata
printf 'good\n' > app.ts; paradox loop app.ts
nextmin; printf 'bad\n' > app.ts; paradox loop app.ts
t date
px loops app.ts
say "type the time shown in the list for the good version"
SHOWN=$(paradox loops app.ts | awk '$1==1{print substr($2,12,5)}')
px rewind --at "$SHOWN"
unset TZ
fi

sec "a project of 300 files with no history: batch preview"
fresh flood; git init -q .; for i in $(seq 1 300); do echo $i > f$i.ts; done; git add . 2>/dev/null; git commit -qm s; paradox init >/dev/null 2>&1
px rewind --at 00:00

sec "every file changed at once, 3000 files"
fresh speed; git init -q .; git config core.autocrlf false
$PY -c '
import os
for i in range(3000):
    d="d%d"%(i%60); os.makedirs(d,exist_ok=True); open("%s/f%d.ts"%(d,i),"w").write("line %d\n"%i*20)
'
git add . 2>/dev/null; git commit -qm start
px init
px loop
for f in d*/*.ts; do echo c1 >> "$f"; done
px loop
for f in d*/*.ts; do echo c2 >> "$f"; done
px loop
for f in d0/*.ts; do echo c3 >> "$f"; done
say "50 files changed"; px loop
for f in d*/*.ts; do echo c4 >> "$f"; done
t git add -A

sec "commit speed, small project"
repo cs
echo a >> app.ts; t git commit -qam plain
echo b >> app.ts; px commit -m paradox
paradox init >/dev/null 2>&1; git add -A; git commit -qm cfg
echo c >> app.ts; t git commit -qam hooked
echo d >> app.ts; px commit -m paradox2

sec "a timeline in a real terminal"
if [ "$RUNNER_OS" != Windows ]; then
cat > "$BASE/drive_pty.py" <<'PY'
import os, pty, sys, time, select, signal, re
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
                except OSError: time.sleep(0.05); return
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
run(['paradox', 'timeline'], [b'zzz', b'\r', b'\x1b'])
run(['paradox', 'compare', 'app.ts', '1'], [])
run(['paradox', 'watch'], [b'\x03'])
run(['paradox', 'commit'], [b':q!\r'])
PY
repo tty; paradox init >/dev/null 2>&1; printf 'two\n' > app.ts; paradox loop app.ts; printf 'three\n' > app.ts; paradox loop app.ts; printf 'b\n' > b.ts; git add b.ts; paradox loop b.ts
TERM=xterm EDITOR=vi $PY "$BASE/drive_pty.py"
fi

sec "install, with the checksum file as the release workflow writes it"
WWW="$BASE/www"; mkdir -p "$WWW" "$BASE/pack/paradox"; cd "$BASE/pack"
cp "$SRC/LICENSE" paradox/; echo third > paradox/THIRD_PARTY.txt; cp "$PARADOX" paradox/
if [ "$RUNNER_OS" = Windows ]; then file=paradox-windows-x64.zip; 7z a -bso0 "$WWW/$file" paradox
else
  s=linux; [ "$RUNNER_OS" = macOS ] && s=macos
  file=paradox-$s-x64.tar.gz; tar -czf "$WWW/$file" paradox
fi
cd "$WWW"; if command -v sha256sum >/dev/null; then sha256sum "$file" | sed 's/ \*/  /' > SHA256SUMS; else shasum -a 256 "$file" > SHA256SUMS; fi; cat SHA256SUMS
cd "$BASE"
$PY -m http.server 8124 --bind 127.0.0.1 --directory "$BASE" >/dev/null 2>&1 &
server=$!; sleep 3
U=http://127.0.0.1:8124
if [ "$RUNNER_OS" != Windows ]; then
  if [ "$RUNNER_OS" = macOS ]; then
    say "what a new zsh has on PATH, and where it would look"; echo "SHELL=$SHELL"; ls -a "$HOME" | grep -E 'zsh|bash|profile'
    zsh -lic 'echo $PATH' | tr ':' '\n' | grep -c "$HOME/.local/bin"
  fi
else
  W=$(cygpath -w "$BASE"); S=$(cygpath -w "$SRC/scripts/install.ps1")
  ins() { printf '\n$ (dir %s) install.ps1\n' "$1"; PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$W\\$1" powershell -NoProfile -ExecutionPolicy Bypass -File "$S" </dev/null 2>&1; echo "[exit $?]"; ls "$BASE/$1" 2>&1 | head; }
  ins 'in\plain'
  ins 'in\plain'
  ins 'in\with space'
  mkdir -p in/old; echo old > in/old/paradox.exe
  ins 'in\old'
  say "user PATH now"; powershell -NoProfile -Command "[Environment]::GetEnvironmentVariable('Path','User') -split ';' | Select-String newcomer"
  say "default folder"; PARADOX_DOWNLOAD="$U/www" powershell -NoProfile -ExecutionPolicy Bypass -File "$S" 2>&1
  say "update while watching"; repo winrun; "$BASE/in/plain/paradox.exe" watch --background 2>&1
  ins 'in\plain'
  "$BASE/in/plain/paradox.exe" watch --stop 2>&1
  ins 'in\plain'
  say "same shell: install then use, as in iex"; PARADOX_DOWNLOAD="$U/www" PARADOX_INSTALL_DIR="$W\\in\\iex" powershell -NoProfile -Command "Get-Content -Raw '$S' | Invoke-Expression; paradox --help | Select-Object -First 1" 2>&1
  say "init from a folder with a space, commit with a note"; repo spaced; "$BASE/in/with space/paradox.exe" init 2>&1; printf '//> n\nz\n' > app.ts; git commit -qam z 2>&1; git show HEAD:app.ts
  say "powershell and cmd"; repo winsh; paradox init >/dev/null 2>&1; printf 'two\n' > app.ts
  powershell -NoProfile -Command "paradox loop .\\app.ts; paradox loops .\\app.ts; paradox compare .\\app.ts HEAD; paradox rewind .\\app.ts HEAD; paradox loops C:\\Windows\\win.ini" 2>&1
  cmd //c "paradox loops app.ts" 2>&1
fi
kill $server
say done
