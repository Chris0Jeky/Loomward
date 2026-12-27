"""Today in the browser: the disk on show, the cloth that follows it, and its picks by mouse, keyboard and touch."""
import re
import json
import threading
from copy import deepcopy
from pathlib import Path

from playwright.sync_api import Browser, Page, expect

from test_app_nav import restyle

# Where the woven part ends, 0..1 of the width: the fell line is the one column of a single colour from top to bottom.
FELL = """() => {
  const c = document.querySelector('canvas.large'), g = c.getContext('2d'), all = g.getImageData(0, 0, c.width, c.height).data;
  for (let x = 0; x < c.width; x++) {
    let same = all[4 * x] + all[4 * x + 1] + all[4 * x + 2] > 300; // bright: a dark gap between dashes is one colour too
    for (let y = 1; y < c.height && same; y++) for (let k = 0; k < 3; k++) same &&= all[4 * (y * c.width + x) + k] === all[4 * x + k];
    if (same) return x / c.width;
  }
  return -1;
}"""
PICTURE = "() => document.querySelector('canvas.large').toDataURL()"


def run_today(browser: Browser, base: str, check) -> None:
    errors: list[str] = []

    def new_page(width: int, height: int, **kw) -> Page:
        p = browser.new_context(viewport={'width': width, 'height': height}, **kw).new_page()
        p.set_default_timeout(8000)
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto(f'{base}/?transport=mock#/today')
        expect(p.get_by_role('group', name='Volumes', exact=True)).to_be_visible()
        return p

    def level(page: Page) -> float | None:
        """The fill level the headline states, 0..1, or None when it says there is none."""
        said = page.locator('#today-say').text_content()
        found = re.search(r' is (\d+)% full$', said)
        if found is None:
            check(said.endswith((' is offline', ' did not say how full it is')), f'today: an unknown level is said in words ({said})')
            return None
        return int(found[1]) / 100

    page = new_page(1280, 800, reduced_motion='reduce')
    picks = page.get_by_role('group', name='Volumes', exact=True).get_by_role('button')
    status = page.get_by_role('status', name='Chosen volume')
    expect(page.locator('.picks [aria-pressed="true"]')).to_have_count(1)
    expect(status).to_have_text('')
    drawn = []
    unknown = 0
    for i in range(picks.count()):
        picks.nth(i).focus()
        page.keyboard.press('Enter')
        expect(picks.nth(i)).to_have_attribute('aria-pressed', 'true')
        expect(page.locator('.picks [aria-pressed="true"]')).to_have_count(1)
        name = picks.nth(i).locator('strong').text_content().strip()
        expect(page.locator('#today-say')).to_contain_text(name)
        expect(status).to_contain_text(name)
        if level(page) is None:  # offline or not observed: said in words, and no fell line that could be read as a level
            page.wait_for_timeout(120)
            unknown += 1
            check(page.evaluate(FELL) == -1, f'today: {name} draws no fell line')
        else:
            page.wait_for_timeout(120)
            at = page.evaluate(FELL)
            drawn.append(at)
            check(abs(at - level(page)) < 0.02, f'today: with reduced motion the fell line of {name} is at once where the words say ({at:.2f}, {level(page):.2f})')
    check(len({round(d, 1) for d in drawn}) > 1, 'today: the disks do not all draw the same cloth')
    check(unknown > 0, 'today: the synthetic disks include one with no known level')
    picks.first.click()
    page.wait_for_timeout(120)
    before = page.evaluate(PICTURE)
    box = page.locator('canvas.large').bounding_box()
    page.mouse.move(box['x'] + box['width'] - 40, box['y'] + 40)
    page.mouse.move(box['x'] + box['width'] - 40, box['y'] + 240, steps=8)
    page.wait_for_timeout(120)
    check(page.evaluate(PICTURE) == before, 'reduced motion: the cloth does not answer a passing mouse')

    # the first link opens Reclaim on the disk on show, not on the one Reclaim would choose itself
    page.get_by_role('link', name='See what could go', exact=True).click()
    expect(page.get_by_role('heading', name='Reclaim', level=1)).to_be_focused()
    volume = page.get_by_label('Volume to review')
    chosen = volume.locator('option:checked')
    expect(chosen).to_have_text('C:')
    # a new link while Reclaim is open counts too, a choice made after it stands, and a volume that is gone is said
    other = volume.locator('option', has_text='G:').get_attribute('value')
    page.evaluate('(id) => { location.hash = `#/reclaim?volume=${encodeURIComponent(id)}`; }', other)
    expect(chosen).to_have_text('G:')
    expect(volume).to_be_enabled()
    volume.select_option(label='E:')
    expect(chosen).to_have_text('E:')
    asked = page.get_by_role('status', name='Volume asked for')
    expect(asked).to_have_text('')
    page.evaluate("location.hash = '#/reclaim?volume=vo_gone'")
    expect(asked).to_contain_text('is not listed any more')
    check(True, 'reclaim: a link opens it on its own volume, and says so when that volume is gone')
    page.context.close()

    # with motion the line travels to the new level, bare threads swing when crossed, and then everything rests
    page = new_page(1280, 800)
    page.wait_for_timeout(2500)
    rest = page.evaluate(PICTURE)
    page.wait_for_timeout(300)
    check(page.evaluate(PICTURE) == rest, 'today: the cloth is still when nothing happens')
    page.evaluate('() => { const ask = requestAnimationFrame; window.asked = 0; window.requestAnimationFrame = (f) => { window.asked++; return ask(f); }; }')
    page.wait_for_timeout(300)
    check(page.evaluate('window.asked') == 0, 'today: and it asks for no frame while it is still')
    box = page.locator('canvas.large').bounding_box()
    x = box['x'] + box['width'] - 30
    page.mouse.move(x, box['y'] + 60)
    page.mouse.move(x, box['y'] + 260, steps=10)
    page.wait_for_timeout(60)
    swinging = page.evaluate(PICTURE)
    page.wait_for_timeout(60)
    check(page.evaluate(PICTURE) != swinging, 'today: bare threads swing when the mouse crosses them')
    page.wait_for_timeout(2300)
    rest = page.evaluate(PICTURE)
    page.wait_for_timeout(200)
    check(page.evaluate(PICTURE) == rest, 'today: plucked threads come to rest')
    # a disk with no known level shows none, not even on the way from the last one
    picks = page.get_by_role('group', name='Volumes', exact=True).get_by_role('button')
    offline = picks.filter(has_text='synthetic-offline')
    seen = offline.evaluate('''async (b) => { const fell = %s, out = []; b.click(); for (let i = 0; i < 12; i++) { await new Promise((r) => setTimeout(r, 30)); out.push(fell()); } return out; }''' % FELL)
    check(set(seen) == {-1}, f'today: an offline disk never shows the last level, even with motion ({seen[:4]})')
    # motion turned off half way: the line is at its end at once
    picks.first.click()
    page.wait_for_timeout(60)
    page.emulate_media(reduced_motion='reduce')
    page.wait_for_timeout(120)
    check(abs(page.evaluate(FELL) - level(page)) < 0.02, 'reduced motion, turned on while the line moves: it is at its end at once')
    page.context.close()

    for width, height, kw in ((390, 844, {'has_touch': True, 'is_mobile': True}), (320, 256, {})):
        page = new_page(width, height, **kw)
        pick = page.get_by_role('group', name='Volumes', exact=True).locator('button[aria-pressed="false"]').last
        name = pick.locator('strong').text_content().strip()
        pick.tap() if kw else pick.click()
        expect(page.locator('#today-say')).to_contain_text(name)
        check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), f'1.4.10 Today reflows at {width}px')
        page.context.close()
    # text at twice its size wraps the status line; the headline makes room for it
    for width in (320, 1280):
        page = new_page(width, 720)
        restyle(page, 'html { font-size: 200% !important }')
        page.wait_for_timeout(200)
        gap = page.evaluate("document.querySelector('main h1').getBoundingClientRect().top - document.querySelector('.masthead').getBoundingClientRect().bottom")
        check(gap >= 0, f'1.4.4 at 200% text the headline is clear of the status line at {width}px ({gap:.0f}px)')
        page.context.close()
    page = new_page(900, 420)
    restyle(page, 'html { font-size: 200% !important }')
    page.evaluate("location.hash = '#/tiers'")
    expect(page.get_by_role('heading', name='Tiers', level=1)).to_be_focused()
    page.evaluate("location.hash = '#/today'")
    expect(page.get_by_role('heading', name='Today', level=1)).to_be_focused()
    check(page.evaluate("(() => { const r = document.activeElement.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; })()"), '2.4.7 with large text in a short window the headline that takes the focus is on screen')
    page.context.close()
    check(not errors, f'today: no page errors {errors[:2]}')
    run_reclaim_coalescing(browser)


