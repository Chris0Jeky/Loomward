"""Measure the full app suite and challenge warm-cache invalidation, using only disposable copies.

Prerequisite: npm ci --prefix app (lockfile-matched dependencies). Does not install packages,
use the network, change the checkout, or reuse caches from another workspace. JSON on stdout.
"""
from __future__ import annotations

import argparse
from hashlib import sha256
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

try:
    from resource import RUSAGE_CHILDREN, getrusage
except ImportError:  # elapsed/inventory measurements still work on Windows
    getrusage = None

ROOT = Path(__file__).resolve().parents[1]
MODES = {'ordinary': [], 'stock': ['--fsModuleCache'], 'guarded': ['--config', 'vitest.repeat.config.ts']}


def prepare(temp):
    app = temp / 'app'
    app.mkdir()
    for name in ('app/src', 'app/tests', 'app/viz', 'app/prototype', 'app/scripts', 'contracts', 'fixtures'):
        shutil.copytree(ROOT / name, temp / name)
    for name in ('package.json', 'package-lock.json', 'tsconfig.json', 'tsconfig.viz.json',
                 'vite.config.ts', 'vitest.repeat.config.ts', 'svelte.config.js', 'index.html'):
        shutil.copy2(ROOT / 'app' / name, app / name)
    shutil.copytree(ROOT / 'app' / 'node_modules', app / 'node_modules', symlinks=True,
                    ignore=shutil.ignore_patterns('.vitest-cache', '.vite', '.vite-temp'))
    return app


def run(app, mode, *selection):
    report = app.parent / 'report.json'
    report.unlink(missing_ok=True)
    args = ['node', 'node_modules/vitest/vitest.mjs', 'run', *MODES[mode], *selection,
            '--reporter=json', f'--outputFile={report}']
    def children_cpu():
        if getrusage is None:
            return None
        usage = getrusage(RUSAGE_CHILDREN)
        return usage.ru_utime + usage.ru_stime

    cpu_before = children_cpu()
    start = time.perf_counter()
    result = subprocess.run(args, cwd=app, text=True, capture_output=True)
    elapsed = round(time.perf_counter() - start, 3)
    cpu_after = children_cpu()
    cpu = round(cpu_after - cpu_before, 3) if cpu_before is not None and cpu_after is not None else None
    if not report.is_file():
        raise RuntimeError(f'{mode} did not return a test report: {result.stderr[-1000:]}')
    data = json.loads(report.read_text(encoding='utf-8'))
    cases = sorted((Path(f['name']).relative_to(app).as_posix(), a['fullName'], a['status'])
                   for f in data['testResults'] for a in f['assertionResults'])
    return {'seconds': elapsed, 'child_cpu_seconds': cpu, 'exit': result.returncode, 'files': len(data['testResults']),
            'passed': data['numPassedTests'], 'pending': data['numPendingTests'], 'todo': data['numTodoTests'],
            'failed': [name for _, name, status in cases if status == 'failed'],
            'inventory': sha256(json.dumps(cases).encode()).hexdigest()}


def expect_green(row):
    if row['exit'] or not row['passed'] or row['failed'] or row['todo'] or row['pending']:
        raise AssertionError(row)


def timings(app, pairs):
    rows = []
    for mode in ['ordinary', 'guarded'] + [m for i in range(pairs) for m in
                                            (('guarded', 'ordinary') if i % 2 == 0 else ('ordinary', 'guarded'))]:
        row = run(app, mode)
        expect_green(row)
        if rows and row['inventory'] != rows[0]['inventory']:
            raise AssertionError('full file / test-name / status inventory changed')
        rows.append({'mode': mode, **row})
    cache = app / 'node_modules/.vitest-cache'
    files = [p for p in cache.rglob('*') if p.is_file()]
    return {'cold_processes': rows[:2], 'alternating_warm_processes': rows[2:],
            'final_cache_files': len(files), 'final_cache_bytes': sum(p.stat().st_size for p in files)}


