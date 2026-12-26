"""Compare two versions of the production renderer in a local headless Chromium.

Only synthetic palettes and tile states; no shell, user paths, real scans, app
server or network. The baseline is read from this checkout's Git object store.
"""
import argparse
import json
import statistics
import subprocess
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = "c06587045c32fd3ff120309622d2841fbc1056a8"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--browser", help="optional system Chromium executable")
    parser.add_argument("--base", default=BASE, help="baseline Git commit available locally")
    args = parser.parse_args()
    base = subprocess.check_output(["git", "rev-parse", "--verify", args.base + "^{commit}"],
                                  cwd=ROOT, text=True).strip()
    routes = {"/": ("text/html", "<!doctype html><title>Synthetic weave comparator</title>"),
              "/compare.js": ("text/javascript", (HERE / "compare.js").read_text())}
    for name in ["weave.js", "colour.js", "woven-treemap.js", "layout.js"]:
        path = f"app/viz/{name}"
        original = subprocess.check_output(["git", "show", f"{base}:{path}"], cwd=ROOT)
        routes["/before/" + name] = ("text/javascript", original)
        routes["/after/" + name] = ("text/javascript", (ROOT / path).read_bytes())

    def handle(route):
        url = urlsplit(route.request.url)
        if url.netloc != "weave.invalid" or url.path not in routes:
            return route.abort()
        mime, body = routes[url.path]
        return route.fulfill(status=200, content_type=mime, body=body)

    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, headless=True)
        result = {"base": base, "browser": browser.version, "backends": {}}
        for backend in ["OffscreenCanvas", "HTMLCanvasElement"]:
            page = browser.new_page()
            page.route("**/*", handle)
            if backend == "HTMLCanvasElement":
                page.add_init_script("window.OffscreenCanvas = undefined;")
            page.goto("http://weave.invalid/")
            parity = page.evaluate("async backend => (await import('/compare.js')).check(backend)", backend)
            result["backends"][backend] = {"parity": parity, "timing": {}}
            for workload in ["tiles96", "legend18"]:
                samples = page.evaluate("async name => (await import('/compare.js')).measure(name)", workload)
                medians = {v: statistics.median(r[v] for r in samples) for v in ("before", "after")}
                result["backends"][backend]["timing"][workload] = {"pairs_ms": samples, "median_ms": medians}
            page.close()
        browser.close()
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
