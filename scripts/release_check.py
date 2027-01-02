"""Use an installed Paradox the way a new user would: release_check.py PROGRAM"""
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

program = str(Path(sys.argv[1]).resolve())
with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temp:
    root = Path(temp) / 'my project'
    root.mkdir()
    env = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': str(Path(temp) / 'none'),
           'GIT_AUTHOR_NAME': 'Test', 'GIT_AUTHOR_EMAIL': 'test@example.invalid', 'GIT_COMMITTER_NAME': 'Test', 'GIT_COMMITTER_EMAIL': 'test@example.invalid'}

    def run(*args):
        done = subprocess.run(args, cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding='utf-8', timeout=60)
        assert done.returncode == 0, (args, done.stdout, done.stderr)
        return done.stdout

    file = root / 'cart.ts'
    run('git', 'init', '-q')
    file.write_bytes(b'first\n')
    run('git', 'add', '.')
    run(program, 'init')
    run(program, 'commit', '-m', 'start')
    file.write_bytes(b'good\n')
    run(program, 'loop', 'cart.ts')
    file.write_bytes(b'broken\n')
    run(program, 'loop', 'cart.ts')
    run(program, 'rewind', 'cart.ts', 'HEAD')
    assert file.read_bytes() == b'first\n'
    run(program, 'rewind', 'cart.ts', 'undo')
    assert file.read_bytes() == b'broken\n'
    # A file that was never committed, and a later commit of another file.
    (root / 'new.ts').write_bytes(b'draft\n')
    run(program, 'track', 'new.ts')
    run(program, 'loop', 'new.ts')
    time.sleep(1.1)
    run(program, 'commit', '-m', 'only the cart', '--', 'cart.ts')
    time.sleep(1.1)
    assert any(line.split()[:1] and line.split()[0].isdigit() for line in run(program, 'loops', 'new.ts').splitlines())
    (root / 'new.ts').write_bytes(b'mistake\n')
    run(program, 'rewind', 'new.ts', '1s')
    assert (root / 'new.ts').read_bytes() == b'draft\n'
    assert run(program, 'status', '--short') == run('git', 'status', '--short')
    assert 'version' in run(program, '--help')
    # Taken out again: no hook of Paradox is left, the saved versions are.
    run(program, 'init', '--uninstall')
    assert not [hook for hook in (root / '.git/hooks').glob('*') if 'paradox' in hook.read_text(encoding='utf-8', errors='replace').lower()]
    assert (root / '.git/paradox').is_dir()
print('installed program works')