def controls(app):
    def exercise(mode, file, name, failure):
        row = run(app, mode, 'tests/unit/' + file + '.test.ts', '-t', name)
        if failure and not (row['exit'] == 1 and len(row['failed']) == 1 and name in row['failed'][0]):
            raise AssertionError(f'{mode} missed expected assertion "{name}": {row}')
        if not failure and not (row['exit'] == 0 and row['passed'] == 1):
            raise AssertionError(f'{mode} did not pass the single control: {row}')
        return 'assertion failed' if failure else 'passed'

    results = {}
    # Render an existing component with a compiler option that consults data not in its module.
    # After priming, edit only the marker: source, test and config bytes all stay unchanged.
    cfg = app / 'svelte.config.js'
    original = cfg.read_bytes()
    marker = app / 'synthetic-label.txt'
    marker.write_text('Largest first', encoding='utf-8')
    cfg.write_text("""import { readFileSync } from 'node:fs';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
const label = new URL('./synthetic-label.txt', import.meta.url);
export default { preprocess: [ { markup: ({content}) => ({
  code: content.replaceAll('Largest first', readFileSync(label, 'utf8'))
}) }, vitePreprocess()] };
""", encoding='utf-8')
    title = 'offers a Largest first control'
    for mode in MODES:
        exercise(mode, 'apps-desktop', title, False)
    marker.write_text('Changed by synthetic preprocessor', encoding='utf-8')
    results['external_preprocessor_input'] = {
        mode: exercise(mode, 'apps-desktop', title, True) for mode in ('ordinary', 'guarded')}
    stock = run(app, 'stock', 'tests/unit/apps-desktop.test.ts', '-t', title)
    if stock['exit'] == 0 and stock['passed'] == 1:
        results['external_preprocessor_input']['stock'] = 'false green'
    elif stock['exit'] == 1 and len(stock['failed']) == 1 and title in stock['failed'][0]:
        results['external_preprocessor_input']['stock'] = 'assertion failed'
    else:
        raise AssertionError(stock)
    cfg.write_bytes(original)

    probes = [
        ('TypeScript', 'src/lib/format/bytes.ts', "if (b === null) return 'unknown';",
         "if (b === null) return 'zero';", 'bytes', 'keeps unknown unknown'),
        ('changed_test', 'tests/unit/bytes.test.ts', "expect(formatBytes(null)).toBe('unknown')",
         "expect(formatBytes(null)).toBe('zero')", 'bytes', 'keeps unknown unknown'),
        ('generated_contract', 'src/lib/contracts.gen.ts', 'CLIENT_FIELDS = ["path", "size",',
         'CLIENT_FIELDS = ["path",', 'agent-access', 'derives field options'),
        ('Svelte_markup', 'src/lib/ui/InventoryView.svelte', ' /> Largest first <', ' /> Changed <',
         'apps-desktop', title),
        ('Svelte_rune', 'src/lib/ui/say.svelte.ts', 'this.text = msg;', "this.text = 'changed';",
         'announce', 'a newer line replaces a pending one'),
    ]
    for label, path, before, after, file, name in probes:
        exercise('guarded', file, name, False)
        p = app / path
        data = p.read_bytes()
        if data.count(before.encode()) != 1:
            raise AssertionError('mutation no longer matches: ' + label)
        p.write_bytes(data.replace(before.encode(), after.encode()))
        results[label] = exercise('guarded', file, name, True)
        p.write_bytes(data)
        exercise('guarded', file, name, False)

    title = 'each no-grant empty state links to Grants'
    exercise('guarded', 'empty-grant-links', title, False)
    new_view = app / 'src/views/CacheProbe.svelte'
    new_view.write_text('<p class="empty">No granted folder (synthetic).</p>', encoding='utf-8')
    results['added_glob_member'] = exercise('guarded', 'empty-grant-links', title, True)
    new_view.unlink()
    exercise('guarded', 'empty-grant-links', title, False)

    # Cached imports contain resolved paths, not just the importing module's source text.
    item = app / 'src/lib/SyntheticCacheResolution'
    item.mkdir()
    (item / 'index.ts').write_text('export const label = "first";', encoding='utf-8')
    (app / 'tests/unit/cache-resolution.test.ts').write_text(
        "import {expect,it} from 'vitest'; import {label} from '../../src/lib/SyntheticCacheResolution';"
        "it('resolves the real module',()=>expect(label).toBe('first'));", encoding='utf-8')
    title = 'resolves the real module'
    for mode in MODES:
        exercise(mode, 'cache-resolution', title, False)
    item.with_suffix('.ts').write_text('export const label = "second";', encoding='utf-8')
    results['shadowed_import'] = {
        mode: exercise(mode, 'cache-resolution', title, True) for mode in ('ordinary', 'guarded')}
    stock = run(app, 'stock', 'tests/unit/cache-resolution.test.ts', '-t', title)
    if stock['exit'] == 0 and stock['passed'] == 1:
        results['shadowed_import']['stock'] = 'false green'
    elif stock['exit'] == 1 and stock['failed'] == [title]:
        results['shadowed_import']['stock'] = 'assertion failed'
    else:
        raise AssertionError(stock)

    # Vitest 5 may fingerprint the installed node_modules/.package-lock.json instead of the
    # edited manifest. Prove the actual compiled bytes module was written under a fresh key;
    # obsolete entries can remain until npm ci and must not be mistaken for cache hits.
    cache = app / 'node_modules/.vitest-cache'
    def compiled_keys():
        return {p.name for p in cache.iterdir() if len(p.name) == 40 and
                b'__vite_ssr_exportName__("formatBytes"' in p.read_bytes()}

    for label, path in [('lock_change', 'package-lock.json'), ('tsconfig_change', 'tsconfig.json')]:
        exercise('guarded', 'bytes', 'keeps unknown unknown', False)
        before_keys = compiled_keys()
        if not before_keys:
            raise AssertionError('no compiled bytes module to invalidate')
        manifest = app / path
        # Whitespace alone changes the manifest bytes without changing test semantics.
        manifest.write_bytes(manifest.read_bytes() + b'\n')
        exercise('guarded', 'bytes', 'keeps unknown unknown', False)
        if not (compiled_keys() - before_keys):
            raise AssertionError('no fresh compiled bytes module after ' + label)
        results[label] = 'new compiled key, assertion re-executed'
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mode', choices=['timing', 'controls', 'all'], default='all')
    parser.add_argument('--pairs', type=int, default=3)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('at least one pair required')
    result = {}
    if args.mode != 'controls':
        with tempfile.TemporaryDirectory(prefix='loomward-repeat-time-') as directory:
            result['timing'] = timings(prepare(Path(directory)), args.pairs)
    if args.mode != 'timing':
        with tempfile.TemporaryDirectory(prefix='loomward-repeat-controls-') as directory:
            result['controls'] = controls(prepare(Path(directory)))
    print(json.dumps(result, indent=2))


if __name__ == '__main__':
    main()
