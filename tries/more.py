"""Second looks, big projects, many at once, unusual projects."""
from lib import *
import unicodedata, threading

def put(p, n, v):
    with open(p.root / n, 'wb') as f: f.write(v.encode())

@test
def again_case_and_accents():
    if LIN: return
    for start_after in (False, True):
        p = Proj('again', files={'src/Foo.ts': 'one\n', 'src/other.ts': 'one\n', 'Deep/x.ts': 'one\n'})
        if not start_after: p.p('watch', '--background'); time.sleep(1)
        os.rename(p.root / 'src/Foo.ts', p.root / 'src/foo.ts'); os.rename(p.root / 'Deep', p.root / 'deep'); time.sleep(3)
        if start_after: p.p('watch', '--background'); time.sleep(1)
        time.sleep(11)
        show('watcher started', 'after' if start_after else 'before', 'the rename', p.p('watch', '--status'))
        for i in range(2):
            put(p, 'src/foo.ts', f'foo {i}\n'); show('foo.ts alone', i, p.wait(f'foo {i}\n', s=12))
        put(p, 'src/foo.ts', 'foo 8\n'); put(p, 'src/other.ts', 'other 8\n'); show('control, other.ts', p.wait('other 8\n', s=12), 'foo.ts changed with it', p.wait('foo 8\n', s=12))
        put(p, 'deep/x.ts', 'deep\n'); show('file in a folder whose case changed', p.wait('deep\n', s=12))
        show('status', p.g('status', '--short')); p.p('watch', '--stop'); time.sleep(1)
        put(p, 'src/foo.ts', 'hook\n'); show('AI hook', p.p('loop', '--hook', 'claude', input=('{"tool_input":{"file_path":"%s"}}' % (p.root / 'src/foo.ts').as_posix()).encode()), p.has('hook\n'), 'log', p.log())
    if not MAC: return
    p = Proj('accent', files={unicodedata.normalize('NFD', n): 'one\n' for n in ('Übersicht.md', 'café/plain.ts')} | {'plain.ts': 'one\n'})
    p.p('init'); p.p('watch', '--background'); time.sleep(11)
    for n in ('Übersicht.md', 'café/plain.ts', 'plain.ts'):
        d = unicodedata.normalize('NFD', n)
        put(p, d, n + ' edit\n'); show('watcher', n, 'name decomposed on disk:', p.wait(n + ' edit\n', s=14))
        put(p, d, n + ' hook\n'); show('   AI hook', p.p('loop', '--hook', 'claude', input=('{"tool_input":{"file_path":"%s"}}' % (p.root / d)).encode()), p.has(n + ' hook\n'))
        show('   rewind', p.p('rewind', d, 'HEAD'), p.r(d))
    p.p('watch', '--stop')

@test
def hidden_again():
    p = Proj('hidden'); p.g('update-index', '--skip-worktree', 'a.ts')
    p.p('watch', '--background'); put(p, 'a.ts', 'local one\n'); show('watcher, skip-worktree', p.wait('local one\n', s=8)); p.p('watch', '--stop'); time.sleep(1.5)
    put(p, 'a.ts', 'local two\n'); p.p('commit', '-m', 'x', '--allow-empty'); show('after a commit or scan: loop a.ts', p.p('loop', 'a.ts'), p.has('local two\n'))
    put(p, 'a.ts', 'local three\n'); show('git checkout -f', p.p('loop'), p.has('local three\n'))
    p = Proj('filter', files={'n.ipynb': '{"out": 1}\n', '.gitattributes': '*.ipynb filter=strip\n'})
    p.g('config', 'filter.strip.clean', 'sed s/out.*/out/'); p.g('add', '-A'); p.g('commit', '-qm', 'f')
    put(p, 'n.ipynb', '{"out": 2}\n'); show('change that a clean filter hides: loop', p.p('loop'), p.has('{"out": 2}\n'), 'loop file', p.p('loop', 'n.ipynb'), p.has('{"out": 2}\n'))

