import subprocess,sys,time,tempfile,pathlib,os,platform,shutil
old,new=sys.argv[1:3]
env={**os.environ,'GIT_CONFIG_GLOBAL':os.devnull}
def run(*a,cwd,env=env):
    return subprocess.run(a,cwd=cwd,env=env,capture_output=True,text=True,encoding='utf-8',errors='replace')
def project(d,n):
    r=pathlib.Path(d); g=lambda *a: run('git',*a,cwd=r)
    g('init','-q','-b','main'); g('config','user.name','T'); g('config','user.email','t@example.invalid'); g('commit','-qm','0','--allow-empty')
    for i in range(n): (r/f'f{i}.ts').write_text(f'//> note {i}\ncode {i}\n' if i%10==0 else f'code {i}\n')
    return r
import json,collections
for every in (10,10**9):
    for kind in ('paradox commit','git commit with hooks'):
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d, tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as tr:
            r=project(d,1500)
            for i in range(1500): (r/f'f{i}.ts').write_text(f'//> note {i}\ncode {i}\n' if i%every==1 else f'code {i}\n')
            if kind[0]=='g': run(new,'init',cwd=r); run('git','add','-A',cwd=r)
            e={**env,'GIT_TRACE2_EVENT':tr}
            t=time.time(); p=run(new,'commit','-qm','x',cwd=r,env=e) if kind[0]=='p' else run('git','commit','-qm','x',cwd=r,env=e)
            t=time.time()-t; c=collections.Counter(); sec=collections.Counter()
            for f in pathlib.Path(tr).iterdir():
                name='?'
                for line in f.read_text(errors='replace').splitlines():
                    x=json.loads(line)
                    if x['event']=='cmd_name': name=x['name']
                    if x['event']=='exit': c[name]+=1; sec[name]+=x['t_abs']
            print(f'RESULT every {every} {kind}: {t:.1f}s', {k:(n,round(sec[k],1)) for k,n in c.most_common(9)},flush=True)
