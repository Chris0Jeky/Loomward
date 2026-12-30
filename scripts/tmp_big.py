"""Throwaway: the app against the real engine on a very large invented tree. Prints times, errors and refusals."""
import argparse, json, os, random, re, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from playwright.sync_api import sync_playwright

ROOT = Path(__file__).resolve().parents[1]
VIEWS = 'today room gone restore copy duplicates clutter reclaim explorer collections atlas tiers review ask applications alerts health observatory agent-access'.split()


def names(files: int):
    """(folder, how many files) of an invented home folder: photos in one long folder, projects with dependencies, deep and odd ones."""
    r = random.Random(7)
    out, left = [], files
    def add(folder, n, size, ext):
        nonlocal left
        n = min(n, left); left -= n
        out.append((folder, n, size, ext))
    add('Pictures/All in one folder', files // 8, 900, 'jpg')
    add('Mail/export', files // 16, 300, 'eml')
    for i in range(40):
        add(f'Music/Artist {i:02}/Album {i % 5}', 14, 5000, 'flac')
    d = 'Deep'
    for i in range(40):
        d += f'/level {i:02}'
        add(d, 3, 50, 'txt')
    p = 0
    while left > 0:
        base = f'Projects/app {p:03}'
        add(f'{base}/src', 30, 700, 'ts')
        add(f'{base}/.git/objects/{p % 256:02x}', 40, 200, 'bin')
        for m in range(60):
            for part in ('', '/lib', '/lib/internal', '/dist'):
                add(f'{base}/node_modules/package-{m:03}{part}', r.randint(3, 14), 150, 'js')
        for m in range(10):
            add(f'{base}/target/debug/deps/unit-{m}', 12, 400, 'o')
        p += 1
    return [x for x in out if x[1]]


def build(root: Path, files: int) -> tuple[int, int]:
    todo = names(files)
    def one(job):
        folder, n, size, ext = job
        at = root / folder
        at.mkdir(parents=True, exist_ok=True)
        for i in range(n):
            with open(at / f'item {i:06}.{ext}', 'wb') as f:
                f.write(b'x' * (size + i % 97))
    began = time.monotonic()
    with ThreadPoolExecutor(16) as pool:
        list(pool.map(one, todo))
    folders = len({str(q) for f, *_ in todo for q in [Path(f), *Path(f).parents]}) 
    print(f'built {sum(t[1] for t in todo):,} files in {folders:,} folders in {time.monotonic() - began:.0f} s', flush=True)
    return sum(t[1] for t in todo), folders


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument('--browser'); ap.add_argument('--files', type=int, default=300_000)
    ap.add_argument('--shots', type=Path); ap.add_argument('--keep-going', action='store_true'); ap.add_argument('--big', action='store_true')
    a = ap.parse_args()
    a.shots.mkdir(parents=True, exist_ok=True)
    rel = ROOT / 'target/release'
    with tempfile.TemporaryDirectory(prefix='big-', dir=ROOT / 'target/test-roots', ignore_cleanup_errors=True) as t:
        base = Path(t); lab, state = base / 'lab', base / 'state'
        subprocess.run([str(ROOT / 'target/debug/examples/lab_roots.exe'), str(state), str(lab)], check=True)
        build(lab, a.files)
        log = open(base / 'serve.log', 'ab')
        proc = subprocess.Popen([str(rel / 'loomward-serve.exe'), '--state-dir', str(state), '--static', str(ROOT / 'app/dist'), '--grant-root', str(lab)], stdout=subprocess.PIPE, stderr=log, text=True)
        url = proc.stdout.readline().strip()
        def memory():
            o = subprocess.run(['pwsh', '-NoProfile', '-Command', f'(Get-Process -Id {proc.pid}).PeakWorkingSet64/1MB'], capture_output=True, text=True).stdout.strip()
            return o.split('.')[0]
        calls: list[tuple[str, float, str, int]] = []
        with sync_playwright() as pw:
            b = pw.chromium.launch(executable_path=a.browser)
            page = b.new_context(viewport={'width': 1280, 'height': 900}).new_page()
            page.set_default_timeout(20000)
            page.on('pageerror', lambda e: print('PAGE ERROR', str(e)[:300], flush=True))
            def finished(r):
                if not r.url.endswith('/api/v3/call'): return
                try:
                    q = json.loads(r.post_data or '{}'); body = r.response().body(); ans = json.loads(body)
                    err = ans.get('error') or {}
                    calls.append((q['command'], r.timing['responseEnd'], f"{err.get('code', '')} {(err.get('detail') or {}).get('reason', '')}".strip(), len(body)))
                except Exception as e: calls.append(('?', 0, repr(e)[:80], 0))
            page.on('requestfinished', finished)
            page.on('requestfailed', lambda r: calls.append(((json.loads(r.post_data or '{}') if r.post_data else {}).get('command', r.url[-30:]), 0, f'FAILED {r.failure}', 0)))
            page.goto(url)
            def visit(view, tag=''):
                calls.clear()
                began = time.monotonic()
                page.evaluate(f"location.hash = '#/{view}'")
                quiet, last, seen = time.monotonic(), None, None
                while time.monotonic() - began < 60:
                    page.wait_for_timeout(250)
                    text = page.locator('main').inner_text()
                    now = re.sub(r'\d', '', text)
                    if now != last: last, quiet, seen = now, time.monotonic(), text
                    if time.monotonic() - quiet > 5: break
                settled = quiet - began
                worst: dict = {}
                for c, ms, err, size in calls:
                    w = worst.setdefault(c, [0, 0, 0, set()]); w[0] += 1; w[1] = max(w[1], ms); w[2] = max(w[2], size)
                    if err: w[3].add(err)
                slow = {c: f'{n}x max {ms:.0f} ms {size >> 10} KiB {" ".join(sorted(e))}'.strip() for c, (n, ms, size, e) in worst.items() if ms > 300 or e or size > 500_000}
                alerts = [x.strip()[:200] for x in page.locator('main [role=alert]').all_inner_texts() if x.strip()]
                print(f'== {tag or view}: settled {settled:.1f} s; alerts {alerts}; slow {json.dumps(slow)}', flush=True)
                page.screenshot(path=str(a.shots / f'big-{tag or view}.png'))
                return text
            page.evaluate("location.hash = '#/health'")
            row = page.locator('ul.scans li').first
            row.get_by_role('button', name=re.compile('^Scan ')).click()
            began = time.monotonic()
            print('ROOM WHILE SCANNING', visit('room', 'room-first-scan')[:900].replace('\n', ' | '), flush=True)
            page.evaluate("location.hash = '#/health'")
            page.locator('ul.scans li .job', has_text='Finished').wait_for(timeout=600000)
            print(f'scan finished after {time.monotonic() - began:.0f} s; {page.locator("ul.scans li").first.inner_text()[:400]!r}; peak MB {memory()}', flush=True)
            for v in VIEWS:
                try:
                    text = visit(v)
                    if v in ('room', 'explorer', 'atlas', 'gone', 'clutter', 'duplicates', 'reclaim', 'review'): print('  ', text[:1100].replace('\n', ' | '), flush=True)
                except Exception as e: print(f'== {v} FAILED {e!r}'[:600], flush=True)
            visit('review', 'review-again')
            for turn in ('Next review page', 'Next review page', 'Not now', 'Deferred', 'Review now'):
                began = time.monotonic(); calls.clear()
                page.locator('main').get_by_role('button', name=re.compile('^' + turn)).first.click()
                page.wait_for_timeout(300)
                page.locator('main table.tbl').first.wait_for(timeout=15000)
                print(f'review: {turn}:', [(c, round(ms), e) for c, ms, e, _ in calls], page.get_by_role('region', name='Learning review queue').inner_text()[:420].replace('\n', ' | '), flush=True)
            print('peak MB', memory(), flush=True)
            calls.clear(); page.evaluate("location.hash = '#/health'")
            page.wait_for_timeout(1500)
            row.get_by_role('button', name=re.compile('^Scan |again', re.I)).first.click()
            print('ROOM WHILE READ AGAIN', visit('room', 'room-second-scan')[:700].replace('\n', ' | '), flush=True)
            page.wait_for_timeout(20000)
            print('ROOM LATER', visit('room', 'room-after-second')[:700].replace('\n', ' | '), flush=True)
            b.close()
        proc.kill(); proc.wait()
        log.close(); print((base / 'serve.log').read_text(errors='replace')[-1500:])
    return 0


sys.exit(main())
