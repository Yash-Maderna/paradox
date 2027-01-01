"""Collect the licences of everything that is built into the program.

usage: third_party.py TARGET OUTPUT   (after `npm ci` in frontend/)
"""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = ('licen', 'copying', 'notice', 'thirdpartynotices', 'unlicense')


def texts(folder):
    for file in sorted(folder.iterdir()):
        if file.is_file() and file.name.lower().startswith(NAMES):
            yield file.name, file.read_text(encoding='utf-8', errors='replace').strip()


def rust(target):
    data = json.loads(subprocess.check_output(['cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target], cwd=ROOT))
    packages = {package['id']: package for package in data['packages']}
    nodes = {node['id']: node for node in data['resolve']['nodes']}
    waiting = [i for i in data['workspace_members']]
    seen = set()
    while waiting:
        current = waiting.pop()
        if current in seen:
            continue
        seen.add(current)
        waiting += [d['pkg'] for d in nodes[current]['deps'] if any(k['kind'] is None for k in d['dep_kinds'])]
    for i in sorted(seen - set(data['workspace_members']), key=lambda i: (packages[i]['name'], packages[i]['version'])):
        package = packages[i]
        yield package['name'], package['version'], package['license'] or package['license_file'], Path(package['manifest_path']).parent


def page():
    lock = json.loads((ROOT / 'frontend/package-lock.json').read_text())['packages']
    for path, package in sorted(lock.items()):
        # Tailwind is a build tool, but its base styles end up in the page.
        if path and (not package.get('dev') or path == 'node_modules/tailwindcss'):
            folder = ROOT / 'frontend' / path
            if folder.is_dir():
                name = path.split('node_modules/')[-1]
                yield name, package['version'], package.get('license'), folder


def main():
    target, output = sys.argv[1:3]
    parts = ['Paradox contains the following software. Each part keeps its own licence.\n']
    missing = []
    for name, version, licence, folder in [*rust(target), *page()]:
        if not licence:
            missing.append(name)
        parts.append(f'{"=" * 72}\n{name} {version}\nLicence: {licence}\n')
        parts += [f'--- {file} ---\n{text}\n' for file, text in texts(folder)]
    assert not missing, f'no licence given for: {missing}'
    Path(output).write_text('\n'.join(parts), encoding='utf-8')
    print(f'{len(parts) - 1} entries')


main()
