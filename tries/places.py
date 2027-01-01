"""Names, rights, kinds of projects, damaged stores."""
from lib import *
import unicodedata

def checked(p, label, name, data, *cmd):
    """Run a saving command and say whether the contents are really there."""
    c, o = p.p(*cmd)
    try: ok = p.has(data)
    except Exception as e: ok = f'store unreadable {e}'
    flag = 'ok' if ok is True else ('told' if o else 'SILENT LOSS')
    show(f'{flag}: {label}: exit={c} saved={ok} says={o!r}')
    if ok is not True: show('   log:', p.log()[-300:])
    return ok

def watch(p):
    show('  watch:', p.p('watch', '--background'))
def unwatch(p):
    p.p('watch', '--stop')
    for _ in range(40):
        if p.p('watch', '--status')[1].startswith('not running'): return
        time.sleep(.25)
    show('  watcher did not stop')

@test
def case_only_rename():
    if LIN: return
    p = Proj('case', files={'Foo.ts': 'one\n', 'sub/Bar.ts': 'one\n'})
    watch(p)
    for d, a, b in (('', 'Foo.ts', 'foo.ts'), ('sub/', 'Bar.ts', 'bar.ts')):
        os.rename(p.root / (d + a), p.root / (d + 'x~')); os.rename(p.root / (d + 'x~'), p.root / (d + b))
        time.sleep(12)
        for i in range(3):
            v = f'after rename {d}{i}\n'
            with open(p.root / (d + b), 'wb') as f: f.write(v.encode())
            show(f'watcher saved edit {i} in {d}{b} after a rename that only changed case:', p.wait(v, s=20))
    show('git status', p.g('status', '--short'), p.g('ls-files'))
    unwatch(p)
    for d, b in (('', 'foo.ts'), ('sub/', 'bar.ts')):
        v = f'by hand {d}\n'; p.w(d + b, v)
        checked(p, f'loop {d+b}', d + b, v, 'loop', d + b)
        checked(p, 'loop', d + b, v, 'loop')
        show('loops of new case', p.p('loops', d + b)[1][:300])

@test
def nfd_names():
    if WIN: return
    for norm in ('NFD', 'NFC'):
        n = unicodedata.normalize(norm, 'übung/größe é.ts')
        p = Proj('nfd', files={n: 'one\n', 'plain.ts': 'x\n'})
        show(norm, 'on disk', os.listdir(p.root), 'git has NFC' if unicodedata.normalize('NFC', n).encode() in subprocess.run(['git', 'ls-files', '-z'], cwd=p.root, stdout=subprocess.PIPE).stdout else 'git has other')
        watch(p)
        time.sleep(2)
        for i in range(3):
            v = f'{norm} edit {i}\n'
            with open(p.root / n, 'wb') as f: f.write(v.encode())
            show(norm, 'watcher saved edit', i, p.wait(v, s=14))
        v = norm + ' atomic\n'; p.w(n, v, atomic=True)
        show(norm, 'watcher saved atomic edit', p.wait(v, s=14))
        unwatch(p)
        v = norm + ' hand\n'; p.w(n, v)
        checked(p, norm + ' loop file', n, v, 'loop', n)
        show(norm, 'loops', p.p('loops', n)[1][:400])
        other = unicodedata.normalize('NFC' if norm == 'NFD' else 'NFD', n)
        if MAC: show(norm, 'loops by the other spelling', p.p('loops', other)[1][:300])
        v2 = norm + ' later\n'; p.w(n, v2)
        show(norm, 'rewind HEAD', p.p('rewind', n, 'HEAD'), p.r(n), 'kept', p.has(v2))
        show(norm, 'undo', p.p('rewind', n, 'undo'), p.r(n))

