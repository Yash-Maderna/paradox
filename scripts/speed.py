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
for name,program in (('old',old),('new',new)):
    for kind in ('paradox commit','git commit with hooks'):
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
            r=project(d,1500)
            if kind[0]=='g': run(program,'init',cwd=r); run('git','add','-A',cwd=r)
            t=time.time(); p=run(program,'commit','-qm','x',cwd=r) if kind[0]=='p' else run('git','commit','-qm','x',cwd=r)
            t=time.time()-t
            left=run('git','grep','-c','//> note','HEAD',cwd=r).stdout.count('\n')
            print(f'RESULT {name} {kind}: {t:.1f}s exit={p.returncode} notes committed={left} {p.stderr[-200:]}',flush=True)
if platform.system()=='Linux':
    m='/mnt/noexec'; subprocess.run(['sudo','mkdir','-p',m]); subprocess.run(['sudo','mount','-t','tmpfs','-o','noexec,mode=1777','tmpfs',m],check=True)
    for name,program in (('old',old),('new',new)):
        with tempfile.TemporaryDirectory() as d:
            r=project(d,1); p=run(program,'commit','-qm','x',cwd=r,env={**env,'TMPDIR':m})
            print('RESULT noexec',name,'exit',p.returncode,repr(run('git','show','HEAD:f0.ts',cwd=r).stdout),p.stderr[-300:],os.listdir(r/'.git'),flush=True)
