"""check.py claude|code PROJECT: are the edits in the saved versions?"""
import re, subprocess, sys
kind, root = sys.argv[1:]
def px(*a): return subprocess.run(['paradox', *a], cwd=root, capture_output=True, text=True, encoding='utf-8', stdin=subprocess.DEVNULL).stdout
wanted = {'claude': {'a.ts': ['edited by the Edit tool'], 'b.ts': ['written by the Write tool']},
          'code': {'a.ts': ['saved by the editor', 'saved again'], 'my folder/b c.ts': ['saved with spaces']}}[kind]
print(px('watch', '--status'))
for file, texts in wanted.items():
    # Nothing but reading: the list must already hold them.
    listing = px('loops', file); print(listing)
    numbers = [n for n in re.findall(r'^\s*(\d+)\s', listing, re.M)]
    held = [px('compare', file, 'HEAD', n) for n in numbers]
    for text in texts: assert any('+' + text in h for h in held), (file, text, held)
print('PASS:', kind, 'saved by its own entry')