@test
def strange_names():
    names = ['two words.ts', "it's.ts", '-dash.ts', '--help', 'x#y.ts', 'a;b&c.ts', '$HOME.ts', '%PATH%.ts', '[a-z].ts', 'ends with dots...x', ' lead.ts', '😀.ts', 'a' * 200 + '.ts']
    if not WIN: names += ['line\nbreak.ts', 'quote".ts', 'tab\t.ts', 'star*.ts', 'back\\slash.ts', 'trail ', 'colon:x.ts', 'cr\r.ts']
    p = Proj('names', files={n: 'base\n' for n in names})
    watch(p)
    want = {}
    for i, n in enumerate(names):
        want[n] = f'watched {i}\n'; p.w(n, want[n])
    time.sleep(6)
    for n in names:
        if not p.wait(want[n], n, s=2): show('SILENT LOSS? watcher', n)
    unwatch(p)
    for i, n in enumerate(names):
        v = f'by hand {i}\n'; p.w(n, v)
        c, o = p.p('loop', '--', n)
        if not p.has(v, n): show('NOT SAVED', n, c, o)
        ids = [r[0] for r in p.rows() if r[1] == n and r[3] == want[n].encode()]
        if ids:
            c, o = p.p('rewind', '--', n, str(ids[0]))
            if p.r(n) != want[n].encode(): show('REWIND FAILED', n, c, o)
            c, o = p.p('rewind', '--', n, 'undo')
            if p.r(n) != v.encode(): show('UNDO FAILED', n, c, o)
    show(p.p('commit', '-m', 'all'), 'status after', p.g('status', '--short'))
    show('fsck', p.g('fsck', '--strict'))

@test
def non_utf8():
    if not LIN: return
    p = Proj('latin')
    old, new = os.fsencode(p.root) + b'/gr\xfc\xdfe.ts', os.fsencode(p.root) + b'/gr\xfc\xdfe2.ts'
    open(old, 'wb').write(b'latin\n' * 20)
    p.g('add', '-A'); p.g('commit', '-qm', 'latin')
    open(old, 'wb').write(b'//> note\nlatin changed\n')
    show('loop latin file', run([P.encode(), b'loop', b'gr\xfc\xdfe.ts'], p.root))
    show('loop all', p.p('loop'), 'log', p.log())
    show('loop . ', p.p('loop', '.'))
    show('saved', p.has('//> note\nlatin changed\n'))
    p.w('a.ts', 'beside latin\n'); checked(p, 'other file beside latin', 'a.ts', 'beside latin\n', 'loop', 'a.ts')
    show('page/commit', p.p('commit', '-m', 'x'), p.g('show', '--stat'), p.g('grep', '-n', 'note', 'HEAD'))
    os.rename(old, new); p.g('add', '-A')
    p.w('a.ts', 'staged latin rename\n'); checked(p, 'loop FILE with a staged latin rename', 'a.ts', 'staged latin rename\n', 'loop', 'a.ts')
    p.w('a.ts', 'staged latin rename 2\n'); checked(p, 'loop with a staged latin rename', 'a.ts', 'staged latin rename 2\n', 'loop')
    p.g('mv', 'sub/b.ts', 'sub/c.ts'); p.w('sub/c.ts', 'base b\n//c\n')
    p.g('commit', '-qm', 'ren')
    checked(p, 'loop after commit', 'a.ts', 'staged latin rename 2\n', 'loop')
    show('log', p.log())

@test
def renamed_beside_latin():
    if not LIN: return
    p = Proj('latin2', files={'a.ts': 'x\n' * 30, 'b.ts': 'y\n' * 30})
    open(os.fsencode(p.root) + b'/\xfc.ts', 'wb').write(b'l\n' * 30); p.g('add', '-A'); p.g('commit', '-qm', 'l')
    p.w('b.ts', 'y\n' * 30 + 'mine\n'); p.p('loop', 'b.ts')
    os.rename(os.fsencode(p.root) + b'/\xfc.ts', os.fsencode(p.root) + b'/\xfd.ts')
    os.rename(p.root / 'b.ts', p.root / 'c.ts'); p.g('add', '-A'); p.g('commit', '-qm', 'both')
    p.p('loop'); show('copies under the new name', p.p('loops', 'c.ts')); show(p.p('loops', 'b.ts')); show(p.log())

