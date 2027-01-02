"""Many files at once: power cuts, kills, and the order of the steps on a Mac."""
import os, sys
sys.argv = [a for a in sys.argv]
from lib import *
bad_total = 0
def sh(c, **k): return run(['bash', '-c', c], T, **k)
def fail(*a):
    global bad_total; bad_total += 1
    if bad_total < 12: show('BAD', *a)
def change(p, r, n):
    now = {}
    for i in range(n):
        v = f'round {r} file {i} ' + 'y' * rng.choice([5, 900, 20000]) + '\n'; p.w(f'f{i}.ts', v); now[f'f{i}.ts'] = v.encode()
    return now
def check(where, have, acked):
    for x in have:
        if isinstance(x[3], str): fail(where, 'listed without contents', x[:4])
    got = {(x[1], x[3]) for x in have}
    lost = [k for k in acked if k not in got]
    if lost: fail(where, 'said saved, now gone', len(lost), 'of', len(acked), lost[0][0])
def still(img, snap):
    """A copy that is one true moment: taken again until nothing changed while it was made."""
    tries = 0
    while True:
        shutil.copyfile(img, snap); tries += 1
        if subprocess.run(['cmp', '-s', img, snap]).returncode == 0: return tries
        if tries > 40: raise RuntimeError('the disk never rests')
        time.sleep(.05)
def cuts():
    sh('sudo apt-get -qq install -y xfsprogs btrfs-progs >/dev/null 2>&1')
    for fs, mk, opt in (('ext4', 'mkfs.ext4 -q -F', 'commit=300'), ('ext4wb', 'mkfs.ext4 -q -F', 'commit=300,data=writeback'), ('xfs', 'mkfs.xfs -q -f', ''), ('btrfs', 'mkfs.btrfs -q -f', 'commit=300')):
        m, img, snap, m2 = T / f'pl{fs}', T / f'pl{fs}.img', T / f'snap{fs}.img', T / f'snap{fs}'
        m.mkdir(exist_ok=True); m2.mkdir(exist_ok=True); opt = ('loop,' + opt).rstrip(',')
        c, o = sh(f'truncate -s 500M {img} && {mk} {img} >/dev/null && sudo mount -o {opt} {img} {m} && sudo chown $(id -u) {m}')
        if c: fail('mount', fs, o); continue
        N = 150; p = Proj('power', base=m, files={f'f{i}.ts': f'base {i}\n' for i in range(N)}); os.sync()
        acked, took, during, partly = set(), .5, 0, 0
        for r in range(60):
            now = change(p, r, N); t = time.time(); q = subprocess.Popen([P, 'loop'], cwd=p.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if r % 4 == 3: q.wait(); took = time.time() - t
            else:
                time.sleep(rng.random() * took * 1.05)
                if q.poll() is None: q.send_signal(signal.SIGSTOP); during += 1
            if q.poll() == 0: acked |= set(now.items())
            still(img, snap)                                 # the moment of the power cut
            if q.poll() is None: q.send_signal(signal.SIGCONT); q.wait()
            c, o = sh(f'sudo mount -o loop,{"nouuid" if fs == "xfs" else "rw"} {snap} {m2}')
            if c: fail(fs, 'mount after the cut', o); continue
            try:
                root = m2 / p.root.name; have = rows(root / '.git/paradox'); check(fs, have, acked)
                n = len({x[1] for x in have if x[3] == now.get(x[1])}); partly += 0 < n < N
                if r % 10 == 5:                               # work goes on after the cut
                    run([P, 'loop'], root); check(fs + ' afterwards', rows(root / '.git/paradox'), {(g, (root / g).read_bytes()) for g in now if (root / g).exists() and b'round' in (root / g).read_bytes()})
            except Exception as e: fail(fs, 'store not readable', repr(e)[:200])
            finally: sh(f'sudo umount {m2}')
            acked |= set(now.items())                        # it went on and ended well
            if r % 15 == 14: p.p('loop', '--gc')
        show('CUTS', fs, 60, 'in the middle of saving', during, 'some files listed and some not yet', partly, 'bad so far', bad_total)
        sh(f'sudo umount {m}; rm -f {img} {snap}')
def kills(seconds):
    end = time.time() + seconds; n = mid = 0
    while time.time() < end:
        N = 200; p = Proj('kill', files={f'f{i}.ts': f'base {i}\n' for i in range(N)}); took = 1.5; acked = set()
        for r in range(12):
            if time.time() > end: break
            now = change(p, r, N); q = subprocess.Popen([P, 'loop'], cwd=p.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL); t = time.time()
            time.sleep(rng.random() * took); n += 1
            if q.poll() is None: q.kill(); q.wait(); mid += 1; took = min(20, took * 1.1)
            else:
                took = max(.1, took * .8)
                if q.returncode == 0: acked |= set(now.items())
            check('kill', p.rows(), acked)
            if r % 3 == 2:
                c, o = p.p('loop'); acked |= set(now.items()); check('loop after the kill', p.rows(), acked)
    show('KILLS', n, 'in the middle', mid, 'bad so far', bad_total)
def order():
    """A drive may keep or lose, in any order, everything after its last full flush."""
    here = pathlib.Path(__file__).parent; lib = T / 'trace.dylib'
    show(sh(f'clang -dynamiclib -O1 -o {lib} {here}/trace.c')[1][-600:])
    for name, n, args, extra in (('many', 400, ['loop'], {}), ('many, the flush fails', 60, ['loop'], {'FAIL_FLUSH': '1'}), ('one', 1, ['loop', 'f0.ts'], {}), ('going back', 1, ['rewind', 'f0.ts', 'HEAD'], {})):
        p = Proj('order', files={f'f{i}.ts': f'base {i}\n' for i in range(n)}); now = change(p, 1, n); log = T / f'trace-{rng.random()}'
        c, o = p.p(*args, env={'DYLD_INSERT_LIBRARIES': str(lib), 'TRACE': str(log), **extra}); steps = log.read_text().splitlines() if log.exists() else []
        loose, listed, copies, fulls, lists, bad0 = set(), set(), 0, 0, 0, bad_total
        for s in steps:
            what, path = s.split(' ', 1)
            if what == 'full': fulls += 1; loose.clear(); listed.clear()
            elif what == 'rename' and '/blobs/' in path: loose.add(path); copies += 1
            elif what == 'list' and 'index.sqlite3' in path and not path.endswith('-shm'):
                lists += 1; listed.add(path)
                if loose: fail('order', name, 'the list is written while', len(loose), 'copies may still be in the cache of the drive')
            elif what == 'rename' and path.endswith('/f0.ts') and listed: fail('order', name, 'a file is replaced before the list is on the drive')
        if listed: fail('order', name, 'ends before the list is on the drive', listed)
        if copies < n or not lists: fail('order', name, 'nothing was seen', c, o[:300], len(steps), copies, lists)
        check('order ' + name, p.rows(), set(now.items()))
        show('ORDER', name, 'copies', copies, 'writes to the list', lists, 'full flushes', fulls, 'exit', c, 'bad', bad_total - bad0)
only = sys.argv[1:]
if LIN and not only: cuts()
if MAC: order()
if not only: kills(float(os.environ.get('KILLS', '400')))
show('ALL BAD', bad_total); sys.exit(bool(bad_total))
