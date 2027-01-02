"""Is a version ever listed without its contents after a power cut, or only in a copy of the disk that was torn?"""
import collections
from many_lib import *
def sh(c): return run(['bash', '-c', c], T)
def look(snap, m2, name, acked):
    c, o = sh(f'sudo mount -o loop,rw {snap} {m2}')
    if c: return ['mount ' + o[:80]]
    try:
        have = rows(m2 / name / '.git/paradox'); bad = [f'no contents {x[:3]}' for x in have if isinstance(x[3], str)]
        got = {(x[1], x[3]) for x in have}; return bad + [f'gone {k[0]}' for k in acked if k not in got]
    except Exception as e: return ['store ' + repr(e)[:100]]
    finally: sh(f'sudo umount {m2}')
def slow(img, snap):
    with open(img, 'rb') as a, open(snap, 'wb') as b:
        while d := a.read(25 << 20): b.write(d); time.sleep(.03)
fs, opt = sys.argv[1], 'loop,commit=300' + (',data=writeback' if sys.argv[1] == 'ext4wb' else ''); end = time.time() + float(sys.argv[2]); seen = collections.Counter(); shown = collections.Counter(); k = 0
while time.time() < end:
    k += 1; m, img, snap, m2 = T / f'd{k}', T / f'd{k}.img', T / f's{k}.img', T / f's{k}'; m.mkdir(); m2.mkdir()
    c, o = sh(f'truncate -s 300M {img} && mkfs.ext4 -q -F {img} && sudo mount -o {opt} {img} {m} && sudo chown $(id -u) {m}'); assert not c, o
    N = 150; p = Proj('power', base=m, files={f'f{i}.ts': f'base {i}\n' for i in range(N)}); os.sync(); acked, took = set(), .5
    for r in range(40):
        if time.time() > end: break
        now = {}
        for i in range(N): v = f'round {r} file {i} ' + 'y' * rng.choice([5, 900, 20000]) + '\n'; p.w(f'f{i}.ts', v); now[f'f{i}.ts'] = v.encode()
        t = time.time(); q = subprocess.Popen([P, 'loop'], cwd=p.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        moving = r % 4 == 1
        if r % 4 == 3: q.wait(); took = time.time() - t
        else:
            time.sleep(rng.random() * took)
            if not moving and q.poll() is None: q.send_signal(signal.SIGSTOP)
        before = set(acked) | (set(now.items()) if q.poll() == 0 else set())
        slow(img, snap); torn = subprocess.run(['cmp', '-s', img, snap]).returncode != 0
        bad = look(snap, m2, p.root.name, before); kind = ('while it runs' if moving else 'stopped') + (', torn copy' if torn else ', still copy')
        seen[kind, 'bad' if bad else 'fine'] += 1
        if bad and (shown[kind] < 4 or not torn): shown[kind] += 1; show('BAD', kind, 'round', r, len(bad), bad[:3])
        if not moving and torn:
            for _ in range(60):
                shutil.copyfile(img, snap)
                if subprocess.run(['cmp', '-s', img, snap]).returncode == 0: break
                time.sleep(.05)
            else: seen['never still', ''] += 1; bad = []
            bad = look(snap, m2, p.root.name, before); seen['the same moment, still copy', 'bad' if bad else 'fine'] += 1
            if bad: show('REALLY BAD round', r, len(bad), bad[:3])
        if q.poll() is None: q.send_signal(signal.SIGCONT); q.wait()
        acked |= set(now.items())
        if r % 15 == 14: p.p('loop', '--gc')
    sh(f'sudo umount {m}; rm -f {img} {snap}')
for k, v in sorted(seen.items()): show('PROOF', fs, *k, v)
