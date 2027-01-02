# A long working day, played by a script. day.py PIECE SECONDS
import os,sys,time,json,random,subprocess,hashlib,pathlib,signal
W=os.environ['DAY']; P=os.environ['PROGRAM']; R=pathlib.Path(W+'/project'); piece=sys.argv[1]; end=time.time()+int(sys.argv[2])
for k in list(os.environ):
    if k.startswith('GIT_'): del os.environ[k]
os.environ.update(HOME=W+'/home',USERPROFILE=W+'/home',XDG_CONFIG_HOME=W+'/home/.config',XDG_DATA_HOME=W+'/home/.local/share',TMPDIR=W+'/tmp',GIT_CONFIG_NOSYSTEM='1',GIT_CONFIG_GLOBAL=W+'/home/.gitconfig',GIT_CEILING_DIRECTORIES=W,GIT_EDITOR='true')
for d in ('home','tmp'): os.makedirs(f'{W}/{d}',exist_ok=True)
open(W+'/home/.gitconfig','w').write('[user]\nname=Sam\nemail=sam@example.invalid\n[init]\ndefaultBranch=main\n[core]\nautocrlf=false\n')
SEED=os.environ.get('SEED',''); rnd=random.Random(piece+SEED); want=open(W+'/want.jsonl','a'); n=0; notes=[]
def run(*a,ok=True):
    r=subprocess.run(a,cwd=R,capture_output=True,text=True,encoding='utf-8',errors='replace',stdin=subprocess.DEVNULL)
    if ok and r.returncode: notes.append(f'FAILED {a[:5]}: {r.stdout[-200:]}{r.stderr[-300:]}')
    return r
git=lambda *a,**k: run('git',*a,**k); px=lambda *a,**k: run(P,*a,**k)
def put(f,t): f.write_bytes(t.encode())
def swap(a,b):
    for k in range(100):
        try: return os.replace(a,b)
        except PermissionError:
            if k==99: raise
            time.sleep(.02)
if not R.exists():
    R.mkdir(); git('init','-q')
    for i in range(300):
        f=R/f'src/part{i%12}/file{i}.ts'; f.parent.mkdir(parents=True,exist_ok=True); put(f,''.join(f'export const v{j} = {i*j}\n' for j in range(40)))
    (R/'notes.md').write_text('# notes\n'); (R/'big.sql').write_text('select 1;\n'); git('add','-A'); git('commit','-qm','start'); px('init'); git('add','-A'); git('commit','-qm','set up')
live={}   # path -> (time, text): what stands there since when
def settle(path,why):
    t=live.pop(path,None)
    if t and time.time()-t[0]>=1.5: want.write(json.dumps([path,hashlib.sha256(t[1].encode()).hexdigest(),why+' '+t[2],round(t[0],2)])+'\n'); want.flush()
