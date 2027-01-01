import os, sys, subprocess, pathlib, shutil, sqlite3, tempfile, time, random, stat, signal, traceback
import zstandard, blake3
P = os.path.abspath(os.environ['PARADOX'])
T = pathlib.Path(os.environ['RUNNER_TEMP']).resolve() / 'tries'
T.mkdir(exist_ok=True)
WIN, MAC, LIN = os.name == 'nt', sys.platform == 'darwin', sys.platform.startswith('linux')
rng = random.Random(int(os.environ.get('SEED', '7')))

def show(*a):
    print(*[x if isinstance(x, str) else repr(x) for x in a], flush=True)

def run(args, cwd, timeout=180, input=None, env=None):
    try:
        r = subprocess.run([str(a) if not isinstance(a, bytes) else a for a in args], cwd=cwd, input=input,
                           stdin=subprocess.DEVNULL if input is None else None,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout,
                           env={**os.environ, **(env or {})})
        return r.returncode, r.stdout.decode('utf-8', 'replace').strip()
    except subprocess.TimeoutExpired as e:
        return 'TIMEOUT', (e.stdout or b'').decode('utf-8', 'replace')

def rows(store):
    """Every saved copy, read from a copy of the store, so that looking changes nothing."""
    tmp = pathlib.Path(tempfile.mkdtemp(dir=T))
    try:
        for n in ('index.sqlite3', 'index.sqlite3-wal'):
            if (store / n).exists():
                shutil.copyfile(store / n, tmp / n)
        db = sqlite3.connect(tmp / 'index.sqlite3')
        found = []
        for i, path, h, kind, gone, ts in db.execute('SELECT id,path,blob_hash,kind,deleted,ts FROM loops ORDER BY id'):
            data = None
            if not gone:
                f = store / 'blobs' / h[:2] / h[2:]
                try:
                    data = zstandard.ZstdDecompressor().decompressobj().decompress(f.read_bytes())
                    if blake3.blake3(data).hexdigest() != h:
                        data = 'DAMAGED'
                except Exception as e:
                    data = f'MISSING {type(e).__name__}'
            found.append((i, path, kind, data, ts))
        assert db.execute('PRAGMA integrity_check').fetchone() == ('ok',), 'index damaged'
        db.close()
        return found
    finally:
        shutil.rmtree(tmp, ignore_errors=True)

class Proj:
    def __init__(self, name='p', base=None, files=None, init=True):
        self.root = pathlib.Path(base or T) / f'{name}-{rng.randrange(1 << 30):x}'
        self.root.mkdir(parents=True)
        self.store = self.root / '.git/paradox'
        self.g('init', '-q', '-b', 'main')
        self.g('config', 'core.autocrlf', 'false')
        for n, d in (files or {'a.ts': 'base\n', 'sub/b.ts': 'base b\n'}).items():
            self.w(n, d)
        self.g('add', '-A'); self.g('commit', '-qm', 'base')
        if init:
            self.p('loop')
    def w(self, n, d, atomic=False):
        f = self.root / n
        f.parent.mkdir(parents=True, exist_ok=True)
        d = d.encode() if isinstance(d, str) else d
        if atomic:
            t = f.with_name('tmp~'); t.write_bytes(d); os.replace(t, f)
        else:
            f.write_bytes(d)
    def r(self, n):
        try: return (self.root / n).read_bytes()
        except FileNotFoundError: return None
    def g(self, *a, **k): return run(['git', *a], self.root, **k)
    def p(self, *a, **k): return run([P, *a], self.root, **k)
    def rows(self): return rows(self.store)
    def has(self, d, n=None):
        d = d.encode() if isinstance(d, str) else d
        for t in range(5):
            try: return any(r[3] == d and (n is None or r[1] == n) for r in self.rows())
            except (OSError, sqlite3.DatabaseError):
                if t == 4: raise
                time.sleep(.3)
    def log(self):
        try: return (self.store / 'log').read_text(errors='replace').strip()[-700:]
        except OSError as e: return f'<no log: {e}>'
    def wait(self, d, n=None, s=15):
        end = time.time() + s
        while time.time() < end:
            try:
                if self.has(d, n): return True
            except Exception: pass
            time.sleep(.3)
        return False

TESTS = []
def test(f): TESTS.append(f); return f
def main():
    only = sys.argv[1:]
    for f in TESTS:
        if only and f.__name__ not in only: continue
        show(f'\n##### {f.__name__}')
        t = time.time()
        try: f()
        except BaseException as e:
            show('TEST BROKE', traceback.format_exc()[-1500:])
        show(f'----- {f.__name__} {time.time()-t:.1f}s')
