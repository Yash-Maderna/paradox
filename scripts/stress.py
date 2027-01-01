"""Random break test: does what people do, in random order, and checks every byte.

Usage: stress.py PROGRAM SECONDS [SEED]   (works only in a temporary folder)
"""
import os
import pathlib
import random
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

program, seconds = os.path.abspath(sys.argv[1]), float(sys.argv[2])
seed = int(sys.argv[3]) if len(sys.argv) > 3 else random.randrange(1 << 30)
rng = random.Random(seed)
log = []
NAMES = ['a.ts', 'sub/b c.py', 'sub/deep/ü-naïve.txt', "it's.md", 'bin.dat', '-dash.txt', 'README']
if os.name != 'nt':
    NAMES += ['say "hi".txt', 'star*?.txt', 'back\\slash.txt']


def clean_env(home):
    env = {k: v for k, v in os.environ.items() if not k.startswith('GIT_')}
    env.update(HOME=str(home), USERPROFILE=str(home), XDG_CONFIG_HOME=str(home / 'config'),
               GIT_CONFIG_NOSYSTEM='1', GIT_CONFIG_GLOBAL=str(home / 'gitconfig'))
    for who in ('AUTHOR', 'COMMITTER'):
        env.update({f'GIT_{who}_NAME': 'T', f'GIT_{who}_EMAIL': 't@example.invalid'})
    return env


def kept(data):
    """Paradox keeps text only; it has to refuse, not overwrite, anything else."""
    return data is None or b'\0' not in data[:8192]


