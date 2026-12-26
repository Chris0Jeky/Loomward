"""Exercise the Overview browser oracle against real renderer controls (no product state or personal data)."""
import argparse
import tempfile
import threading
from pathlib import Path

from playwright.sync_api import expect, sync_playwright

import test_app as suite
from test_app_nav import interrupted_return, observe_overview, restyle


def run(browser, base: str, case: str) -> None:
    reduced = case in ('reduced', 'ignore-reduced')
    ctx = browser.new_context(viewport={'width': 1280, 'height': 800},
                              reduced_motion='reduce' if reduced else 'no-preference')
    try:
        page = ctx.new_page()
        page.set_default_timeout(8000)
        page.goto(f'{base}/?transport=mock#/today')
        expect(page.get_by_role('heading', name='Today', level=1)).to_be_visible()
        observe_overview(page)
        if case == 'missing-stage':
            restyle(page, '::view-transition-group(stage) { animation-name: none !important }')
        if case in ('long-stage', 'blink-stage'):
            duration = 900 if case == 'long-stage' else 1
            restyle(page, f'::view-transition-group(stage) {{ animation-duration: {duration}ms !important }}')
        if case == 'ignore-reduced':
            page.evaluate("""() => { const media = window.matchMedia.bind(window);
                window.matchMedia = q => media(q === '(prefers-reduced-motion: reduce)' ? 'not all' : q); }""")
        if case in ('late-ready', 'skip-return'):
            page.evaluate("""mode => {
                const start = document.startViewTransition.bind(document);
                document.startViewTransition = update => {
                    if (!document.querySelector('dialog[aria-labelledby="all-views"][open]')) return start(update);
                    if (mode === 'skip-return') {
                        const run = start(update);
                        run.skipTransition(); // the dialog still closes; the preceding opening had a real stage
                        return run;
                    }
                    return start(async () => {
                        // Hold the return capture until the old fixed-time sample has actually run.
                        await new Promise(resolve => setTimeout(() => {
                            window.oldStage = document.getAnimations().filter(a =>
                                a.effect?.pseudoElement === '::view-transition-group(stage)').length;
                            resolve();
                        }, 120));
                        await update();
                    });
                };
            }""", case)
        observations = []
        interrupted_return(page, page.get_by_role('dialog', name='All views'), 'Today',
                           'reduce' if reduced else 'no-preference', lambda passed, why: observations.append((passed, why)))
        wanted = case not in ('missing-stage', 'skip-return', 'long-stage', 'blink-stage', 'ignore-reduced')
        assert len(observations) == 1 and bool(observations[0][0]) == wanted, (case, observations)
        if case == 'late-ready':
            assert page.evaluate('window.oldStage') == 0, 'the former sample should miss a not-yet-ready return'
        # Read after completion: no transient stage remains. A stored ready observation must not disappear.
        assert page.evaluate("""document.getAnimations().every(a =>
            a.effect?.pseudoElement !== '::view-transition-group(stage)')""")
        print(f"PASS {case}: oracle {'accepted' if wanted else 'rejected'}; {observations[0][1]}")
    finally:
        ctx.close()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--browser', help='Chromium executable (otherwise use Playwright Chromium)')
    ap.add_argument('--repeat', type=int, default=1)
    args = ap.parse_args()
    if args.repeat < 1:
        ap.error('--repeat must be positive')
    with tempfile.TemporaryDirectory() as temp:
        suite.DIST = Path(temp) / 'app'
        suite.build_app(suite.DIST, development=True)
        with suite.ThreadingHTTPServer(('127.0.0.1', 0), suite.Handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            try:
                with sync_playwright() as pw:
                    browser = pw.chromium.launch(executable_path=args.browser, args=['--no-sandbox'])
                    try:
                        for _ in range(args.repeat):
                            for case in ('normal', 'reduced', 'late-ready', 'missing-stage', 'skip-return', 'long-stage', 'blink-stage', 'ignore-reduced'):
                                run(browser, f'http://127.0.0.1:{server.server_port}', case)
                    finally:
                        browser.close()
            finally:
                server.shutdown()


if __name__ == '__main__':
    main()