def run_thread(browser: Browser, base: str, check) -> None:
    """J and K through what needs you, and the thread from the item in hand to its disk."""
    def hover(item) -> None:
        item.scroll_into_view_if_needed()
        box = item.bounding_box()
        for x in (10, 30):  # the first move after a scroll reports no distance
            page.mouse.move(box['x'] + x, box['y'] + 12)

    page = browser.new_context(viewport={'width': 1280, 'height': 800}).new_page()
    page.set_default_timeout(8000)
    page.goto(f'{base}/?transport=mock#/today')
    needs = page.locator('.needs li')
    expect(page.locator('.needs [data-need^="reclaim-"]')).to_have_count(1)
    links = page.locator('.needs a')
    ends = '''() => { const p = document.querySelector('.wire path'); if (!p) return null;
        const b = p.ownerSVGElement.getBoundingClientRect(), at = (l) => { const q = p.getPointAtLength(l); return [q.x + b.left, q.y + b.top]; };
        const line = document.activeElement.closest('li').getBoundingClientRect(), disk = document.querySelector('.picks .lit').getBoundingClientRect(), [sx, sy] = at(0), [ex, ey] = at(p.getTotalLength());
        const first = document.querySelector('.needs').getBoundingClientRect().left; let crosses = false;
        for (let l = 0; l < p.getTotalLength(); l += 6) { const [x, y] = at(l); if (x > first && y > disk.bottom + 9) crosses = true; }
        return { start: sx < line.left && sy > line.top && sy < line.bottom, end: ex > disk.left && ex < disk.right && Math.abs(ey - disk.bottom) < 2, crosses, disk: document.querySelector('.picks .lit strong').textContent.trim() }; }'''
    page.keyboard.press('j')
    expect(links.first).to_be_focused()
    page.keyboard.press('k')
    expect(links.last).to_be_focused()
    page.wait_for_timeout(700)
    got = page.evaluate(ends)
    check(got == {'start': True, 'end': True, 'crosses': False, 'disk': 'C:'}, f'today: K goes to the last item, and a thread runs from it to its disk without crossing words ({got})')
    page.keyboard.press('j')
    expect(links.first).to_be_focused()
    check(page.locator('.wire').count() == 0, 'today: an item whose disk is not listed has no thread')
    page.keyboard.press('j')
    expect(page.locator('.picks .lit')).to_have_count(1)
    expect(links.nth(1)).to_have_accessible_description(re.compile(r'On \S'))
    # a mouse that rests on another item does not take the thread from the keyboard, not even when the page scrolls under it
    hover(needs.first)
    expect(page.locator('.wire')).to_have_count(0)
    page.keyboard.press('k')
    page.keyboard.press('j')
    expect(links.nth(1)).to_be_focused()
    page.wait_for_timeout(300)
    line = links.nth(1).evaluate("(a) => { const r = a.closest('li').getBoundingClientRect(), p = document.querySelector('.wire path'), b = p.ownerSVGElement.getBoundingClientRect(), y = p.getPointAtLength(0).y + b.top; return y > r.top && y < r.bottom; }")
    check(line, 'today: the thread is on the item J went to, with the mouse resting on another')
    # a mouse passing over another item borrows the thread; the one with the focus has it again afterwards
    hover(needs.last)
    expect(page.locator('.wire')).to_have_count(1)
    lent = page.locator('.wire path').get_attribute('d')
    page.mouse.move(1000, 40)
    expect(page.locator('.wire path')).not_to_have_attribute('d', lent)
    check(page.locator('.wire').count() == 1, 'today: the focused item keeps its thread when the mouse has gone by')
    page.get_by_role('heading', name='Today', level=1).click()
    links.nth(1).evaluate('(a) => a.blur()')
    expect(page.locator('.wire')).to_have_count(0)
    hover(needs.nth(1))
    expect(page.locator('.wire')).to_have_count(1)
    check(True, 'today: the thread follows a hand on the item as well, and goes with it')
    page.context.close()

    page = browser.new_context(viewport={'width': 390, 'height': 844}, reduced_motion='reduce').new_page()
    page.goto(f'{base}/?transport=mock#/today')
    expect(page.locator('.needs [data-need^="reclaim-"]')).to_have_count(1)
    page.keyboard.press('k')
    page.wait_for_timeout(100)
    got = page.evaluate(ends)
    check(got == {'start': True, 'end': True, 'crosses': False, 'disk': 'C:'}, f'today: on a phone the thread climbs the margin too ({got})')
    check(page.evaluate("getComputedStyle(document.querySelector('.wire path')).animationDuration") == '0s', 'reduced motion: the thread is there at once')
    page.keyboard.press('Control+k')
    page.get_by_role('checkbox', name='Single keys').uncheck()
    page.keyboard.press('Escape')
    page.get_by_role('heading', name='Today', level=1).click()
    page.evaluate('document.activeElement.blur()')
    page.keyboard.press('j')
    check(page.evaluate("document.activeElement.closest('.needs')") is None and page.locator('.keys').count() == 0, '2.1.4 J and K are off with the other plain keys')
    page.context.close()