@test
def sizes():
    p = Proj('size'); lim = 2097152
    for n in (lim - 1, lim, lim + 1):
        v = b'z' * (n - 1) + b'\n'; p.w('a.ts', v); show(n, p.p('loop', 'a.ts'), p.has(v), 'scan', p.p('loop'))
    p.w('a.ts', 'small\n'); p.p('loop', 'a.ts'); i = p.rows()[-1][0]; p.w('a.ts', b'z' * (lim + 5))
    show('rewind over an oversized file', p.p('rewind', 'a.ts', str(i)), len(p.r('a.ts')))
    p.w('a.ts', 'text\n'); p.p('loop', 'a.ts'); p.w('a.ts', b'x\0y'); show('rewind over a binary', p.p('rewind', 'a.ts', str(i)), p.r('a.ts'))
    p.w('a.ts', 'text\n'); p.w('a.ts', 'a\n'); p.p('loop')
    if shutil.disk_usage(T).free > 12 << 30 and not MAC:
        with open(p.root / 'huge.ts', 'wb') as f:
            f.write(b'//> private\n'); 
            for _ in range(2300): f.write(b'0123456789abcde\n' * 65536)
        t = time.time(); show('2.3 GB file with a note: commit', p.p('commit', '-m', 'huge', timeout=600), int(time.time() - t), 's'); show(p.g('status', '--short'), p.g('cat-file', '-s', 'HEAD:huge.ts'), (p.root / 'huge.ts').stat().st_size, p.p('loop', 'huge.ts'), p.log()[-300:])
        shutil.rmtree(p.root, ignore_errors=True)