@test
def rights():
    if WIN: 
        p = Proj('ro'); p.w('a.ts', 'two\n'); p.p('loop', 'a.ts'); first = p.rows()[0][0]
        p.w('a.ts', 'three\n'); os.chmod(p.root / 'a.ts', stat.S_IREAD)
        show('loop readonly', p.p('loop', 'a.ts'), p.has('three\n'))
        show('rewind readonly', p.p('rewind', 'a.ts', str(first)), p.r('a.ts'), os.listdir(p.root))
        show('undo', p.p('rewind', 'a.ts', 'undo'), p.r('a.ts'), os.listdir(p.root))
        show('loop again', p.p('loop'), os.listdir(p.root), p.log())
        show('status', p.g('status', '--short'))
        return
    def two(p, t):
        p.w('a.ts', t + 'A\n'); p.w('sub/b.ts', t + 'B\n')
    p = Proj('rights'); two(p, 'unreadable '); os.chmod(p.root / 'a.ts', 0)
    show('unreadable: loop file', p.p('loop', 'a.ts')); show('unreadable: loop two', p.p('loop', 'a.ts', 'sub/b.ts')); show('unreadable: loop', p.p('loop')); show('log', p.log())
    os.chmod(p.root / 'a.ts', 0o644)
    for what, change, back in (
        ('whole store read-only', ['chmod', '-R', 'a-w', '.git/paradox'], ['chmod', '-R', 'u+w', '.git/paradox']),
        ('store owned by root', ['sudo', 'chown', '-R', 'root', '.git/paradox'], ['sudo', 'chown', '-R', str(os.getuid()), '.git/paradox']),
        ('blobs owned by root', ['sudo', 'chown', '-R', 'root', '.git/paradox/blobs'], ['sudo', 'chown', '-R', str(os.getuid()), '.git/paradox']),
        ('blobs unreadable', ['chmod', '000', '.git/paradox/blobs'], ['chmod', '755', '.git/paradox/blobs']),
    ):
        p = Proj('rights'); two(p, 'before '); p.p('loop')
        show('==', what, run(change, p.root))
        for i, cmd in enumerate((('loop', 'a.ts'), ('loop', 'a.ts', 'sub/b.ts'), ('loop',))):
            two(p, f'{what} {i} '); checked(p, ' '.join(cmd), 'a.ts', f'{what} {i} A\n', *cmd)
        show('hook', p.p('loop', '--hook', 'claude', input=('{"tool_input":{"file_path":"%s"}}' % (p.root / 'a.ts')).encode()))
        show('watch', p.p('watch', '--background')); show('status', p.p('watch', '--status'))
        two(p, 'watched '); time.sleep(3); show('watched saved', p.has('watched A\n'))
        show('rewind', p.p('rewind', 'a.ts', 'HEAD'), p.r('a.ts'))
        show('commit', p.p('commit', '-m', 'c'))
        show('back', run(back, p.root)); two(p, 'healed ')
        checked(p, 'healed', 'a.ts', 'healed A\n', 'loop'); p.p('watch', '--stop')
    # `sudo paradox loop` once, as with a container that runs as root
    p = Proj('sudo'); two(p, 'mine '); p.p('loop')
    two(p, 'by root '); show('sudo loop', run(['sudo', '-E', P, 'loop'], p.root))
    show(run(['bash', '-c', 'find .git/paradox -user root | sed "s/[0-9a-f]\\{50,\\}/H/" | sort | uniq -c | head -20'], p.root))
    for i in range(30):
        two(p, f'after root {i} ')
        c, o = p.p('loop')
        if not p.has(f'after root {i} A\n') or not p.has(f'after root {i} B\n'): show('after sudo NOT SAVED', i, c, o, p.log()[-200:]); break
    for i in range(300):
        two(p, f'more {i} '); c, o = p.p('loop')
        if c or o: show(i, c, o); break
    want = [f'more {i} {x}\n' for i in range(i) for x in 'AB']; have = {r[3] for r in p.rows()}
    show('after one sudo run: not kept', sum(w.encode() not in have for w in want), 'of', len(want), 'log', p.log()[-300:])
    # read-only folder and file
    p = Proj('rofolder'); p.w('sub/b.ts', 'two\n'); p.p('loop'); os.chmod(p.root / 'sub', 0o555)
    show('rewind in read-only folder', p.p('rewind', 'sub/b.ts', 'HEAD'), p.r('sub/b.ts')); os.chmod(p.root / 'sub', 0o755)
    show('loop after', p.p('loop'), p.log(), os.listdir(p.root / 'sub'))
    os.chmod(p.root / 'sub/b.ts', 0o444); show('rewind read-only file', p.p('rewind', 'sub/b.ts', 'HEAD'), p.r('sub/b.ts'), oct((p.root / 'sub/b.ts').stat().st_mode))
    run(['sudo', 'chown', 'root', 'a.ts'], p.root); show('rewind a file of root', p.p('rewind', 'a.ts', 'HEAD'), (p.root / 'a.ts').stat().st_uid)
    run(['sudo', 'chown', '-R', 'root', '.'], p.root); show('everything of root', p.p('loop'), p.p('rewind', 'a.ts', 'HEAD')); run(['sudo', 'rm', '-rf', p.root], T)

