"""Sudden ends, full disks, power loss, other kinds of storage."""
from lib import *
import glob

def sh(c, **k): return run(['bash', '-c', c], T, **k)

def killer(cmd, p, wait, whole):
    k = dict(start_new_session=True) if not WIN else {}
    q = subprocess.Popen(cmd, cwd=p.root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, **k)
    time.sleep(wait)
    done = q.poll() is not None
    if WIN and whole: subprocess.run(['taskkill', '/T', '/F', '/PID', str(q.pid)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    elif whole:
        try: os.killpg(q.pid, signal.SIGKILL)
        except ProcessLookupError: pass
    else: q.kill()
    q.wait(); return done

@test
def sudden_end(seconds=float(os.environ.get('KILLS', '240')), small=False):
    end, n, notes, hits = time.time() + seconds, 0, {}, {}
    while time.time() < end:
        p = Proj('kill', files={f'f{i}.ts': f'base {i}\n' for i in range(6)}); p.p('init')
        p.g('add', '-A'); p.g('commit', '-qm', 'init')
        if small: (p.store / 'config.toml').write_text('store_cap_bytes = 400000\nretention_hours = 0\nretention_min_loops = 1\n')
        saved, costs, serial, ever = {}, {}, 0, {f'base {i}\n'.encode() for i in range(6)}
        def note(k): notes[k] = notes.get(k, 0) + 1
        stop = time.time() + 40
        while time.time() < min(stop, end):
            n += 1
            f = f'f{rng.randrange(6)}.ts'
            before = {}
            for g in {f, f'f{rng.randrange(6)}.ts'}:
                serial += 1
                v = ('//> note\n' if rng.random() < .3 else '') + f'{g} {serial}\n' + 'x' * rng.choice([0, 10, 90000])
                p.w(g, v, atomic=rng.random() < .5); ever.add(v.encode()); ever.add(v.encode().replace(b'//> note\n', b''))
            if rng.random() < .7:
                c, o = p.p('loop')
                if c == 0 and not o: saved.update({(g, p.r(g)): 1 for g in [f'f{i}.ts' for i in range(6)]})
            before = {f'f{i}.ts': p.r(f'f{i}.ts') for i in range(6)}
            ids = [r for r in p.rows() if r[1] == f and isinstance(r[3], bytes)]
            kind = rng.choice(['loop', 'loopf', 'rewind', 'rewind', 'undo', 'at', 'at', 'commit', 'gitcommit', 'gc', 'gc'])
            target = rng.choice(ids) if ids else None
            at = time.strftime('%H:%M', time.localtime(time.time() - rng.choice([0, 60])))
            cmd = {'loop': [P, 'loop'], 'loopf': [P, 'loop', f], 'rewind': [P, 'rewind', f, str(target[0]) if target else 'HEAD'], 'undo': [P, 'rewind', f, 'undo'],
                   'at': [P, 'rewind', '--at', at, '--yes'], 'commit': [P, 'commit', '-m', 'c'], 'gitcommit': ['git', 'commit', '-qam', 'c'], 'gc': [P, 'loop', '--gc']}[kind]
            whole = rng.random() < .5
            top = costs.get(kind, .3)
            done = killer(cmd, p, rng.random() * top, whole)
            costs[kind] = min(2, max(.02, top * (.97 if done else 1.1)))
            hits[kind] = hits.get(kind, 0) + (not done)
            time.sleep(.15 if not whole else .03)
            lock = p.root / '.git/index.lock'
            if lock.exists():
                time.sleep(.5)
                if lock.exists(): note(f'index.lock left by {kind} whole={whole}'); show(kind, whole, 'next commit says', p.p('commit', '-m', 'y')[1][:200]) if notes[f'index.lock left by {kind} whole={whole}'] == 1 else 0; lock.unlink(missing_ok=True)
            try: rs = p.rows()
            except Exception as e: show('STORE BROKEN after', cmd, e); break
            bad = [r[:4] for r in rs if isinstance(r[3], str)]
            if bad: show('CONTENT FILE LOST after', cmd, bad)
            have = {r[3] for r in rs}
            known = have | {run_bytes(['git', 'show', 'HEAD:' + g], p) for g in before}
            for g, old in before.items():
                now = p.r(g)
                if now == old: continue
                if now is not None and now not in ever: show('BROKEN FILE', g, kind, now[:60])
                if old is not None and old not in have: show('LOST what the file held', g, kind, cmd, old[:60])
            if not small:
                lost = [k for k in saved if k[1] is not None and k[1] not in known and not any(k[1] == x for x in have)]
                # contents equal to a commit are not copied; look there as well
                lost = [k for k in lost if run(['git', 'log', '--all', '--oneline', '-S', k[1][:30].decode(errors='ignore').split(chr(10))[-1] or 'f', '--', k[0]], p.root)[1] == '']
                if lost: show('SAVED CONTENTS GONE', kind, [k[1][:40] for k in lost[:3]]); [saved.pop(k) for k in lost]
            c, o = p.p('loop')
            if c or o: note('loop after the end says ' + o[:120])
            left = [x for x in os.listdir(p.root) if x.startswith('.pending')]
            if left: show('LEFTOVER in project', left, kind, p.log()[-200:]); [os.unlink(p.root / x) for x in left]
            junk = [x for x in os.listdir(p.root / '.git') if x.startswith('paradox-index')]
            if junk: note(f'junk in .git after {kind}'); [(p.root / '.git' / x).unlink(missing_ok=True) for x in junk]
        c, o = p.g('fsck', '--strict')
        if c: show('GIT BROKEN', o)
        shutil.rmtree(p.root, ignore_errors=True)
    show('ends', n, 'while still running', hits, notes)

def run_bytes(a, p):
    r = subprocess.run(a, cwd=p.root, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL); return r.stdout if r.returncode == 0 else b'\0none'

@test
def sudden_end_small_store(): sudden_end(min(120, float(os.environ.get('KILLS', '240')) / 2), True)

@test
def watcher_killed():
    p = Proj('wkill', files={f'f{i}.ts': 'base\n' for i in range(20)}); lost = 0
    for r in range(8):
        c, o = p.p('watch', '--background')
        if c: show('start', c, o)
        pid = int(o.split('pid=')[1].split(';')[0]) if 'pid=' in o else None
        for i in range(20): p.w(f'f{i}.ts', f'{r} {i}\n')
        time.sleep(rng.random() * 1.2)
        before = {x[3] for x in p.rows()}
        if pid: (subprocess.run(['taskkill', '/F', '/PID', str(pid)], stdout=subprocess.DEVNULL) if WIN else os.kill(pid, 9))
        time.sleep(.3)
        after = p.rows(); bad = [x for x in after if isinstance(x[3], str)]
        if bad or not before <= {x[3] for x in after}: show('WATCHER KILL LOST', bad)
        if r == 0: show('status after', p.p('watch', '--status'))
        missing = sum(not any(x[3] == f'{r} {i}\n'.encode() for x in after) for i in range(20)); lost += missing
    c, o = p.p('watch', '--background'); time.sleep(3)
    show('not yet saved at the kills', lost, '; last round saved by the new watcher on its own:', sum(p.has(f'7 {i}\n') for i in range(20)), 'of 20', 'then loop', p.p('loop'), sum(p.has(f'7 {i}\n') for i in range(20)))
    p.p('watch', '--stop')

@test
def full_disk():
    if WIN: return
    for mb, fs in ((24, 'tmpfs'), (40, 'ext4')) if LIN else ((40, 'HFS+'), (60, 'APFS')):
        m = T / f'full{fs.replace("+","")}'; m.mkdir(exist_ok=True)
        if fs == 'tmpfs': sh(f'sudo mount -t tmpfs -o size={mb}m,uid=$(id -u) none {m}')
        elif fs == 'ext4': sh(f'truncate -s {mb}M {m}.img && mkfs.ext4 -q -m 0 {m}.img && sudo mount -o loop {m}.img {m} && sudo chown $(id -u) {m}')
        else: show(sh(f'hdiutil create -size {mb}m -fs "{fs}" -volname F{fs[:3]} {m}.dmg && hdiutil attach -mountpoint {m} {m}.dmg')[1][-100:])
        for free in (0, 4, 12, 24, 40, 80, 120, 200):
            p = Proj('full', base=m); body = lambda t: f'{t}\n' + ''.join(rng.choice('abcdefghijklmnop') for _ in range(30000)) + '\n'
            keep = body('kept'); p.w('a.ts', keep); p.p('loop')
            a, b = body('A'), body('B'); p.w('a.ts', a); p.w('sub/b.ts', b)
            with open(m / 'fill', 'wb', buffering=0) as f:
                for size in (1 << 20, 4096, 512):
                    try:
                        while True: f.write(b'\1' * size); f.flush()
                    except OSError: pass
                try: os.fsync(f.fileno())
                except OSError: pass
            os.truncate(m / 'fill', max(0, os.path.getsize(m / 'fill') - free * 1024))
            if free: os.sync()
            show(f'== {fs} with {free} KB free')
            old = p.r('a.ts')
            for cmd in (('loop', 'a.ts'), ('loop', 'a.ts', 'sub/b.ts'), ('loop',), ('rewind', 'a.ts', 'HEAD'), ('rewind', 'a.ts', 'undo'), ('commit', '-m', 'c')):
                c, o = p.p(*cmd)
                try: ok = (p.has(a), p.has(b), p.has(keep))
                except Exception as e: ok = repr(e)[:90]
                now = p.r('a.ts')
                show(' '.join(cmd), 'exit', c, 'A,B,kept:', ok, 'file', 'as before' if now == old else 'base' if now == b'base\n' else 'OTHER ' + repr(now and now[:20]), 'says', o[:330])
                old = now
            (m / 'fill').unlink()
            c, o = p.p('loop'); show('room again: loop', c, o, 'then a saved', p.has(p.r('a.ts')) or p.r('a.ts') == b'base\n', 'B', p.has(b), 'kept', p.has(keep), 'left', [x for x in os.listdir(p.root) if x.startswith('.p')], os.path.exists(p.root / '.git/index.lock'), 'fsck', p.g('fsck')[0], 'bad', [r[:4] for r in p.rows() if isinstance(r[3], str)], p.g('status', '--short'))
            shutil.rmtree(p.root)
        # a watcher during a full disk that lasts
        p = Proj('fullw', base=m); show(p.p('watch', '--background'))
        f = open(m / 'fill', 'wb', buffering=0)
        try:
            while True: f.write(b'\1' * 4096); f.flush()
        except OSError: pass
        p2 = body('watched'); 
        try: p.w('a.ts', p2)
        except OSError as e: show('file itself', e); (m / 'fill').write_bytes(b''); 
        time.sleep(4); show('watcher on a full disk: saved', p.has(p2), p.p('watch', '--status'), 'log', p.log()[-200:])
        try: f.close()
        except OSError: pass
        (m / 'fill').unlink(); show('room again, saved within 40 s:', p.wait(p2, s=40), 'log', p.log()[-300:]); p.p('watch', '--stop'); time.sleep(2)
        sh(f'sudo umount {m}' if LIN else f'hdiutil detach {m}')

@test
def power_loss():
    """The program is halted, and the disk image is read as it is then: what was never written out is gone."""
    if not LIN: return
    show(sh('sudo apt-get -qq install -y xfsprogs btrfs-progs exfatprogs dosfstools >/dev/null 2>&1; ls /sbin/mkfs*')[1])
    for fs, mk, opt in (() if os.environ.get('FLAT') else (('ext4', 'mkfs.ext4 -q -F', 'commit=300'), ('ext4wb', 'mkfs.ext4 -q -F', 'commit=300,data=writeback'), ('xfs', 'mkfs.xfs -q -f', ''), ('btrfs', 'mkfs.btrfs -q -f', 'commit=300'))) + (('vfat', 'mkfs.vfat', 'uid=1001'), ('vfat-dirs-made-before', 'mkfs.vfat', 'uid=1001')):
        m, img, snap, m2 = T / f'pl{fs}', T / f'pl{fs}.img', T / f'snap{fs}.img', T / f'snap{fs}'
        m.mkdir(exist_ok=True); m2.mkdir(exist_ok=True)
        opt = ('loop,' + opt).rstrip(',').replace('1001', str(os.getuid()))
        show(fs, sh(f'truncate -s 340M {img} && {mk} {img} >/dev/null && sudo mount -o {opt} {img} {m} && (sudo chown $(id -u) {m} || true)'))
        p = Proj('power', base=m, files={f'f{i}.ts': f'base {i}\n' for i in range(5)})
        if 'before' in fs: [(p.store / 'blobs' / f'{i:02x}').mkdir(exist_ok=True) for i in range(256)]
        os.sync(); flat = 'vfat' in fs
        acked, problems, n = [], 0, 0
        for r in range(22):
            n += 1
            f = f'f{rng.randrange(5)}.ts'; v = f'round {r} ' + 'y' * rng.choice([5, 9000, 60000]) + '\n'
            time.sleep(2.1 if flat else 0); p.w(f, v); c, o = p.p('loop', f) if r % 2 else p.p('loop')
            if p.has(v): acked.append(v.encode())
            else: show('not saved?', c, o)
            old = {g: p.r(g) for g in [f'f{i}.ts' for i in range(5)]}
            mode = r % 3; q = None
            if mode == 1:
                ids = [x for x in p.rows() if x[1] == f and isinstance(x[3], bytes)]
                q = subprocess.Popen([P, 'rewind', f, str(rng.choice(ids)[0])], cwd=p.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if mode == 2: q = subprocess.Popen([P, 'loop', '--gc'], cwd=p.root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            if q:
                time.sleep(rng.random() * .08)
                try: q.send_signal(signal.SIGSTOP)
                except ProcessLookupError: pass
            shutil.copyfile(img, snap)
            if q: q.send_signal(signal.SIGCONT); q.wait()
            c, o = sh(f'sudo mount -o loop,{"nouuid" if fs == "xfs" else "rw"}{",uid=%d" % os.getuid() if flat else ""} {snap} {m2}')
            if c: show('mount', o); continue
            try:
                root = m2 / p.root.name
                try: have = {x[3] for x in rows(root / '.git/paradox')}; bad = [x[:4] for x in rows(root / '.git/paradox') if isinstance(x[3], str)]
                except Exception as e: show('POWER LOSS: store unreadable', fs, mode, repr(e)[:200]); problems += 1; have = None
                if have is not None:
                    gone = [a[:8] for a in acked if a not in have]
                    if gone or bad: show('POWER LOSS: lost', fs, 'mode', mode, len(gone), 'of', len(acked), len(bad), [x[3] for x in bad[:2]]) if problems < 4 else 0; problems += 1
                if mode == 1:
                    now = (root / f).read_bytes() if (root / f).exists() and not flat else None; have = None if flat else have
                    if have is not None and now not in have and now != f'base {f[1]}\n'.encode(): show('POWER LOSS: file', fs, now and now[:30], len(now or b'')); problems += 1
            finally: sh(f'sudo umount {m2}')
        show(fs, 'cuts', n, 'problems', problems)
        sh(f'sudo umount {m}; rm -f {img} {snap}')

@test
def old_time():
    """Two saves of the same length very close together."""
    p = Proj('tick'); missed = 0; n = 0; end = time.time() + 60
    while time.time() < end:
        n += 1
        p.w('a.ts', f'first {n:06}\n')
        q = subprocess.Popen([P, 'loop', 'a.ts'], cwd=p.root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        k = 0
        while q.poll() is None: k += 1; p.w('a.ts', f'{k % 100000:05} {n:06}\n')
        last = p.r('a.ts'); p.p('loop', 'a.ts')
        if p.rows()[-1][3] != last: missed += 1; show('LAST SAVE NOT KEPT', last, p.rows()[-1]) if missed < 3 else 0
    show('same length, same tick: tries', n, 'missed', missed)

def storage(base, label):
    show('== storage', label)
    p = Proj('disk', base=base)
    show('init', p.p('init'), 'store', sorted(os.listdir(p.store)) if p.store.exists() else None)
    for i in range(4):
        v = f'quick {i}\n'; p.w('a.ts', v); c, o = p.p('loop', 'a.ts')
        if not p.has(v): show('SILENT LOSS' if not o else 'told', f'save {i} straight after another', c, o)
    time.sleep(2.2); p.w('a.ts', 'slow\n'); show('loop', p.p('loop', 'a.ts'), p.has('slow\n'))
    r = [x for x in p.rows() if x[1] == 'a.ts' and isinstance(x[3], bytes)]
    if r:
        show('rewind', p.p('rewind', 'a.ts', str(r[0][0])), p.r('a.ts') == r[0][3]); show('undo', p.p('rewind', 'a.ts', 'undo'), p.r('a.ts'))
        (p.root / 'a.ts').unlink(); show('rewind a deleted file', p.p('rewind', 'a.ts', str(r[0][0])), p.r('a.ts'))
        show('undo that', p.p('rewind', 'a.ts', 'undo'), p.r('a.ts')); p.p('rewind', 'a.ts', str(r[0][0]))
    show('watch', p.p('watch', '--background'))
    for i in range(3): p.w('sub/b.ts', f'watched {i}\n'); time.sleep(1.1 if i else 3); show('watched', i, p.has(f'watched {i}\n'))
    p.w('sub/b.ts', '//> note\nx\n'); show('commit', p.p('commit', '-m', 'c'), p.g('show', 'HEAD:sub/b.ts'), p.g('status', '--short'))
    for n in ('a.ts', 'sub/b.ts'): p.w(n, 'batch\n')
    p.p('loop'); show('rewind --at', p.p('rewind', '--at', time.strftime('%H:%M', time.localtime(time.time() - 60)), '--yes'), p.r('a.ts'), p.r('sub/b.ts'))
    show('log', p.log()[-400:], 'left', os.listdir(p.root)); return p

@test
def storages():
    if LIN:
        sh('sudo apt-get -qq install -y exfatprogs dosfstools nfs-kernel-server linux-modules-extra-$(uname -r) >/dev/null 2>&1; sudo modprobe exfat')
        for fs, mk, o in (('vfat', 'mkfs.vfat', f'uid={os.getuid()}'), ('exfat', 'mkfs.exfat', f'uid={os.getuid()}'), ('ext4fold', 'mkfs.ext4 -q -O casefold', '')):
            m = T / fs; m.mkdir(exist_ok=True)
            show(sh(f'truncate -s 300M {m}.img && {mk} {m}.img >/dev/null && sudo mount -o {("loop,"+o).rstrip(",")} {m}.img {m}; sudo chown $(id -u) {m}; stat -f -c %T {m}'))
            if not os.path.ismount(m): continue
            p = storage(m, fs)
            # pulled out while the watcher runs
            show('ordinary unmount while the watcher runs', sh(f'sudo umount {m}')); show(sh(f'sudo umount -l {m}; sudo losetup -D')); time.sleep(3)
            show('pulled out; watchers alive:', sh('pgrep -fa session-child'))
            sh('pkill -f session-child')
        d = T / 'nfsdir'; m = T / 'nfs'; d.mkdir(exist_ok=True); m.mkdir(exist_ok=True)
        show(sh(f'echo "{d} 127.0.0.1(rw,sync,no_subtree_check,no_root_squash,insecure)" | sudo tee /etc/exports; sudo systemctl restart nfs-kernel-server; sudo exportfs -ra; sudo mount -t nfs 127.0.0.1:{d} {m}; mount | grep nfs')[1][-400:])
        if os.path.ismount(m): p = storage(m, 'nfs'); p.p('watch', '--stop')
    if MAC:
        for fs in ('MS-DOS FAT32', 'ExFAT', 'HFS+', 'Case-sensitive APFS'):
            m = T / fs.replace(' ', '').replace('+', ''); m.mkdir(exist_ok=True)
            show(sh(f'hdiutil create -size 300m -fs "{fs}" -volname TRY {m}.dmg; hdiutil attach -mountpoint {m} {m}.dmg')[1][-200:])
            if not os.path.ismount(m): continue
            p = storage(m, fs); show('ordinary eject while the watcher runs', sh(f'hdiutil detach {m}')); show(sh(f'hdiutil detach -force {m}')); time.sleep(3)
            show('pulled out; watchers alive:', sh('pgrep -fl session-child')); sh('pkill -f session-child')
        d = pathlib.Path('/private/var/tmp/nfsdir'); m = T / 'nfs'; d.mkdir(exist_ok=True); m.mkdir(exist_ok=True)
        show(sh(f'echo "{d} -alldirs -mapall=$(id -u):$(id -g) localhost" | sudo tee /etc/exports; sudo nfsd enable; sudo nfsd restart; sleep 3; sudo mount -t nfs -o resvport localhost:{d} {m}; mount | grep nfs')[1][-500:])
        if os.path.ismount(m): p = storage(m, 'nfs'); p.p('watch', '--stop')
    if WIN:
        run(['git', 'config', '--global', 'safe.directory', '*'], T)
        for n, (fs, letter) in enumerate((('fat32', 'R'), ('exfat', 'S'))):
            v = T / f'{fs}.vhd'; s = T / 'dp.txt'
            s.write_text(f'create vdisk file="{v}" maximum=400 type=expandable\nselect vdisk file="{v}"\nattach vdisk\ncreate partition primary\nformat fs={fs} quick\nassign letter={letter}\n')
            show(run(['diskpart', '/s', s], T)[1][-300:])
            if not os.path.exists(letter + ':/'): continue
            p = storage(letter + ':/', fs)
            s.write_text(f'select vdisk file="{v}"\ndetach vdisk noerr\n'); show(run(['diskpart', '/s', s], T)[1][-200:]); time.sleep(3)
            show('pulled out; watcher', run(['tasklist', '/FI', 'IMAGENAME eq paradox.exe'], T)[1]); run(['taskkill', '/F', '/IM', 'paradox.exe'], T)
        u = '//localhost/' + str(T)[0] + '$' + str(T)[2:].replace('\\', '/') + '/unc'
        try: os.makedirs(u); p = storage(u, 'network folder ' + u); p.p('watch', '--stop')
        except OSError as e: show('unc', e)
main()
