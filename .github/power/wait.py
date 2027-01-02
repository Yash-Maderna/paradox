# What happens while a big change waits to be saved: wait.py OLD NEW ROUNDS SEED
import sys,os,random,time,subprocess,json,sqlite3,tempfile,pathlib,signal,shutil,re,collections
import zstandard,blake3
PROGS={'old':sys.argv[1],'new':sys.argv[2]}; ROUNDS=int(sys.argv[3]); SEED=sys.argv[4]; WIN=os.name=='nt'
for k in list(os.environ):
    if k.startswith('GIT_'): del os.environ[k]
T=pathlib.Path(tempfile.mkdtemp(prefix='wait-')); (T/'home').mkdir()
(T/'home/.gitconfig').write_text('[user]\nname=Sam\nemail=sam@example.invalid\n[init]\ndefaultBranch=main\n[core]\nautocrlf=false\n')
os.environ.update(HOME=str(T/'home'),USERPROFILE=str(T/'home'),XDG_CONFIG_HOME=str(T/'home'),GIT_CONFIG_GLOBAL=str(T/'home/.gitconfig'),GIT_CONFIG_NOSYSTEM='1')
N=120; bad=[]; stood=collections.defaultdict(list); facts=collections.Counter()
def run(root,*a,ok=True):
    r=subprocess.run(a,cwd=root,stdout=subprocess.PIPE,stderr=subprocess.STDOUT,stdin=subprocess.DEVNULL,timeout=120); out=r.stdout.decode('utf-8','replace')
    if ok and r.returncode: raise RuntimeError(f'{a[1:]}: {out[-400:]}')
    return out
def rows(root):
    for k in range(50):
        try:
            d=sqlite3.connect((root/'.git/paradox/index.sqlite3').as_uri()+'?mode=ro',uri=True,timeout=5)
            try: return d.execute("SELECT path,blob_hash FROM loops WHERE blob_hash<>'' UNION SELECT n.path,l.blob_hash FROM loop_names n JOIN loops l ON l.id=n.id WHERE l.blob_hash<>''").fetchall()
            finally: d.close()
        except sqlite3.OperationalError:
            if k==49: raise
            time.sleep(.1)
def kept(root,what):
    'every listed version must be whole; gives path -> texts'
    have=collections.defaultdict(set); seen={}
    for p,h in rows(root):
        if h not in seen:
            f=root/'.git/paradox/blobs'/h[:2]/h[2:]
            try: seen[h]=zstandard.ZstdDecompressor().decompressobj().decompress(f.read_bytes())
            except FileNotFoundError:
                if any(x[1]==h for x in rows(root)): bad.append(f'{what}: listed but not there: {p}')
                continue
            if blake3.blake3(seen[h]).hexdigest()!=h: bad.append(f'{what}: damaged copy of {p}')
        have[p].add(seen[h].decode())
    return have
def dirty(root): return [l for l in run(root,'git','diff','--name-only','HEAD').split('\n') if l]
def unsaved(root,what):
    h=kept(root,what); return [p for p in dirty(root) if (root/p).exists() and (root/p).read_bytes().decode() not in h[p]]
def pid(root,P):
    m=re.search(r'pid=(\d+)',run(root,P,'watch','--status',ok=False)); return int(m[1]) if m else None
def gone(root,P,secs=60):
    end=time.time()+secs
    while time.time()<end:
        if pid(root,P) is None: return True
        time.sleep(.2)
    return False
def until(f,secs=60):
    end=time.time()+secs
    while time.time()<end:
        if f(): return True
        time.sleep(.3)
    return False
