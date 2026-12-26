"""Compare complete packaging CLI runs on identical disposable tracked inputs (Linux RSS; Python 3.11+)."""
import argparse
import hashlib
import json
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
# Use a fresh process per reading. Linux reports KiB, macOS bytes, Windows has no resource module.
DRIVER = """import runpy, sys
sys.argv = sys.argv[1:]
try:
    runpy.run_path(sys.argv[0], run_name='__main__')
finally:
    if sys.platform.startswith('linux'):
        import resource
        print('peakKiB',resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
"""


def git(cwd, *args):
    return subprocess.check_output(['git', *args], cwd=cwd)


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def fixture(parent, kind, base):
    root = parent / 'checkout'
    if kind == 'repository':
        git(parent, 'clone', '-q', '--shared', '--no-checkout', str(ROOT), str(root))
        git(root, '-c', 'advice.detachedHead=false', 'checkout', '-q', '--detach', base)
    else:
        root.mkdir()
        git(root, 'init', '-q')
        (root / 'notes.txt').write_text('Synthetic packaging fixture.\n', encoding='utf-8')
        rng = random.Random(772)
        with (root / 'sample.bin').open('wb') as f:
            for _ in range(24):
                f.write(rng.randbytes(256 * 1024))
                f.write(b'pattern ' * (768 * 1024 // 8))
        git(root, 'add', 'notes.txt', 'sample.bin')
    # The driver is not an input, and no tracked file is edited in either variant.
    with (root / '.git/info/exclude').open('a') as ignore:
        ignore.write('\n/.packager-bench/\n')
    tool = root / '.packager-bench/package_source.py'
    tool.parent.mkdir()
    return root, tool


def run(root, tool, script, output):
    tool.write_bytes(script)
    start = time.perf_counter()
    proc = subprocess.run([sys.executable, '-c', DRIVER, str(tool), '--output', str(output)],
                          cwd=root, capture_output=True, text=True, check=True)
    seconds = time.perf_counter() - start
    archive_sha = digest(output)
    if archive_sha not in proc.stdout:
        raise ValueError('reported archive digest does not match bytes')
    rss = next((int(line.split()[1]) for line in proc.stdout.splitlines()
                if line.startswith('peakKiB ')), None)
    with zipfile.ZipFile(output) as archive:
        entries = len(archive.infolist())
    result = dict(seconds=round(seconds, 4), peakKiB=rss, entries=entries,
                  zipBytes=output.stat().st_size, sha256=archive_sha)
    output.unlink()
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base', required=True, help='baseline commit containing scripts/package_source.py')
    parser.add_argument('--fixture', choices=['repository', 'synthetic'], required=True)
    parser.add_argument('--pairs', type=int, default=5)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error('--pairs must be positive')
    base = git(ROOT, 'rev-parse', '--verify', args.base + '^{commit}').decode().strip()
    scripts = {'base': git(ROOT, 'show', base + ':scripts/package_source.py'),
               'candidate': (ROOT / 'scripts/package_source.py').read_bytes()}
    trials = []
    with tempfile.TemporaryDirectory() as tmp:
        parent = Path(tmp)
        root, tool = fixture(parent, args.fixture, base)
        for pair in range(args.pairs):
            order = ('base', 'candidate') if pair % 2 == 0 else ('candidate', 'base')
            trials.append({key: run(root, tool, scripts[key], parent / 'artifact.zip') for key in order})
    if len({run['sha256'] for pair in trials for run in pair.values()}) != 1:
        raise ValueError('output differs; do not compare timings')
    medians = {k: {m: statistics.median(p[k][m] for p in trials) for m in ('seconds', 'peakKiB')
                   if trials[0][k][m] is not None} for k in scripts}
    print(json.dumps(dict(base=base, fixture=args.fixture, trials=trials, medians=medians), indent=2))


if __name__ == '__main__':
    main()
