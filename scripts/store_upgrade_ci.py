"""Check that a new Paradox keeps every version an old one saved.

usage: store_upgrade_ci.py OLD_PROGRAM NEW_PROGRAM
Build both with `--features paradox-cli/fault-injection`.

The old program saves versions and is killed while saving. The new program must
give back every confirmed version byte for byte, is then killed while saving
itself, and must still lose nothing. Last, the old program reads the result.
"""
import os
import random
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

FILES = ['a.ts', 'folder/b c.ts', 'folder/ünï.ts', 'big.ts']
random.seed(7)


def text(serial):
    """Every version is different and says which one it is."""
    path = FILES[serial % len(FILES)]
    lines = 9000 if path == 'big.ts' else serial % 40
    end = '\r\n' if serial % 3 == 0 else '\n'
    body = ''.join(f'{random.Random(serial * 99991 + n).random()} é{end}' for n in range(lines))
    return path, f'version {serial}{end}{body}'.encode()


class Check:
    def __init__(self, root):
        self.root = root
        self.serial = 0
        self.confirmed = set()
        self.env = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': str(root.parent / 'none')}

    def call(self, *args):
        return subprocess.run([str(a) for a in args], cwd=self.root, env=self.env, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)

    def must(self, *args):
        done = self.call(*args)
        assert done.returncode == 0, (args, done.stdout[-500:], done.stderr[-500:])

    def write(self):
        self.serial += 1
        path, data = text(self.serial)
        (self.root / path).write_bytes(data)
        return path

    def save(self, program):
        path = self.write()
        self.must(program, 'loop', path)
        self.confirmed.add(self.serial)

    def kill_while_saving(self, program, times, usual):
        killed = interrupted = 0
        for _ in range(times):
            path = self.write()
            child = subprocess.Popen([program, 'loop', path], cwd=self.root, env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(random.uniform(0.2, 1.0) * usual)
            child.kill()
            if child.wait() == 0:
                self.confirmed.add(self.serial)
            else:
                killed += 1
            wal = self.root / '.git/paradox/index.sqlite3-wal'
            interrupted += wal.exists() and wal.stat().st_size > 0
        return killed, interrupted

    def crash(self, program, point):
        """Die at an exact step of a save and say what is left in the log file."""
        path = self.write()
        done = subprocess.run([program, 'loop', path], cwd=self.root, env={**self.env, 'PARADOX_TEST_CRASH_AT': point}, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
        assert done.returncode != 0, f'{point}: the program did not crash; was it built with fault-injection?'
        if point == 'after_gc_commit':
            self.confirmed.add(self.serial)  # The database had accepted it.
        wal = self.root / '.git/paradox/index.sqlite3-wal'
        return wal.stat().st_size if wal.exists() else 0

    def crashes(self, program, rounds):
        left = []
        for _ in range(rounds):
            for point in ['after_blob', 'after_index_insert', 'after_gc_commit']:
                size = self.crash(program, point)
                if point == 'after_gc_commit':
                    left.append(size)
        assert all(left), f'no unfinished log was left behind: {left}'
        return len(left)

    def usual(self, program):
        times = []
        for _ in range(8):
            path = self.write()
            began = time.monotonic()
            self.must(program, 'loop', path)
            times.append(time.monotonic() - began)
            self.confirmed.add(self.serial)
        return sorted(times)[4]

    def rows(self):
        # A copy, so that only the two programs ever open the real store.
        with tempfile.TemporaryDirectory() as copy:
            for file in (self.root / '.git/paradox').glob('index.sqlite3*'):
                if not file.name.endswith('-shm'):
                    shutil.copy(file, copy)
            database = sqlite3.connect(Path(copy) / 'index.sqlite3')
            assert database.execute('PRAGMA integrity_check').fetchone()[0] == 'ok'
            rows = database.execute('SELECT id, path FROM loops ORDER BY id').fetchall()
            database.close()
            return rows

    def verify(self, program, name):
        rows = self.rows()
        seen = set()
        for loop, path in rows:
            self.must(program, 'rewind', path, loop)
            data = (self.root / path).read_bytes()
            serial = int(re.match(rb'version (\d+)', data)[1])
            assert text(serial) == (path, data), f'{name}: version {loop} of {path} has the wrong contents'
            seen.add(serial)
        lost = self.confirmed - seen
        assert not lost, f'{name}: {len(lost)} confirmed versions are gone: {sorted(lost)[:10]}'
        print(f'{name}: all {len(self.confirmed)} confirmed versions are there, {len(rows)} read back exactly', flush=True)


def main():
    old, new = (str(Path(p).resolve()) for p in sys.argv[1:3])
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
        root = Path(temp) / 'project'
        (root / 'folder').mkdir(parents=True)
        check = Check(root)
        check.must('git', 'init', '-q')
        check.must('git', 'config', 'core.autocrlf', 'false')
        for path in FILES:
            (root / path).write_bytes(b'version 0\n')
        check.must('git', 'add', '.')
        for _ in range(16):
            check.save(old)
        killed, _ = check.kill_while_saving(old, 30, check.usual(old))
        print(f'old program: {killed} of 30 kills landed during a save', flush=True)
        # Hand over with the last save still only in the unfinished log file.
        print(f'old program: {check.crashes(old, 4)} times left an unfinished log', flush=True)
        check.verify(new, 'old versions in the new program')
        killed, _ = check.kill_while_saving(new, 60, check.usual(new))
        print(f'new program: {killed} of 60 kills landed during a save', flush=True)
        assert killed >= 30, 'too few kills landed during a save to mean anything'
        print(f'new program: {check.crashes(new, 8)} times left an unfinished log', flush=True)
        check.verify(new, 'after killing the new program')
        check.crashes(new, 1)
        check.verify(old, 'going back to the old program')


main()