class Project:
    def __init__(self, base):
        home = base / 'home'
        home.mkdir()
        self.env, self.root = clean_env(home), base / 'project'
        self.root.mkdir()
        self.saved = {name: {} for name in NAMES}
        self.git('init', '-q', '--initial-branch=main')
        self.git('config', 'core.autocrlf', rng.choice(['true', 'false', 'input']))
        for name in NAMES:
            data = self.content()
            # A note from before Paradox was set up would stay in the first commit.
            self.write(name, data.replace(b'//>', b'// '))
        self.git('add', '-A')
        self.git('commit', '-qm', 'start')
        self.git('branch', 'other')
        self.paradox('init')
        self.git('add', '-A')
        self.git('commit', '-qm', 'set up')

    def content(self):
        kind = rng.randrange(8)
        lines = [f'line {rng.randrange(50)} = {rng.random()}' for _ in range(rng.choice([1, 3, 40, 900]))]
        if kind == 0:
            return b''
        if kind == 1:
            return rng.randbytes(rng.choice([1, 100, 70_000]))
        if kind == 2:
            return '\r\n'.join(lines).encode()
        if kind == 3:
            return ('//> why I changed it\n' + '\n'.join(lines) + '\n').encode()
        if kind == 4:
            return ('ä€😀\n' + '\n'.join(lines)).encode('utf-16' if rng.random() < .3 else 'utf-8')
        return ('\n'.join(lines) + rng.choice(['', '\n'])).encode()

    def path(self, name):
        return self.root / name

    def read(self, name):
        try:
            return self.path(name).read_bytes()
        except FileNotFoundError:
            return None

    def write(self, name, data):
        path = self.path(name)
        path.parent.mkdir(parents=True, exist_ok=True)
        if rng.random() < .4:
            temporary = path.with_name('tmp-save~')
            temporary.write_bytes(data)
            os.replace(temporary, path)
        else:
            path.write_bytes(data)

    def call(self, *args, kill=None, ok=(0,)):
        log.append(' '.join(map(str, args[1:])) + (' [killed]' if kill else ''))
        process = subprocess.Popen(args, cwd=self.root, env=self.env, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if kill is not None:
            time.sleep(kill)
            process.kill()
            process.communicate()
            return None
        out = process.communicate(timeout=120)[0].decode('utf-8', 'replace')
        if ok is not None:
            assert process.returncode in ok, f'exit {process.returncode}: {out}'
        assert 'panicked' not in out, out
        self.code = process.returncode
        return out

    def rewind(self, name, shown, version, protected=True):
        """Put a version back, or make sure a refusal changes nothing."""
        before = self.read(name)
        out = self.paradox('rewind', shown, str(version), ok=(0, 1))
        if self.code == 0:
            return True
        assert self.read(name) == before, 'a refused rewind changed the file'
        assert not kept(before) or not protected, f'refused without a reason: {out}'
        return False

    def git(self, *args, **kw):
        return self.call('git', *args, **kw)

    def paradox(self, *args, **kw):
        return self.call(program, *args, **kw)

    def ids(self, name):
        out = self.paradox('loops', '--', name) if name.startswith('-') else self.paradox('loops', name)
        return [int(found) for found in re.findall(r'(?m)^\s*(\d+)  ', out)]

    def everything(self):
        return {name: self.read(name) for name in NAMES}

    def index(self):
        return self.git('ls-files', '--stage')


def step(p):
    name = rng.choice(NAMES)
    shown = './' + name if name.startswith('-') else name
    before, index = p.everything(), None
    action = rng.choices(['edit', 'loop', 'rewind', 'undo', 'killed', 'commit', 'pcommit', 'switch', 'delete',
                          'stage', 'stash', 'gc', 'compare', 'head', 'race', 'move', 'rename'],
                         [10, 12, 9, 6, 5, 2, 3, 2, 1, 3, 1, 1, 2, 2, 4, 1, 2])[0]
    log.append(f'-- {action} {name}')
    if action == 'edit':
        p.write(name, p.content())
    elif action == 'delete':
        if before[name] is not None:
            p.path(name).unlink()
    elif action == 'loop' and before[name] is not None:
        index = p.index()
        p.paradox('loop', shown, ok=(0,) if kept(before[name]) else (0, 1))
        tracked = p.git('ls-files', '--', ':(literal)' + name).strip()
        if kept(before[name]) and tracked:
            assert restore_any(p, shown, name, before[name]), 'the copy just made is not what was on disk'
    elif action in ('rewind', 'head', 'undo') and p.saved[name]:
        index = p.index()
        target = rng.choice(list(p.saved[name]))
        done = p.rewind(name, shown, target)
        assert not done or p.read(name) == p.saved[name][target], f'loop {target} came back different'
        if done and action != 'rewind' and before[name] != p.saved[name][target]:
            p.paradox('rewind', shown, 'undo')
            if before[name] is not None:
                assert p.read(name) == before[name], 'undo did not bring back the old contents'
    elif action == 'killed' and p.saved[name]:
        target = rng.choice(list(p.saved[name]))
        what = rng.choice([('rewind', shown, str(target)), ('loop',), ('loop', '--gc')])
        p.paradox(*what, kill=rng.random() * .05)
        now = p.read(name)
        assert now in (before[name], p.saved[name][target]), 'a killed command left a broken file'
        if now != before[name] and before[name] is not None:
            assert restore_any(p, shown, name, before[name]), 'contents before a killed rewind are gone'
        before[name] = p.read(name)
    elif action == 'race' and p.saved[name] and kept(before[name]):
        # An editor saves at the very moment an older version is put back.
        target = rng.choice(list(p.saved[name]))
        mine = b'saved meanwhile %d\n' % rng.randrange(1 << 60)
        beside, wait = p.root.parent / 'editor-save', rng.random() * .12

        def editor():
            time.sleep(wait)
            beside.write_bytes(mine)
            for _ in range(500):
                try:
                    return os.replace(beside, p.path(name))
                except OSError:
                    time.sleep(.005)
        thread = threading.Thread(target=editor)
        p.path(name).parent.mkdir(parents=True, exist_ok=True)
        thread.start()
        p.paradox('rewind', shown, str(target), ok=(0, 1))
        thread.join()
        if p.read(name) != mine:
            lost = not restore_any(p, shown, name, mine)
            # Windows cannot swap two files in one step; a tiny gap stays there.
            assert not lost or os.name == 'nt', 'a save made while going back was lost'
            if lost:
                print('windows gap hit')
        before[name] = p.read(name)
    elif action == 'move':
        p.root = p.root.rename(p.root.with_name('moved-%d' % rng.randrange(1 << 30)))
    elif action == 'rename':
        if p.git('ls-files', '--', ':(literal)' + name).strip() and before[name] is not None:
            p.git('mv', '--', name, 'other-name.ts')
            p.paradox('loop')
            p.git('mv', '--', 'other-name.ts', name)
            p.paradox('loop')
    elif action == 'commit':
        p.git('commit', '-qam', 'work', ok=(0, 1))
    elif action == 'pcommit':
        p.paradox('commit', '-m', 'work', ok=(0, 1))
        notes = p.git('grep', '-lE', '^//>', 'HEAD', '--', '*.ts', ok=(0, 1))
        assert not notes.strip(), f"a private note was committed: {notes}"
    elif action == 'switch':
        p.git('switch', '-q', rng.choice(['main', 'other']), ok=None)
        before = None
    elif action == 'stash':
        p.git('stash', '-q', ok=None)
        p.git('stash', 'pop', '-q', ok=None)
        before = None
    elif action == 'stage':
        p.git('add', '--', name, ok=(0, 128))
    elif action == 'gc':
        p.paradox('loop', '--gc')
    elif action == 'compare' and p.saved[name] and before[name] is not None:
        p.paradox('compare', shown, str(rng.choice(list(p.saved[name]))), 'working')
    if before is not None:
        after = p.everything()
        changed = [other for other in NAMES if other != name and after[other] != before[other]]
        assert not changed, f'other files changed: {changed}'
        if action in ('commit', 'pcommit', 'stage', 'gc', 'compare', 'undo'):
            assert after[name] == before[name] or before[name] is None, 'the working file changed'
    if index is not None:
        assert p.index() == index, 'the staged contents changed'
    return action


def restore_any(p, shown, name, wanted):
    """Find these contents among the newest copies, and remember which one it is."""
    if p.read(name) == wanted:
        p.write(name, b'something else')
    for number in p.ids(shown):
        p.paradox('rewind', shown, str(number))
        if p.read(name) == wanted:
            p.saved[name][number] = wanted
            return True
    # Unchanged since the last commit: Git itself is the copy.
    p.paradox('rewind', shown, 'HEAD', ok=(0, 1))
    # There, Git may have changed the line endings, as its settings say.
    if (p.read(name) or b'').replace(b'\r\n', b'\n') == wanted.replace(b'\r\n', b'\n'):
        return True
    print(f'wanted {len(wanted)} bytes {wanted[:80]!r}, last commit gives {(p.read(name) or b"")[:80]!r}')
    return False


def crowd(p, until):
    """Many programs at once on the same project."""
    counts = 0
    while time.time() < until:
        name = rng.choice([n for n in NAMES if not n.startswith('-')])
        if not p.saved[name] or not kept(p.read(name)):
            first = b'first %d\n' % rng.randrange(1 << 40)
            p.write(name, first)
            p.git('add', '--', ':(literal)' + name)
            p.paradox('loop', name)
            assert restore_any(p, name, name, first), 'a new file was not saved'
        legal = {p.read(name)} | set(p.saved[name].values())
        running = []
        for _ in range(6):
            what = rng.choice([('loop',), ('loop', name), ('loop', '--gc'), ('loops', name),
                               ('rewind', name, str(rng.choice(list(p.saved[name]))))])
            log.append('at once: ' + ' '.join(what))
            running.append(subprocess.Popen([program, *what], cwd=p.root, env=p.env, stdin=subprocess.DEVNULL,
                                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT))
        for process in running:
            out = process.communicate(timeout=120)[0].decode('utf-8', 'replace')
            assert 'panicked' not in out and 'malformed' not in out and 'corrupt' not in out, out
            counts += 1
        assert p.read(name) in legal, 'programs running at once produced mixed contents'
    return counts


def final(p):
    checked = 0
    for name in NAMES:
        shown = './' + name if name.startswith('-') else name
        for number, data in p.saved.get(name, {}).items():
            if not kept(p.read(name)):
                p.write(name, b'text again')
            p.paradox('rewind', shown, str(number))
            assert p.read(name) == data, f'at the end loop {number} of {name} is different'
            checked += 1
    left = [str(path) for path in p.root.rglob('.pending-*') if '.git' not in path.parts]
    assert not left, f'half-written files stay in the project: {left}'
    p.git('fsck', '--strict')
    database = sqlite3.connect(p.root / '.git/paradox/index.sqlite3')
    assert database.execute('PRAGMA integrity_check').fetchone() == ('ok',)
    database.close()
    return checked


end, rounds, steps, parallel, versions = time.time() + seconds, 0, {}, 0, 0
while time.time() < end:
    log.clear()
    base = pathlib.Path(tempfile.mkdtemp(prefix='paradox-stress-')).resolve()
    try:
        project = Project(base)
        stop = min(end, time.time() + max(20, seconds / 6))
        while time.time() < stop:
            action = step(project)
            steps[action] = steps.get(action, 0) + 1
        parallel += crowd(project, time.time() + max(5, seconds / 40))
        versions += final(project)
        rounds += 1
    except BaseException as error:
        print(f'FAILED seed={seed} round={rounds}: {error!r}\nlast commands:', flush=True)
        print('\n'.join(log[-40:]))
        if not isinstance(error, AssertionError):
            raise
        sys.exit(1)
    finally:
        if not os.environ.get('KEEP'):
            shutil.rmtree(base, ignore_errors=True)
print(f'held: seed={seed} projects={rounds} steps={steps} at once={parallel} versions checked at the end={versions}')
