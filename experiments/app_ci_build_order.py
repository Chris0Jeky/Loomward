"""Measure only the frontend build stages, not hosted CI or browser test time.

Requires npm ci --prefix app; writes build outputs only in its own disposable
directory. Use --browser PATH for the additional Chromium mode/stale-asset controls.
"""
import argparse
import functools
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time

try:
    import resource
except ImportError:  # Windows has no getrusage.
    resource = None

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / 'app'
NPM = 'npm.cmd' if os.name == 'nt' else 'npm'
OLD = {'app': ['production', 'development', 'production'], 'rust-live': ['production', 'production']}
NEW = {'app': ['development', 'production'], 'rust-live': ['production']}


def inventory(folder):
    return {path.relative_to(folder).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(folder.rglob('*')) if path.is_file()}


def child_cpu():
    if resource is None:
        return None
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return usage.ru_utime + usage.ru_stime


def build(folder, env_mode):
    env = os.environ.copy()
    if env_mode is None:
        env.pop('NODE_ENV', None)
    else:
        env['NODE_ENV'] = env_mode
    cpu = child_cpu()
    start = time.perf_counter()
    proc = subprocess.run([NPM, '--prefix', 'app', 'run', 'build', '--', '--outDir', str(folder)],
                          cwd=ROOT, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if proc.returncode:
        raise RuntimeError(proc.stdout[-4000:])
    return time.perf_counter() - start, child_cpu() - cpu if cpu is not None else None


def sample(parent, route, version, known):
    stages, cpu = [], []
    sequence = (NEW if version == 'after' else OLD)[route]
    for mode in sequence:
        folder = parent / mode
        explicit = None if mode == 'production' and version == 'before' else mode
        seconds, cpu_seconds = build(folder, explicit)
        contents = inventory(folder)
        if not contents or contents != known.setdefault(mode, contents):
            raise AssertionError(f'{version} {route} {mode} output changed')
        stages.append(round(seconds, 4))
        if cpu_seconds is not None:
            cpu.append(cpu_seconds)
    return {'seconds': round(sum(stages), 4), 'stage_seconds': stages,
            'child_cpu_seconds': round(sum(cpu), 4) if cpu else None}


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def view(folder, executable):
    from playwright.sync_api import expect, sync_playwright
    handler = functools.partial(Quiet, directory=str(folder))
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            with sync_playwright() as pw:
                browser = pw.chromium.launch(executable_path=executable, args=['--no-sandbox'])
                page = browser.new_page()
                page.goto(f'http://127.0.0.1:{server.server_port}/?transport=mock')
                heading = page.locator('main h1')
                expect(heading).to_have_count(1)
                # Wait for terminal app state, not a transient mounting indicator.
                expect(heading).to_have_text(re.compile(r'^(Today|Unavailable)$'))
                return heading.inner_text()
        finally:
            server.shutdown()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pairs', type=int, default=5)
    parser.add_argument('--browser')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('--pairs must be positive')
    known = {}
    data = {'pairs': args.pairs, 'node': subprocess.check_output(['node', '--version'], text=True).strip(),
            'base_head': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
            'routes': {}, 'build_only': True}
    with tempfile.TemporaryDirectory(prefix='.ci-build-proof-', dir=APP) as td:
        temp = Path(td)
        # Warm OS and tool caches once; alternate within each pair and do not parallelise builds.
        build(temp / 'warm', None)
        for route in NEW:
            samples = []
            for pair in range(args.pairs):
                record = {}
                for label in (('before', 'after') if pair % 2 == 0 else ('after', 'before')):
                    record[label] = sample(temp / f'{route}-{pair}-{label}', route, label, known)
                samples.append(record)
            data['routes'][route] = {'builds_before': len(OLD[route]), 'builds_after': len(NEW[route]),
                'median_seconds': {key: statistics.median(row[key]['seconds'] for row in samples) for key in ('before', 'after')},
                'paired_samples': samples}
        if known['production'] == known['development']:
            raise AssertionError('a development fixture must differ from production')
        if args.browser:
            folder = temp / 'canary'
            build(folder, 'development')  # old live helper inherited NODE_ENV=development
            if inventory(folder) != known['development']:
                raise AssertionError('development control changed')
            before_heading = view(folder, args.browser)
            (folder / 'stale-marker.txt').write_text('leftover fixture', encoding='utf-8')
            build(folder, 'production')  # candidate live helper overrides the same environment
            if inventory(folder) != known['production']:
                raise AssertionError('production retained unexpected/modified fixture files')
            after_heading = view(folder, args.browser)
            if (before_heading, after_heading) != ('Today', 'Unavailable'):
                raise AssertionError((before_heading, after_heading))
            data['browser_control'] = {'inherited_development': before_heading, 'fresh_production': after_heading,
                                       'stale_marker_removed': True}
    data['sha256_by_mode'] = known
    raw = json.dumps(data, indent=2) + '\n'
    if args.output:
        args.output.write_text(raw, encoding='utf-8')
    else:
        sys.stdout.write(raw)


if __name__ == '__main__':
    main()