@test
def watch_start():
    p = Proj('start'); p.w('a.ts', 'edited before the watcher\n'); watch(p); time.sleep(4)
    show('edit made before `watch` starts is saved after 4 s:', p.has('edited before the watcher\n'))
    p.w('a.ts', 'next save\n'); p.wait('next save\n'); show('and after the next save:', p.has('edited before the watcher\n')); unwatch(p)
    p = Proj('build', files={d + '/x.ts': 'base\n' for d in ('build', 'dist', 'out', 'target', 'src', 'src/build', 'node_modules')})
    watch(p); show(p.p('watch', '--status'))
    for d in ('build', 'dist', 'out', 'target', 'src', 'src/build', 'node_modules'): p.w(d + '/x.ts', f'edit {d}\n')
    time.sleep(8)
    for d in ('build', 'dist', 'out', 'target', 'src', 'src/build', 'node_modules'): show('tracked file in', d, 'saved by the watcher:', p.has(f'edit {d}\n'))
    show('watch-output', (p.store / 'watch-output.log').read_text(), 'log', p.log()); unwatch(p)

@test
def hidden_from_git():
    p = Proj('assume')
    p.g('update-index', '--assume-unchanged', 'a.ts'); p.g('update-index', '--skip-worktree', 'sub/b.ts')
    p.w('a.ts', 'assumed\n'); p.w('sub/b.ts', 'skipped\n')
    checked(p, 'loop, assume-unchanged', 'a.ts', 'assumed\n', 'loop'); show('skip-worktree saved', p.has('skipped\n'))
    checked(p, 'loop file, assume-unchanged', 'a.ts', 'assumed\n', 'loop', 'a.ts'); checked(p, 'loop file, skip-worktree', 'sub/b.ts', 'skipped\n', 'loop', 'sub/b.ts')

