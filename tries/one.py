import sys, statistics
from lib import *
out = {}
for r in range(3):
    for name in ('before', 'now'):
        prog = os.path.abspath(f'{name}/paradox' + ('.exe' if WIN else '')); p = Proj('one'); run([prog, 'loop'], p.root)
        for i in range(40):
            p.w('a.ts', f'{name} {r} {i}\n'); t = time.time(); run([prog, 'loop', 'a.ts'], p.root); out.setdefault(name, []).append((time.time() - t) * 1000)
for k, v in out.items(): v.sort(); show('ONE', k, 'middle ms', round(statistics.median(v), 1), 'slow (95 of 100) ms', round(v[int(len(v) * .95)], 1))
