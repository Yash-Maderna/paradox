"""The last second looks."""
from lib import *

@test
def waiting_saves_again():
    for holder in ('git add, git commit in main', 'git commit -a in worktree', 'git add, git commit in worktree'):
        for f in ('a.ts', 'only.ts'):
            if 'main' in holder and f == 'only.ts': continue
            lost = told = tries = later = 0; log = ''
            for attempt in range(7):
                p = Proj('wait', files={f'd/f{i}.ts': f'{i}\n' for i in range(900)} | {'a.ts': 'base\n'}); p.p('init'); p.g('add', '-A'); p.g('commit', '-qm', 'i')
                w = p.root.with_name(p.root.name + '-wt'); p.g('worktree', 'add', '-q', str(w), '-b', 'w')
                p.w('only.ts', 'new\n'); p.g('add', 'only.ts'); p.g('commit', '-qm', 'only'); run([P, 'loop'], w); p.p('loop')
                big, small = (p.root, w) if 'in main' in holder else (w, p.root)
                for i in range(900): (big / f'd/f{i}.ts').write_bytes(b'changed %d\n' % i)
                if 'add' in holder: run(['git', 'add', '-A'], big)
                q = subprocess.Popen(['git', 'commit', '-qm' if 'add' in holder else '-qam', 'big'], cwd=big, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                waited = False; end = time.time() + 10
                while time.time() < end and q.poll() is None and not waited:
                    time.sleep(.05); v = f'work {attempt} {rng.random()}\n'; (small / f).write_bytes(v.encode())
                    c, o = run([P, 'loop', f], small); waited = not p.has(v)
                q.wait(); time.sleep(1)
                if not waited: continue
                tries += 1
                if not p.has(v):
                    lost += 1; told += bool(o); log = p.log()[-230:]; left = len(list((p.store / 'pending').iterdir()))
                    if lost == 1: show('  first loss: `loop` answered', c, o, '; notes left', left, '; log', log)
                shutil.rmtree(p.root, ignore_errors=True); shutil.rmtree(w, ignore_errors=True)
            show(holder, '| save of', f, 'elsewhere had to wait', tries, 'never saved', lost, 'told', told)

@test
def watcher_full_disk():
    if WIN: return
    m = T / 'wfull'; m.mkdir()
    show(run(['bash', '-c', f'sudo mount -t tmpfs -o size=20m,uid=$(id -u) none {m}' if LIN else f'hdiutil create -size 40m -fs HFS+ -volname WF {m}.dmg && hdiutil attach -mountpoint {m} {m}.dmg'], T)[0])
    p = Proj('wf', base=m); show(p.p('watch', '--background'))
    with open(m / 'fill', 'wb', buffering=0) as f:
        for size in (1 << 20, 4096):
            try:
                while True: f.write(b'\1' * size)
            except OSError: pass
    os.truncate(m / 'fill', os.path.getsize(m / 'fill') - 30 * 1024); p.w('a.ts', 'typed on a full disk\n'); p.w('sub/b.ts', 'second file\n')
    for t in (5, 30, 60): 
        time.sleep(t); show(t, 's more: saved', p.has('typed on a full disk\n') if (p.store / 'index.sqlite3').exists() else None, p.p('watch', '--status'), p.log()[-250:])
    (m / 'fill').unlink(); show('room again after 95 s: saved by the watcher within 80 s', p.wait('typed on a full disk\n', s=80), p.wait('second file\n', s=2), p.p('watch', '--status'), p.log()[-300:])
    p.w('a.ts', 'next\n'); show('next save', p.wait('next\n'), 'the earlier one', p.has('typed on a full disk\n')); p.p('watch', '--stop')

@test
def start_and_idle_again():
    p = Proj('st'); p.p('init'); p.p('watch', '--background'); p.p('watch', '--stop'); time.sleep(2); p.w('a.ts', 'made while the watcher was off\n'); time.sleep(1); show(p.p('watch', '--background')); time.sleep(14)
    show('saved 14 s after start', p.has('made while the watcher was off\n')); p.w('a.ts', 'next\n'); p.wait('next\n'); show('kept after the next save', p.has('made while the watcher was off\n')); p.p('watch', '--stop')

@test
def mac_fat_rewind_again():
    if not MAC: return
    sh = lambda c: run(['bash', '-c', c], T)
    for fs in ('MS-DOS FAT32', 'ExFAT', 'HFS+', 'Case-sensitive APFS'):
        m = T / ('again' + fs.replace(' ', '').replace('+', '')); m.mkdir(); sh(f'hdiutil create -size 200m -fs "{fs}" -volname AG {m}.dmg; hdiutil attach -mountpoint {m} {m}.dmg')
        p = Proj('fat', base=m, files={f'{c}.ts': 'base\n' for c in 'abc'})
        for c in 'abc': p.w(c + '.ts', f'{c} new text\n')
        show('==', fs, p.p('loop')); c, o = p.p('rewind', 'a.ts', 'HEAD'); show('rewind', c, o, 'file now', p.r('a.ts'), 'folder', sorted(os.listdir(p.root)), 'safety copy', p.has('a new text\n'))
        named = [x for x in o.split() if '.pending-' in x]; show('the file the message names exists:', [os.path.exists(x.rstrip(':')) for x in named])
        time.sleep(61 - time.localtime().tm_sec); time.sleep(61); 
        for c in 'abc': p.w(c + '.ts', f'{c} later\n')
        p.p('loop'); show('rewind --at', p.p('rewind', '--at', time.strftime('%H:%M', time.localtime(time.time() - 1)), '--yes'), [p.r(c + '.ts') for c in 'abc']); sh(f'hdiutil detach -force {m}')
main()