@test
def damage():
    def fresh(n=5):
        p = Proj('damage')
        for i in range(n): p.w('a.ts', f'v{i}\n'); p.p('loop', 'a.ts')
        return p
    p = fresh(); (p.store / 'index.sqlite3').unlink()
    p.w('a.ts', 'new\n'); show('index deleted: loop', p.p('loop', 'a.ts'), 'blobs', sum(f.is_file() for f in (p.store / 'blobs').rglob('*')))
    show('loops', p.p('loops', 'a.ts')); show('commit', p.p('commit', '-m', 'x'), 'blobs', sum(f.is_file() for f in (p.store / 'blobs').rglob('*')), p.log())
    p = fresh(); (p.store / 'index.sqlite3').write_bytes(b'')
    p.w('a.ts', 'new\n'); show('index empty: loop', p.p('loop', 'a.ts')); show('gc', p.p('loop', '--gc'), 'blobs', sum(f.is_file() for f in (p.store / 'blobs').rglob('*')))
    for what, f in (('zeros in the middle', lambda b: b[:4096] + bytes(len(b) - 8192) + b[-4096:]), ('cut in half', lambda b: b[:len(b) // 2]), ('text', lambda b: b'hello' * 99), ('header zeros', lambda b: bytes(4096) + b[4096:])):
        p = fresh(); i = p.store / 'index.sqlite3'; i.write_bytes(f(i.read_bytes()))
        show('== index', what); p.w('a.ts', 'new\n')
        for c in (('loop', 'a.ts'), ('loop',), ('loops', 'a.ts'), ('rewind', 'a.ts', 'HEAD'), ('watch', '--background'), ('commit', '-m', 'x'), ('loop', '--gc')): show(c[0], p.p(*c))
        show('blobs', sum(f.is_file() for f in (p.store / 'blobs').rglob('*')), 'log', p.log()[-300:]); p.p('watch', '--stop')
    p = fresh(); b = [r for r in p.rows() if r[3] == b'v2\n'][0]
    db = sqlite3.connect(p.store / 'index.sqlite3'); h = dict(db.execute('select id,blob_hash from loops')); db.close()
    (p.store / 'blobs' / h[b[0]][:2] / h[b[0]][2:]).unlink()
    show('missing blob: rewind', p.p('rewind', 'a.ts', str(b[0])), p.r('a.ts')); show('compare', p.p('compare', 'a.ts', str(b[0])), 'loops', p.p('loops', 'a.ts'))
    last = max(h); (p.store / 'blobs' / h[last][:2] / h[last][2:]).unlink()
    show('missing blob of the present contents', p.p('loop', 'a.ts'), p.has('v4\n')); show('after touch', os.utime(p.root / 'a.ts'), p.p('loop', 'a.ts'), p.has('v4\n'))
    # config
    p = fresh(); (p.store / 'config.toml').write_text('size_limit_bytes = \n'); p.w('a.ts', 'new\n')
    checked(p, 'broken config', 'a.ts', 'new\n', 'loop'); show('commit', p.p('commit', '-m', 'x')); show('watch', p.p('watch', '--background')); p.p('watch', '--stop')

@test
def old_store():
    p = Proj('old')
    for i in range(4): p.w('a.ts', f'v{i}\n'); p.p('loop', 'a.ts')
    db = sqlite3.connect(p.store / 'index.sqlite3')
    db.executescript("""PRAGMA foreign_keys=OFF; BEGIN; DROP TABLE loop_names; DROP TABLE operation_pins;
      CREATE TABLE l1(id INTEGER PRIMARY KEY AUTOINCREMENT,worktree TEXT NOT NULL,path TEXT NOT NULL,blob_hash TEXT NOT NULL,ts INTEGER NOT NULL,message TEXT NOT NULL,auto_label INTEGER NOT NULL,head_sha TEXT NOT NULL,pinned INTEGER NOT NULL DEFAULT 0,size INTEGER NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('save','scan','safety')));
      INSERT INTO l1 SELECT id,worktree,path,blob_hash,ts,message,auto_label,head_sha,pinned,size,kind FROM loops; DROP TABLE loops; ALTER TABLE l1 RENAME TO loops;
      CREATE INDEX loops_path_ts ON loops(worktree,path,ts); CREATE INDEX loops_head ON loops(head_sha); CREATE INDEX loops_blob ON loops(blob_hash);
      UPDATE schema_version SET version=1; DELETE FROM meta WHERE key<>'blob_bytes'; COMMIT;""")
    db.close(); shutil.move(p.store, p.root / '.paradox')
    p.w('a.ts', 'new\n'); show('legacy in-tree: loop', p.p('loop', 'a.ts')); show('init', p.p('init')); show('loop', p.p('loop', 'a.ts')); show([r[:4] for r in p.rows()])
    db = sqlite3.connect(p.store / 'index.sqlite3'); db.execute('UPDATE schema_version SET version=9'); db.commit(); db.close()
    p.w('a.ts', 'newer\n'); show('store of a newer program', p.p('loop', 'a.ts'), p.p('loops', 'a.ts'))
main()
