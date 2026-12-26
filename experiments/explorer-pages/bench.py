"""Paired production Explorer paging and selection on a deterministic loopback catalogue.

Requires Python with Playwright and two built app/dist directories. This drives the actual app
over HTTP/SSE with invented results. No disk scan, file operations, collection or copy commits.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path
import statistics
import sys
import threading
from time import perf_counter

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
import test_app as shell  # reuse the project's static server, token and SSE handshake


def trial(browser, url, size, count):
    template = json.loads((ROOT / 'contracts/v3/examples/commands/search.query.result.json').read_text())
    hit = template['hits'][0]
    calls = []
    errors = []
    with browser.new_context(viewport={'width': 1360, 'height': 900}) as ctx:
        p = ctx.new_page()
        cdp = ctx.new_cdp_session(p)
        cdp.send('Performance.enable')

        def task_ms():
            metrics = cdp.send('Performance.getMetrics')['metrics']
            return 1000 * next(metric['value'] for metric in metrics if metric['name'] == 'TaskDuration')
        p.on('pageerror', lambda e: errors.append(str(e)))

        def reply(route):
            req = route.request.post_data_json
            command, payload = req['command'], req['payload']
            if command == 'search.query':
                start = int(payload['cursor'] or 0)
                calls.append(start)
                stop = min(size, start + payload['limit'])
                hits = [dict(hit, row=dict(hit['row'], node_id=f'nd_{i}', name=f'shared-{i:05}.pdf'))
                        for i in range(start, stop)]
                result = dict(template, hits=hits, next_cursor=str(stop) if stop < size else None)
            elif command == 'collections.list':
                result = {'collections': []}
            elif command == 'tree.slice':
                result = {'nodes': [], 'edges': []}
            else:
                return route.continue_()
            route.fulfill(json=shell.envelope(req, result))

        p.route('**/api/v3/call', reply)
        p.goto(f'{url}/#token={shell.TOKEN}')
        p.locator('.chip.conn[data-state="connected"]').wait_for()
        p.evaluate("location.hash = '#/explorer'")
        p.get_by_role('searchbox', name='Search names').fill('shared')
        p.wait_for_function("() => document.querySelector('#root-scope-note')?.textContent.includes('Scope changes apply')")
        start = perf_counter()
        p.get_by_role('button', name='Search', exact=True).evaluate('el => el.click()')
        p.wait_for_function("n => document.querySelectorAll('main .copy-select').length === n",
                            arg=min(50, size), polling=10)
        first_ms = 1000 * (perf_counter() - start)
        start = perf_counter()
        for end in range(50, size, 50):
            # DOM click avoids Playwright's scroll and artificial actionability wait. Each click
            # still goes through the app, real fetch, parse, keyed table render and count change.
            p.get_by_role('button', name='Load more', exact=True).evaluate('el => el.click()')
            p.wait_for_function("n => document.querySelectorAll('main .copy-select').length === n",
                                arg=min(size, end + 50), polling=10)
        pages_ms = 1000 * (perf_counter() - start)
        assert calls == list(range(0, size, 50)), calls
        # Measure click and Svelte flush, not input hardware, scroll or compositor frame latency.
        before_task = task_ms()
        result = p.evaluate("""async ({size, count}) => {
          const boxes = [...document.querySelectorAll('main .copy-select')];
          const status = document.querySelector('[aria-label="Selected rows"] [role="status"]');
          const chosen = Array.from({length: count}, (_, i) => Math.floor(i * size / count));
          const now = performance.now();
          for (let i = 0; i < count; i++) {
            boxes[chosen[i]].click();
            await Promise.resolve(); await Promise.resolve();
            if (!status.textContent.includes((i + 1) + ' selected across folders')) throw Error('stale selection count: '+i);
          }
          const selectedMs = performance.now() - now;
          const actual = boxes.flatMap((el, i) => el.checked ? [i] : []);
          if (JSON.stringify(actual) !== JSON.stringify(chosen)) throw Error('wrong identities selected');
          document.querySelector('[aria-label="Selected rows"] button:last-of-type').click();
          await Promise.resolve(); await Promise.resolve();
          if (boxes.some(el => el.checked) || !status.textContent.includes('0 selected')) throw Error('clear lost');
          return selectedMs;
        }""", {'size': size, 'count': count})
        selection_task = task_ms() - before_task
        assert not errors, errors
        return dict(first_ms=round(first_ms, 2), append_ms=round(pages_ms, 2),
                    select_ms=round(result, 2), select_clear_task_ms=round(selection_task, 2), pages=len(calls), selected=count)


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--before', type=Path, required=True)
    ap.add_argument('--after', type=Path, required=True)
    ap.add_argument('--browser', help='Chromium executable; otherwise Playwright default')
    ap.add_argument('--pairs', type=int, default=5)
    args = ap.parse_args()
    if args.pairs < 1:
        ap.error('--pairs must be positive')
    dirs = {'before': args.before.resolve(), 'after': args.after.resolve()}
    for path in dirs.values():
        if not (path / 'index.html').is_file():
            ap.error(f'Build not found: {path}')
    shell.engine.dataset = 'synthetic'
    server = shell.ThreadingHTTPServer(('127.0.0.1', 0), shell.Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f'http://127.0.0.1:{server.server_port}'
    try:
        with shell.sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=args.browser, args=['--no-sandbox'])
            print(json.dumps({'chromium': browser.version}))
            for size, count in [(50, 12), (750, 96)]:
                runs = {k: [] for k in dirs}
                for pair in range(args.pairs):
                    for key in (list(dirs) if pair % 2 == 0 else list(reversed(dirs))):
                        shell.DIST = dirs[key]
                        data = trial(browser, url, size, count)
                        runs[key].append(data)
                        print(json.dumps(dict(case=size, pair=pair + 1, build=key, **data)), flush=True)
                for key, values in runs.items():
                    print(json.dumps(dict(case=size, build=key, median={
                        field: round(statistics.median(v[field] for v in values), 2)
                        for field in ['first_ms', 'append_ms', 'select_ms', 'select_clear_task_ms']})), flush=True)
            browser.close()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == '__main__':
    main()