@test
def many_files():
    n = 100000 if LIN else 30000
    p = Proj('many', init=False)
    for i in range(n): 
        if i % 500 == 0: (p.root / f'd{i//500}').mkdir()
        (p.root / f'd{i//500}/f{i}.ts').write_bytes(b'base %d\n' % i)
    p.g('add', '-A', timeout=600); p.g('commit', '-qm', 'many', timeout=600)
    t = time.time(); show('first loop', p.p('loop'), round(time.time() - t, 1)); show('watch', p.p('watch', '--background'))
    for i in range(0, n, n // 3000): (p.root / f'd{i//500}/f{i}.ts').write_bytes(b'burst %d\n' % i)
    want = {b'burst %d\n' % i for i in range(0, n, n // 3000)}; t = time.time(); missing = None
    while time.time() - t < 90:
        missing = len(want - {r[3] for r in p.rows()})
        if not missing: break
        time.sleep(3)
    show('burst of', len(want), 'missing', missing, 'after', round(time.time() - t, 1), p.p('watch', '--status'), p.log()[-300:])
    (p.root / 'd0/f1.ts').write_bytes(b'one\n'); show('single', p.wait('one\n', s=15)); p.p('watch', '--stop')
    for i in range(0, n, 2): (p.root / f'd{i//500}/f{i}.ts').write_bytes(b'half %d\n' % i)
    t = time.time(); show('loop of half of them', p.p('loop', timeout=500), round(time.time() - t, 1)); have = {r[3] for r in p.rows()}; show('missing', sum(b'half %d\n' % i not in have for i in range(0, n, 2)))
    t = time.time(); show('commit', p.p('commit', '-m', 'half', timeout=500)[0], round(time.time() - t, 1), p.log()[-300:])

@test
def many_versions_and_cap():
    p = Proj('cap', files={'a.ts': 'x\n', 'gone.ts': 'x\n', 'quiet.ts': 'x\n'}); p.p('loop')
    (p.store / 'config.toml').write_text('store_cap_bytes = 1500000\n')
    p.w('gone.ts', 'precious text, then deleted\n'); p.w('quiet.ts', 'precious quiet\n'); p.p('loop'); (p.root / 'gone.ts').unlink(); p.p('loop'); said = {}
    for i in range(1200):
        p.w('a.ts', f'{i}\n' + ''.join(rng.choice('abcdefghij') for _ in range(3000))); c, o = p.p('loop', 'a.ts')
        said[(c, o)] = said.get((c, o), 0) + 1
    rs = p.rows(); show(said, len(rs), 'versions; newest kept', rs[-1][3] == p.r('a.ts'), 'bad', [r for r in rs if isinstance(r[3], str)][:2], p.p('loop', '--stats'))
    show('quiet file kept', p.has('precious quiet\n'), 'last text of the deleted file kept', p.has('precious text, then deleted\n'), 'deleted file now', p.p('loops', 'gone.ts'))
    (p.store / 'config.toml').write_text(''); t = time.time()
    for i in range(1500): p.w('a.ts', f'{i}\n'); p.p('loop', 'a.ts')
    show('1500 more', round(time.time() - t, 1), 's', len(p.rows())); t = time.time(); show('loops', len(p.p('loops', 'a.ts')[1]), round(time.time() - t, 2))

@test
def at_once():
    p = Proj('crowd', files={f'f{i}.ts': 'base\n' for i in range(12)}); p.p('init'); p.g('add', '-A'); p.g('commit', '-qm', 'i')
    wt = p.root.with_name(p.root.name + '-wt'); p.g('worktree', 'add', '-q', str(wt), '-b', 'w2')
    show('watch', p.p('watch', '--background'), 'watch in worktree', run([P, 'watch', '--background'], wt))
    said, stop, lock = {}, time.time() + 45, threading.Lock()
    def say(w, c, o):
        if c or o:
            k = (w, c, o[:160]); 
            with lock: said[k] = said.get(k, 0) + 1
    def writer(k, root):
        r, j = random.Random(k), 0
        while time.time() < stop:
            j += 1; f = f'f{k}.ts'; 
            try: (root / f).write_bytes(f'{root.name} {k} {j}\n'.encode())
            except OSError: continue
            say('loop', *run([P, 'loop', f], root)); time.sleep(r.random() * .05)
    def user():
        r, j = random.Random(99), 0
        while time.time() < stop:
            j += 1; (p.root / 'f11.ts').write_bytes(b'u %d\n' % j); w = r.choice(['git', 'git2', 'par', 'gc', 'rew', 'status', 'stash'])
            a = {'git': ['git', 'commit', '-qam', 'x'], 'git2': ['git', 'add', '-A'], 'par': [P, 'commit', '-m', 'x'], 'gc': [P, 'loop', '--gc'], 'rew': [P, 'rewind', 'f11.ts', 'HEAD'], 'status': ['git', 'status', '--short'], 'stash': ['git', 'branch', '-f', 'z']}[w]
            c, o = run(a, p.root); say(' '.join(map(str, a[1:3])), c if c != 1 or 'nothing' not in o else 0, '' if c in (0, 1) and 'fatal' not in o and 'rror' not in o else o)
    ts = [threading.Thread(target=writer, args=(k, p.root)) for k in range(4)] + [threading.Thread(target=writer, args=(k, wt)) for k in range(3)] + [threading.Thread(target=user)]
    [t.start() for t in ts]; [t.join() for t in ts]; time.sleep(3)
    have = {r[3] for r in p.rows()}
    for root, ks in ((p.root, range(4)), (wt, range(3))):
        for k in ks:
            d = (root / f'f{k}.ts').read_bytes()
            if d not in have and run(['git', 'log', '--all', '--oneline', '-S', d.decode().strip()], p.root)[1] == '': show('LAST SAVE MISSING', root.name, k, d)
    for k, v in sorted(said.items(), key=lambda x: -x[1])[:15]: show(v, 'x', k)
    show('bad', [r[:4] for r in p.rows() if isinstance(r[3], str)][:3], 'pending', os.listdir(p.store / 'pending') if (p.store / 'pending').exists() else '', 'fsck', p.g('fsck'), 'lock', (p.root / '.git/index.lock').exists(), p.log()[-400:]); p.p('watch', '--stop')

@test
def kinds():
    F = ('-c', 'protocol.file.allow=always')
    def chk(r, root, f, label, store, cmd=None):
        v = f'{label} {rng.random()}\n'; (root / f).write_bytes(v.encode()); c, o = run([P, *(cmd or ('loop', f))], r)
        ok = store.exists() and v.encode() in {x[3] for x in rows(store)}; show('ok' if ok else 'told' if o else 'SILENT LOSS', label, c, o[:250]); return ok
    s = Proj('inner'); p = Proj('outer'); show(p.g(*F, 'submodule', 'add', '-q', str(s.root), 'mod')); p.g('commit', '-qm', 'm'); st = p.root / '.git/modules/mod/paradox'
    chk(p.root / 'mod', p.root / 'mod', 'a.ts', 'in the submodule', st); chk(p.root, p.root, 'mod/a.ts', 'submodule file from outside', st); chk(p.root, p.root, 'mod/a.ts', 'submodule file, loop outside', st, ('loop',))
    show('watch outside', p.p('watch', '--background')); (p.root / 'mod/a.ts').write_bytes(b'mod watched\n'); time.sleep(3); show('submodule file saved by the outer watcher', st.exists() and b'mod watched\n' in {x[3] for x in rows(st)}); p.p('watch', '--stop')
    (p.root / 'mod/a.ts').write_bytes(b'mod ai\n'); show('AI hook from outside', p.p('loop', '--hook', 'claude', input=('{"tool_input":{"file_path":"%s"}}' % (p.root / 'mod/a.ts').as_posix()).encode()), b'mod ai\n' in {x[3] for x in rows(st)}, p.log())
    show('commit outside', p.p('commit', '-m', 'o'), p.g('status', '--short'))
    # a project inside another, not a submodule
    p = Proj('nest'); (p.root / 'in').mkdir(); run(['git', 'init', '-q'], p.root / 'in'); (p.root / 'in/x.ts').write_text('x'); run(['git', 'add', '-A'], p.root / 'in'); run(['git', 'commit', '-qm', 'x'], p.root / 'in')
    chk(p.root, p.root, 'in/x.ts', 'inner file from outside', p.root / 'in/.git/paradox'); show('track', p.p('track', 'in/x.ts')); show('commit', p.p('commit', '-m', 'q'), p.g('ls-files', '--stage'))
    b = T / f'bare{rng.random()}'; run(['git', 'init', '-q', '--bare', b], T); show('bare', run([P, 'loop'], b), run([P, 'init'], b), run([P, 'watch'], b, timeout=10))
    # worktrees
    p = Proj('wt'); w = p.root.with_name(p.root.name + 'w'); p.g('worktree', 'add', '-q', str(w)); chk(w, w, 'a.ts', 'worktree', p.store); mine = (w / 'a.ts').read_bytes()
    w2 = w.with_name(w.name + '2'); show('move', p.g('worktree', 'move', str(w), str(w2))); show('loops after move', run([P, 'loops', 'a.ts'], w2)[1].count('save'))
    chk(w2, w2, 'a.ts', 'moved worktree', p.store); show('remove', p.g('worktree', 'remove', '--force', str(w2))); show('copies kept', mine in {x[3] for x in p.rows()}); p.p('loop', '--gc'); p.p('commit', '-m', 'x', '--allow-empty'); show('after gc', mine in {x[3] for x in p.rows()})
    # sparse, sparse index, split index
    p = Proj('sparse', files={'in/a.ts': 'a\n', 'out/b.ts': 'b\n', 'c.ts': 'c\n'}); p.g('sparse-checkout', 'set', '--cone', '--sparse-index', 'in'); p.g('config', 'core.splitIndex', 'true'); p.p('init')
    chk(p.root, p.root, 'in/a.ts', 'sparse', p.store); p.w('in/a.ts', '//> note\nnew\n'); show('commit', p.p('commit', '-m', 's'), p.g('show', 'HEAD:in/a.ts'), p.g('ls-tree', '-r', '--name-only', 'HEAD'), p.g('status', '--short'), p.g('fsck'), p.p('loop'), [r[1:3] for r in p.rows()])
    p.w('out/b.ts', 'outside the cone\n'); show('file made outside the cone: loop', p.p('loop'), p.has('outside the cone\n'), p.p('loop', 'out/b.ts'), p.has('outside the cone\n')); show('commit', p.p('commit', '-m', 't'), p.g('status', '--short'))
    # partial clone with renames in between
    s = Proj('server'); s.g('config', 'uploadpack.allowFilter', 'true'); q = T / f'part{rng.random()}'
    show(run(['git', 'clone', '-q', '--filter=blob:none', 'file://' + ('/' if WIN else '') + s.root.as_posix(), q], T)); (q / 'a.ts').write_bytes(b'base\n' * 9 + b'mine\n'); run([P, 'loop'], q); run(['git', 'stash', '-q'], q)
    s.w('a.ts', 'base\n' * 9 + 'mine\nsrv\n'); s.g('commit', '-qam', '1'); s.g('mv', 'a.ts', 'z.ts'); s.w('z.ts', 'base\n' * 9 + 'mine\nsrv\nmore\n'); s.g('commit', '-qam', '2'); s.w('z.ts', 'end\n'); s.g('commit', '-qam', '3')
    show('pull', run(['git', 'pull', '-q', '--ff-only'], q)); chk(q, q, 'z.ts', 'partial clone', q / '.git/paradox'); show('copies of the renamed file', run([P, 'loops', 'z.ts'], q), (q / '.git/paradox/log').read_text() if (q / '.git/paradox/log').exists() else '')

@test
def deep_and_long():
    d = '/'.join(['deep' + 'x' * 20] * (9 if WIN else 120)); p = Proj('deep', init=False)
    p.g('config', 'core.longpaths', 'true'); f = p.root / d
    try: f = pathlib.Path('\\\\?\\' + str(p.root) + '\\' + d.replace('/', '\\')) if WIN else f; os.makedirs(f) if WIN else None
    except OSError as e: show(e); return
    if not WIN:
        here = os.getcwd(); os.chdir(p.root)
        for part in d.split('/'): os.mkdir(part); os.chdir(part)
        open('a.ts', 'w').write('base\n'); os.chdir(p.root)
    else: (f / 'a.ts').write_bytes(b'base\n')
    show(p.g('add', '-A')); show(p.g('commit', '-qm', 'deep')); n = d + '/a.ts'; full = (f / 'a.ts') if WIN else p.root / n
    try: open(full, 'wb').write(b'deep edit\n')
    except OSError as e: show('the system itself', e); os.chdir(here); return
    show(len(n), 'loop', p.p('loop', n), p.has('deep edit\n')); show('watch', p.p('watch', '--background')); open(full, 'wb').write(b'deep watched\n'); show('watched', p.wait('deep watched\n', s=8)); show('rewind', p.p('rewind', n, 'HEAD'), open(full, 'rb').read(), p.log()); p.p('watch', '--stop'); show(p.p('commit', '-m', 'd'))

@test
def links():
    if WIN: return
    p = Proj('links', files={'real.ts': 'one\n', 'dir/x.ts': 'one\n'}); os.symlink('real.ts', p.root / 'l.ts'); p.g('add', '-A'); p.g('commit', '-qm', 'l')
    (p.root / 'l.ts').write_text('through the link\n'); show('loop link', p.p('loop', 'l.ts'), p.has('through the link\n'), 'loop', p.p('loop'), p.has('through the link\n'))
    p.p('watch', '--background'); (p.root / 'l.ts').write_text('watched link\n'); show('watch', p.wait('watched link\n', s=5))
    out = p.root.with_name(p.root.name + 'out'); shutil.move(p.root / 'dir', out); os.symlink(out, p.root / 'dir'); (p.root / 'dir/x.ts').write_text('moved out\n')
    show('folder became a link: loop file', p.p('loop', 'dir/x.ts'), 'loop', p.p('loop'), p.has('moved out\n'), 'rewind', p.p('rewind', 'dir/x.ts', 'HEAD'), (out / 'x.ts').read_text()); p.p('watch', '--stop')
    os.link(p.root / 'real.ts', p.root.with_name(p.root.name + 'hard')); p.w('real.ts', 'hard\n'); p.p('loop'); show('hard link', p.p('rewind', 'real.ts', 'HEAD'), p.r('real.ts'), p.root.with_name(p.root.name + 'hard').read_bytes())
main()