def run_reclaim_coalescing(browser):
    """Real Today/HTTP view: held synthetic heavy plan, repeated reads, new target scope."""
    from test_app_views import FakeEngine, TOKEN, wait_until

    fixtures = Path(__file__).resolve().parents[1] / 'contracts/v3/examples/commands'

    def fixture(command):
        return json.loads((fixtures / f'{command}.result.json').read_text())

    def root_for(volume_id):
        root = deepcopy(fixture('roots.list')['roots'][0])
        root.update(root_id='rt_' + volume_id, volume_id=volume_id,
                    display_path={'text': 'Synthetic ' + volume_id, 'truncated': False})
        return root

    class SlowReclaimEngine(FakeEngine):
        def __init__(self):
            super().__init__()
            self.roots = [root_for('vo_old_a'), root_for('vo_old_b')]
            self.drives = []
            for id in ('vo_old_a', 'vo_old_b', 'vo_new_a', 'vo_new_b'):
                volume = deepcopy(fixture('volumes.list')['volumes'][0])
                volume.update(volume_id=id, display_name=id, mount_points=[], capacity_bytes='100000000000', free_bytes='1')
                self.drives.append(volume)
            self.held_plan = threading.Event()
            self.calls = []
            self.lock = threading.Lock()

        def plan_calls(self):
            with self.lock:
                return self.calls[:]

        def result(self, req):
            cmd = req['command']
            if cmd == 'alerts.list':
                answer = fixture(cmd)
                answer.update(items=[], active_count=0)
                return answer
            if cmd == 'changes.new_since':
                answer = fixture(cmd)
                answer.update(root_id=req['payload']['root_id'], outcome='no_baseline', baseline=None,
                              new_files=None, new_dirs=None, logical_bytes=None, allocated_bytes=None,
                              allocation_unknown_files=None, largest_files=[], largest_folders=[], caveats=[],
                              partial=False, partial_reasons=[])
                return answer
            if cmd != 'reclaim.plan':
                return super().result(req)
            id = req['payload']['volume_id']
            assert req['payload'] == {'volume_id': id, 'limit': 20}
            with self.lock:
                self.calls.append(id)
            if id.startswith('vo_old'):
                if not self.held_plan.wait(20):
                    return ('resource_budget', 'Synthetic test gate timed out')
                return ('resource_budget', 'Obsolete synthetic reclaim refusal')
            if id == 'vo_new_b':
                return ('resource_budget', 'Current synthetic reclaim refusal')
            answer = fixture(cmd)
            answer['volume']['volume_id'] = id
            return answer

    engine = SlowReclaimEngine()
    engine.start()
    context = browser.new_context()
    page = context.new_page()
    try:
        page.goto(f'{engine.base}/?transport=http#token={TOKEN}')
        expect(page.get_by_role('heading', name='Today', level=1)).to_be_visible()
        pending = page.get_by_text('Reading reclaim plans for the nearly full volumes.', exact=True)
        expect(pending).to_be_visible()
        wait_until(page, lambda: len(engine.plan_calls()) >= 1)
        assert engine.plan_calls() == ['vo_old_a']
        # Repeated refreshed snapshots while the real fake-engine plan is held.
        for _ in range(3):
            before = engine.served.get('roots.list', 0)
            engine.invalidate()
            wait_until(page, lambda: engine.served.get('roots.list', 0) > before)
            page.wait_for_timeout(120)
            assert engine.plan_calls() == ['vo_old_a']
        engine.roots = [root_for('vo_new_a'), root_for('vo_new_b')]
        before = engine.served.get('roots.list', 0)
        engine.invalidate()
        wait_until(page, lambda: engine.served.get('roots.list', 0) > before)
        page.wait_for_timeout(200)
        assert engine.plan_calls() == ['vo_old_a']
        expect(pending).to_be_visible()
        expect(page.locator('.needs [data-need^="reclaim-"]')).to_have_count(0)

        engine.held_plan.set()
        expect(page.locator('.needs [data-need="reclaim-vo_new_a"]')).to_be_visible()
        expect(page.get_by_text('Current synthetic reclaim refusal', exact=True)).to_be_visible()
        expect(page.get_by_text('Obsolete synthetic reclaim refusal', exact=True)).to_have_count(0)
        expect(pending).to_have_count(0)
        assert engine.plan_calls() == ['vo_old_a', 'vo_new_a', 'vo_new_b']
    finally:
        engine.held_plan.set()
        context.close()
        engine.stop()
    print('PASS Today reclaim coalescing: held heavy call drains, burst and removed target dropped, newest plans/failure disclosed')