def inplace(f,t): put(f,t)
def twice(f,t):
    with open(f,'w',newline='') as h: h.write(t[:len(t)//2]); h.flush(); time.sleep(.05); h.write(t[len(t)//2:])
def rename(f,t): x=f.with_name(f'.{f.name}.{rnd.random()}.tmp'); put(x,t); swap(x,f)
def backup(f,t): b=f.with_name(f.name+'~'); swap(f,b); put(f,t); b.unlink()
def vim(f,t): p=f.with_name('4913'); p.write_text(''); p.unlink(); backup(f,t)
def recreate(f,t): f.unlink(); put(f,t)
def synced(f,t):
    x=f.with_name(f.name+'.new')
    with open(x,'w',newline='') as h: h.write(t); h.flush(); os.fsync(h.fileno())
    swap(x,f)
ways=[inplace,twice,rename,backup,vim,recreate,synced]
def save(path,text=None,way=None):
    global n; n+=1; f=R/path
    if not f.exists(): return
    if text is None:
        lines=f.read_text().splitlines()[-400:]; top=next((i for i,l in enumerate(lines) if not l.startswith('//> note')),len(lines)); lines.insert(rnd.randrange(top,len(lines)+1),f'const s{n} = "{piece} {n} {rnd.random()}"'); text='\n'.join(lines)+'\n'
    way=way or rnd.choice(ways); settle(path,'overwritten'); way(f,text); live[path]=(time.time(),text,way.__name__)
files=lambda: git('ls-files','src').stdout.split()
def before(why):        # Git is about to change files: what stands long enough counts
    time.sleep(rnd.choice([0.2,2,2.5]))
    for p in list(live): settle(p,why)
def clean(): 
    git('add','-A'); git('commit','-qm',f'{piece} {n}',ok=False)
o=px('watch','--background'); notes.append(o.stdout.strip()); time.sleep(3)
T={}; 
def timed(name,f):
    t=time.time(); r=f(); T.setdefault(name,[]).append(time.time()-t); return r
cycle=0; old=set(git('grep','-h','//> note','HEAD',ok=False).stdout.splitlines())
try:
  while time.time()<end-25:
    cycle+=1; all=files()
    if piece=='editors':
        for w in ways: save(rnd.choice(all),way=w); time.sleep(2)
        for p in rnd.sample(all,25): save(p)                        # save all
        time.sleep(4); p=rnd.choice(all)
        for _ in range(20): save(p); time.sleep(1)                  # autosave each second
        save('big.sql','insert into t values (%d, "%s");\n'%(n,'x'*40)*28000); time.sleep(3)
        save('notes.md',f'# {n}\n'); time.sleep(2); save('notes.md',f'# {n}\nmore\n'); time.sleep(2)
        if cycle%3==0: before('commit'); timed('git commit',clean)
    if piece=='branches':
        for p in rnd.sample(all,3): save(p); time.sleep(1.7)
        before('stash'); git('stash','-q'); time.sleep(1); save(rnd.choice(all)); before('commit'); clean(); git('stash','pop','-q',ok=False)
        if git('ls-files','-u').stdout: git('checkout','--ours','.',ok=False)
        before('commit'); timed('git commit',clean); git('stash','drop','-q',ok=False)
        b=f'topic{SEED}{cycle}'; git('switch','-qc',b); 
        for p in rnd.sample(all,2): save(p); time.sleep(2)
        before('commit'); clean(); git('switch','-q','main'); time.sleep(1)
        for p in rnd.sample(all,2): save(p); time.sleep(2)
        before('commit'); clean(); git('switch','-q',b); r=git('rebase','-q','main',ok=False)
        if r.returncode: git('rebase','--abort',ok=False)
        time.sleep(1); git('switch','-q','main'); git('merge','-q','--no-edit',b,ok=False)
        if git('ls-files','-u').stdout: git('merge','--abort')
        p=rnd.choice(all); q=p.replace('.ts',f'-{cycle}.ts'); save(p); time.sleep(2); settle(p,'moved'); git('mv',p,q); save(q); time.sleep(2); before('commit'); clean()
        if cycle%2==0: save(rnd.choice(all)); before('reset'); git('reset','-q','--hard')
    if piece=='paradox':
        p=rnd.choice(all); a=(R/p).read_text(); save(p); time.sleep(2); t=live[p][1]; save(p,'broken\n'); time.sleep(2)
        rows=[l.split()[0] for l in px('loops',p).stdout.splitlines()[1:] if l[:1].isdigit()]
        settle(p,'rewound'); timed('rewind',lambda: px('rewind',p,rows[1])) if len(rows)>1 else notes.append('FAILED no versions of '+p)
        if (R/p).read_text()!=t: notes.append(f'FAILED rewind of {p} gave another text')
        q=rnd.choice(all); save(q); time.sleep(2); settle(q,'deleted'); last=(R/q).read_text(); (R/q).unlink(); time.sleep(2); back=[l.split()[0] for l in px('loops',q).stdout.splitlines()[1:] if l[:1].isdigit() and ' absent ' not in l]; px('rewind',q,back[0]) if back else None
        if not (R/q).exists() or (R/q).read_text()!=last: notes.append(f'FAILED deleted {q} is not back')
        for x in rnd.sample(all,8): save(x,f'//> note {n}\n'+(R/x).read_text())
        time.sleep(2.5); before('commit'); git('add','-A'); timed('paradox commit',lambda: px('commit','-m',f'day {n}'))
        if set(git('grep','-h','//> note','HEAD',ok=False).stdout.splitlines())-old: notes.append('FAILED a note got into a commit')
        s=px('watch','--status').stdout
        if 'running' not in s or 'not running' in s: notes.append('FAILED watcher gone: '+s)
        timed('loop one file',lambda: px('loop',p))
finally:
    time.sleep(6)
    for p in list(live): settle(p,'end')
    notes.append(px('watch','--status').stdout.strip()); pid=notes[-1].split('pid=')[-1].split()[0] if 'pid=' in notes[-1] else None
    if pid and os.path.exists('/proc'): 
        s=open(f'/proc/{pid}/stat').read().rsplit(')',1)[1].split(); notes.append(f'watcher: cpu {(int(s[11])+int(s[12]))/100:.1f} s, memory {int(s[21])*4//1024} MB')
    px('watch','--stop'); time.sleep(1); notes.append('fsck: '+(git('fsck','--no-dangling').stderr.strip() or 'fine'))
    print(f'== {piece}: {cycle} rounds, {n} saves'); print('\n'.join(x for x in dict.fromkeys(notes) if x))
    for k,v in T.items(): v.sort(); print(f'{k}: middle {v[len(v)//2]*1000:.0f} ms, slowest {v[-1]*1000:.0f} ms, {len(v)} times')
    log=R/'.git/paradox/log'; print('log:',log.read_text()[-600:] if log.exists() else 'empty')

import sqlite3,zstandard,blake3
time.sleep(2); S=R/'.git/paradox'; d=sqlite3.connect((S/'index.sqlite3').as_uri()+'?mode=ro',uri=True); have={}; sums={}; damaged=0
for p,h in d.execute("SELECT path,blob_hash FROM loops WHERE blob_hash<>'' UNION SELECT n.path,l.blob_hash FROM loop_names n JOIN loops l ON l.id=n.id WHERE l.blob_hash<>''"):
    if h not in sums:
        try:
            b=zstandard.ZstdDecompressor().decompressobj().decompress((S/'blobs'/h[:2]/h[2:]).read_bytes()); sums[h]=hashlib.sha256(b).hexdigest()
            if blake3.blake3(b).hexdigest()!=h: damaged+=1
        except Exception: damaged+=1; sums[h]='bad'
    have.setdefault(p,set()).add(sums[h])
want.close(); w=[json.loads(l) for l in open(W+'/want.jsonl')]; lost=[x for x in w if x[1] not in have.get(x[0],())]; every=set(sums.values())
print(f'WANTED {len(w)} missing {len(lost)} missing under any name {sum(x[1] not in every for x in lost)} damaged {damaged} kept {len(sums)}')
for x in lost[:25]: print('LOST',*x[:1],*x[2:])