TRACE=bool(os.environ.get('TRACE'))
def one(which,case,burst,r,rnd):
    P=PROGS[which]; root=T/f'{which}-{r}-{case}'; (root/'src').mkdir(parents=True); what=f'{which} {case} {burst} #{r}'
    w=lambda p,t:(root/p).write_bytes(t.encode())
    for i in range(N): w(f'src/{i}.ts',f'base {i}\n'*20)
    for i in range(3): w(f'own{i}.ts',f'own {i}\n')
    run(root,'git','init','-q'); run(root,'git','add','-A'); run(root,'git','commit','-qm','base'); run(root,'git','switch','-qc','other')
    for i in range(N): w(f'src/{i}.ts',f'other {i}\n'*20)
    run(root,'git','commit','-qam','other'); run(root,'git','switch','-q','main'); run(root,P,'init')
    if run(root,'git','status','--porcelain'): run(root,'git','add','-A'); run(root,'git','commit','-qm','set up')
    tr=T/f'trace-{which}-{r}-{case}.txt'; os.environ['PARADOX_TRACE']=str(tr)
    said=[]; note=lambda x: said.append((time.time(),x))
    run(root,P,'watch','--background'); time.sleep(2.5)
    def big(n):
        note(f'BIG {n} starts'); big_(n); note(f'BIG {n} done')
    def big_(n):
        if burst=='switch': run(root,'git','switch','-q','other' if n%2 else 'main')
        else:
            for i in range(N): w(f'src/{i}.ts',f'formatted {n} {i}\n'*20)
    try:
        big(1); time.sleep(rnd.uniform(0,1.3)); w('own0.ts','mine 1\n'); t0=time.time(); note('WROTE mine 1'); w('own1.ts','//> private\nmine\n'); time.sleep(rnd.uniform(0,1.6))
        if case=='stop':
            run(root,P,'watch','--stop'); facts[which,case,'ended']+=gone(root,P)
            for p in unsaved(root,what): bad.append(f'{what}: not kept after a stop: {p}')
        if case in('kill','term'):
            n=pid(root,P)
            for k in range(20):
                if n: break
                facts[which,case,'status did not name the running watcher']+=1; time.sleep(.1); n=pid(root,P)
            if n:
                if WIN: subprocess.run(['taskkill','/F','/PID',str(n)],capture_output=True)
                else: os.kill(n,signal.SIGKILL if case=='kill' else signal.SIGTERM)
            gone(root,P); left=unsaved(root,what); facts[which,case,'waiting when it ended']+=bool(left)
            for k in range(10):
                out=run(root,P,'watch','--background',ok=False)
                if 'already running' not in out: break
                facts[which,case,'had to start twice']+=1; time.sleep(.5)
            if not until(lambda: not unsaved(root,what)): bad.append(f'{what}: not kept after the next start: {unsaved(root,what)[:5]}')
        if case=='again':
            first={f'src/{i}.ts':(root/f'src/{i}.ts').read_bytes().decode() for i in (3,77)}
            big(2); time.sleep(rnd.uniform(0,.8)); w('own0.ts','mine 2\n'); note('WROTE mine 2'); stood[which].append((time.time()-t0,'mine 1\n',root,what))
            if not until(lambda: not unsaved(root,what)): bad.append(f'{what}: not kept after a second big change: {unsaved(root,what)[:5]}')
            time.sleep(1); t,x,_,_=stood[which].pop(); stood[which].append((t,x in kept(root,what)['own0.ts']))
            if TRACE and tr.exists():
                print('=== TRACE',what,'kept' if stood[which][-1][1] else 'MISSED',round(t,2))
                for a,b in sorted(said+[(int(l.split(' ')[1])/1000,l.split(' ',2)[2].strip()) for l in tr.read_text(errors='replace').splitlines() if l.startswith('T ')]): print(f'TR {a-t0:7.3f} {b}')
        if case=='back':
            for p in ['own0.ts']+(['src/5.ts'] if burst=='format' else []):
                was=(root/p).read_bytes().decode(); run(root,P,'rewind',p,'HEAD')
                if was not in kept(root,what)[p]: bad.append(f'{what}: going back lost {p}')
                run(root,P,'rewind',p,'undo')
                if (root/p).read_bytes().decode()!=was: bad.append(f'{what}: undo of {p} gave another text')
            if not until(lambda: not unsaved(root,what)): bad.append(f'{what}: not kept after going back: {unsaved(root,what)[:5]}')
        if case in('commit','pcommit'):
            now={p:(root/p).read_bytes().decode() for p in dirty(root)}
            run(root,*( ['git','commit','-qam','x'] if case=='commit' else [P,'commit','-am','x']))
            for p,t in now.items():
                got=run(root,'git','show',f'HEAD:{p}'); want=t.replace('//> private\n','')
                if got.replace('\r\n','\n')!=want: bad.append(f'{what}: commit has another text for {p}')
                if (root/p).read_bytes().decode()!=t: bad.append(f'{what}: commit changed {p}')
            if not until(lambda: now['own1.ts'] in kept(root,what)['own1.ts'],20): bad.append(f'{what}: the version with the note was not kept')
            if not until(lambda: not unsaved(root,what)): bad.append(f'{what}: not kept after a commit')
        facts[which,case,'rounds']+=1
    except Exception as e: bad.append(f'{what}: {type(e).__name__} {str(e)[:500]}')
    finally:
        try: run(root,P,'watch','--stop',ok=False); gone(root,P,30)
        except Exception: pass
        shutil.rmtree(root,ignore_errors=True)
cases=os.environ['CASES'].split() if os.environ.get('CASES') else ['stop','kill','again','again','back','commit','pcommit']+([] if WIN else ['term'])
for r in range(ROUNDS):
    for case in cases:
        for which in PROGS:
            rnd=random.Random(f'{SEED} {r} {case}'); one(which,case,rnd.choice(['switch','format']),f'{r}-{random.random()}',rnd)
for k,v in sorted(facts.items()): print('FACT',*k,v)
for which,l in stood.items():
    for a,b in((0,.5),(.5,1),(1,1.5),(1.5,2),(2,3),(3,9)):
        x=[k for t,k in l if a<=t<b]
        if x: print(f'STOOD {which} {a}-{b} s: {sum(x)} of {len(x)} kept')
for b in bad: print('BAD',b)
print('ALL BAD',*(f'{w}={sum(b.startswith(w) for b in bad)}' for w in PROGS)); shutil.rmtree(T,ignore_errors=True)
