import subprocess,sys,tempfile,pathlib,time
old,new=sys.argv[1:3]
def run(exe,n,group):
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
        r=pathlib.Path(d); g=lambda *a: subprocess.run(['git','-c','user.name=T','-c','user.email=t@example.invalid',*a],cwd=r,check=True,capture_output=True)
        g('init','-q'); names=[f's{i}.ts' for i in range(n)]
        for x in names: (r/x).write_text(f'base {x}\n'*20)
        g('add','.'); g('commit','-qm','a'); subprocess.run([exe,'loop'],cwd=r,check=True,capture_output=True)
        for x in names: (r/x).write_text(f'new {x}\n'*20)
        t=time.time()
        for i in range(0,n,group): subprocess.run([exe,'loop',*names[i:i+group]],cwd=r,check=True,capture_output=True)
        return time.time()-t
for round in range(3):
    for name,exe in (('old',old),('new',new)):
        print(round,name,f'500 files in groups of 50: {run(exe,500,50):.1f}s   20 single saves: {run(exe,20,1):.2f}s',flush=True)

import os
os.environ['PARADOX_PROFILE_CAPTURE']='1'
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
    r=pathlib.Path(d); g=lambda *a: subprocess.run(['git','-c','user.name=T','-c','user.email=t@example.invalid',*a],cwd=r,check=True,capture_output=True)
    g('init','-q'); names=[f's{i}.ts' for i in range(100)]
    for x in names: (r/x).write_text('base')
    g('add','.'); g('commit','-qm','a'); subprocess.run([new,'loop'],cwd=r,capture_output=True)
    for x in names: (r/x).write_text(f'new {x}')
    for i in (0,50):
        t=time.time(); o=subprocess.run([new,'loop',*names[i:i+50]],cwd=r,capture_output=True,text=True); print('PROFILE total',round(time.time()-t,3),o.stderr.replace('\n',' | '),flush=True)
