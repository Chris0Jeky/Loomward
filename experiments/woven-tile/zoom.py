"""Compare Atlas zoom on two local dev-fixture builds; uses only synthetic mock data."""
import argparse
import json
import mimetypes
import statistics
import sys
from pathlib import Path
from urllib.parse import unquote, urlsplit

from playwright.sync_api import expect, sync_playwright

# Same 900 ms keyboard drill and median definition as app/tests/e2e/test_atlas.py.
SAMPLE = """async () => {
  const gaps = []; let last = 0, go = true;
  const tick = t => { if(last) gaps.push(t-last); last=t; if(go) requestAnimationFrame(tick); };
  requestAnimationFrame(tick);
  document.querySelector('main canvas').dispatchEvent(new KeyboardEvent('keydown',
    {key:'Enter',bubbles:true}));
  await new Promise(done => setTimeout(done,900)); go=false;
  gaps.sort((a,b)=>a-b);
  const med=gaps[gaps.length >> 1];
  return {frames:gaps.length, median_frame_ms:med || null, fps_median:med ? 1000/med : null};
}"""


def sample(browser, dist):
    page = browser.new_page(viewport={"width": 1360, "height": 900})

    def route(req):
        url = urlsplit(req.request.url)
        if url.netloc != "127.0.0.1" or req.request.method != "GET":
            return req.abort()
        name = unquote(url.path).lstrip("/") or "index.html"
        path = (dist / name).resolve()
        if dist not in path.parents or not path.is_file():
            return req.fulfill(status=404, body="")
        return req.fulfill(content_type=mimetypes.guess_type(path)[0] or "application/octet-stream",
                           body=path.read_bytes())

    try:
        page.route("**/*", route)
        page.goto("http://127.0.0.1/?transport=mock#/atlas")
        expect(page.locator("main .status")).to_contain_text("2,500 files and folders")
        expect(page.locator("main .status")).to_contain_text("invented data")
        canvas = page.locator("main canvas").first
        canvas.focus()
        page.keyboard.press("ArrowRight")
        expect(page.locator("#atlas-live")).not_to_have_text("")
        page.keyboard.press("Home")
        page.wait_for_timeout(1900)
        crumbs = page.locator('main nav[aria-label="Location"] button')
        count = crumbs.count()
        result = page.evaluate(SAMPLE)
        expect(crumbs).to_have_count(count + 1)
        return result
    finally:
        page.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--browser")
    args = parser.parse_args()
    dirs = {key: getattr(args, key).resolve() for key in ("before", "after")}
    if dirs["before"] == dirs["after"] or any(not (d / "index.html").is_file() for d in dirs.values()):
        parser.error("provide two distinct built app fixture directories")
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=args.browser, headless=True)
        pairs = []
        for i in range(4):
            order = ["before", "after"] if i % 2 == 0 else ["after", "before"]
            pair = {"order": order}
            for name in order:
                pair[name] = sample(browser, dirs[name])
                print(f"pair {i + 1} {name}: {pair[name]}", file=sys.stderr, flush=True)
            pairs.append(pair)
        def summarize(key):
            valid = [p[key]["fps_median"] for p in pairs if p[key]["fps_median"] is not None]
            return {"measurable": len(valid), "attempted": len(pairs),
                    "met_50_fps": sum(v >= 50 for v in valid),
                    "median_measurable_fps": statistics.median(valid) if valid else None}
        print(json.dumps({"browser": browser.version, "pairs": pairs,
                          "summary": {key: summarize(key) for key in dirs}}, indent=2))
        browser.close()


if __name__ == "__main__":
    main()
