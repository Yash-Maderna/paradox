"""Saves that wait for a busy store, long places, last questions."""
from lib import *

@test
def waiting_saves():
    """`loop` answers 0 and leaves a note for the program that holds the store. Is the file saved in the end?"""
    for holder in ('paradox loop in main', 'git commit in main', 'paradox commit in main', 'git commit in worktree'):
        lost = told = tries = 0; log = ''
        for attempt in range(8):
            p = Proj('wait', files={f'd/f{i}.ts': f'{i}\n' for i in range(900)} | {'a.ts': 'base\n'}); p.p('init'); p.g('add', '-A'); p.g('commit', '-qm', 'i')
            w = p.root.with_name(p.root.name + '-wt'); p.g('worktree', 'add', '-q', str(w), '-b', 'w')
            p.w('only.ts', 'new\n'); p.g('add', 'only.ts'); p.g('commit', '-qm', 'only'); run([P, 'loop'], w); p.p('loop')
            big, small, f = (w, p.root, 'only.ts') if 'in worktree' in holder else (p.root, w, 'a.ts')
            for i in range(900): (big / f'd/f{i}.ts').write_bytes(b'changed %d\n' % i)
            cmd = {'paradox loop': [P, 'loop'], 'git commit': ['git', 'commit', '-qam', 'big'], 'paradox commi': [P, 'commit', '-m', 'big']}[holder.split(' in ')[0][:13]]
            q = subprocess.Popen(cmd, cwd=big, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(.12 + attempt * .04)
            v = f'only save {attempt} {rng.random()}\n'; (small / f).write_bytes(v.encode())
            c, o = run([P, 'loop', f], small); waited = (p.store / 'pending').exists() and any((p.store / 'pending').iterdir())
            q.wait(); time.sleep(.3)
            if not waited: continue
            tries += 1
            if not p.has(v):
                lost += 1; told += bool(o); log = p.log()[-260:]
                left = list((p.store / 'pending').iterdir())
                if lost == 1: show('  first loss: exit', c, 'says', o, 'notes still waiting', len(left), 'after one more `loop FILE`:', run([P, 'loop', f], small), p.has(v))
            shutil.rmtree(p.root, ignore_errors=True); shutil.rmtree(w, ignore_errors=True)
        show(holder, '| save in the other worktree had to wait', tries, 'times, never saved', lost, 'told', told, log)

@test
def waiting_unreadable():
    if WIN: return
    p = Proj('waitun', files={f'd/f{i}.ts': f'{i}\n' for i in range(900)} | {'a.ts': 'base\n'})
    for i in range(900): p.w(f'd/f{i}.ts', f'changed {i}\n')
    q = subprocess.Popen([P, 'loop'], cwd=p.root); time.sleep(.1); p.w('a.ts', 'held\n'); c, o = p.p('loop', 'a.ts'); os.chmod(p.root / 'a.ts', 0); q.wait(); os.chmod(p.root / 'a.ts', 0o644)
    show('a file that could not be read for a moment while waiting', c, o, 'saved', p.has('held\n'), 'notes', os.listdir(p.store / 'pending') if (p.store / 'pending').exists() else None, p.log())

@test
def long_place():
    if not WIN: return
    run(['git', 'config', '--global', 'core.longpaths', 'true'], T)
    for n in (120, 150, 165, 180, 200, 220):
        base = T / ('p' * (n - len(str(T)) - 15)); os.makedirs(base, exist_ok=True)
        p = Proj('root', base=base); p.w('a.ts', 'first\n'); p.w('sub/b.ts', 'first b\n')
        show('project folder of', len(str(p.root)), 'letters: loop', p.p('loop'), p.has('first\n') if (p.store / 'index.sqlite3').exists() else 'no store')
        p.w('a.ts', 'second\n'); show('   loop file', p.p('loop', 'a.ts'), 'saved', p.has('second\n') if (p.store / 'index.sqlite3').exists() else 'no store', p.log()[-220:])
        show('   watch', p.p('watch', '--background')[1][:160]); p.w('a.ts', 'third\n'); time.sleep(4); show('   watched', p.has('third\n') if (p.store / 'index.sqlite3').exists() else None); p.p('watch', '--stop')
        show('   rewind', p.p('rewind', 'a.ts', 'HEAD'), p.r('a.ts'), 'commit', p.p('commit', '-m', 'c')[0])

@test
def ignored_but_tracked():
    p = Proj('ign', files={'settings.ts': 'a\n', 'b.ts': 'b\n'}); p.w('.gitignore', 'settings.ts\n'); p.g('add', '-A'); p.g('commit', '-qm', 'i')
    show(p.p('watch', '--background')); p.w('settings.ts', 'mine\n'); p.w('b.ts', 'b2\n'); show('control', p.wait('b2\n', s=8), 'tracked but ignored file saved by the watcher', p.wait('mine\n', s=6), p.p('watch', '--status'), p.log()); p.p('watch', '--stop')
    show('loop', p.p('loop'), p.has('mine\n'))

@test
def sparse_and_split():
    for what in ('sparse', 'split'):
        p = Proj(what, files={'in/a.ts': 'a\n', 'out/b.ts': 'b\n', 'c.ts': 'c\n'})
        p.g('sparse-checkout', 'set', '--cone', '--sparse-index', 'in') if what == 'sparse' else (p.g('config', 'core.splitIndex', 'true'), p.g('update-index', '--split-index'))
        p.w('in/a.ts', '//> note\nnew\n'); show(what, p.p('loop'), p.has('//> note\nnew\n'), 'commit', p.p('commit', '-m', 's'), p.g('show', 'HEAD:in/a.ts'), p.g('ls-tree', '-r', '--name-only', 'HEAD'), p.g('status', '--short'), p.g('fsck')[0], [r[1:3] for r in p.rows()])
        p.w('in/a.ts', 'again\n'); show('  more', p.p('commit', '-m', 't')[0], p.g('status', '--short'), p.g('fsck')[0])
        if what == 'sparse': p.w('out/b.ts', 'outside\n'); show('  file put outside the cone', p.p('loop'), p.has('outside\n'), p.p('loop', 'out/b.ts'), p.has('outside\n'), p.p('commit', '-m', 'o'), p.g('status', '--short'))

@test
def deleted_then_cap():
    p = Proj('del', files={'gone.ts': 'base\n', 'a.ts': 'x\n'}); p.p('loop'); (p.store / 'config.toml').write_text('store_cap_bytes = 1500000\n')
    p.w('gone.ts', 'hours of work, never committed\n'); p.p('loop'); (p.root / 'gone.ts').unlink(); p.p('loop')
    for i in range(400):
        p.w('a.ts', f'{i}\n' + ''.join(rng.choice('abcdefghij') for _ in range(3000))); c, o = p.p('loop', 'a.ts')
        if not p.has('hours of work, never committed\n'): break
    show('gone after', i, 'saves of another file; says', c, o, p.p('loops', 'gone.ts'), p.log())
main()
