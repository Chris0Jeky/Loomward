"""Make room, in the browser on the mock transport: the proposal, ticks by keyboard and mouse, the sums, the drive asked for,
a plan to copy, and a width of 390 px. Every folder is invented."""
import json
import re
from pathlib import Path
from threading import Event, Lock

from playwright.sync_api import Browser, Page, expect
from test_app_views import FakeEngine, TOKEN, wait_until


def run_room(browser: Browser, base: str, check) -> None:
    errors: list[str] = []

    def new_page(width: int, height: int, at: str = '#/room', **kw) -> Page:
        p = browser.new_context(viewport={'width': width, 'height': height}, **kw).new_page()
        p.set_default_timeout(8000)
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto(f'{base}/?transport=mock{at}')
        expect(p.get_by_role('heading', name='What fills it, the largest first')).to_be_visible()
        return p

    page = new_page(1280, 800, permissions=['clipboard-read', 'clipboard-write'])
    said, plan = page.locator('h2.say'), page.get_by_role('region', name='Your plan')
    expect(said).to_have_text(re.compile(r'^\S+ is \d+% full\.'))
    rows = page.locator('.rows > li > label input')
    check(rows.count() >= 2, f'room: folders are listed ({rows.count()})')
    # The mock has no native identities; its entry totals cannot be a physical capacity split.
    expect(page.get_by_text('The folder totals cannot be split into measured parts', exact=False)).to_be_visible()
    expect(page.get_by_role('list', name='What fills the drive')).to_have_count(0)
    # every tick away: nothing goes, and it says so
    for i in range(rows.count()):
        if rows.nth(i).is_checked():
            rows.nth(i).uncheck()
    expect(plan).to_contain_text('Nothing is ticked, so everything stays where it is.')
    check(page.get_by_role('button', name='Copy the plan').count() == 0, 'room: without a folder there is no plan to copy')
    first = page.locator('.rows > li > label input:enabled').first
    first.focus()
    page.keyboard.press('Space')
    expect(first).to_be_checked()
    expect(plan.get_by_role('status').first).to_contain_text('1 folder,')
    expect(said).to_contain_text('If all that space came free')
    page.get_by_role('button', name='Copy the plan').click()
    expect(plan).to_contain_text('Copied.')
    text = page.evaluate('navigator.clipboard.readText()')
    check(text.startswith('Make room on ') and 'If all that space came free' in text and 'A file can go by two names' in text and 'Recycle Bin is emptied' in text, 'room: the copied plan is whole')
    # a folder inside a ticked one goes along: it cannot be counted twice
    inside = page.locator('.rows > li').filter(has=page.locator('label input:checked')).locator('details')
    if not inside.count():
        rows.evaluate_all('(all) => all.filter((e) => !e.checked && !e.disabled).forEach((e) => e.click())')
    inside.first.locator('summary').click()
    kid = inside.first.locator('input').first
    expect(kid).to_be_checked()
    expect(kid).to_be_disabled()
    # another drive, and the ticks of the first are still there on the way back
    drive = page.get_by_label('Drive', exact=True)
    here = drive.input_value()
    other = drive.locator('option:not(:checked)').first.get_attribute('value')
    ticked = page.locator('.plan .list').inner_text()
    drive.select_option(other)
    expect(said).to_contain_text('is')
    expect(page.locator('main').get_by_role('alert').or_(page.locator('.plan')).first).to_be_visible()
    drive.select_option(here)
    expect(page.locator('.plan .list')).to_have_text(re.compile(re.escape(ticked.split('\n')[0])))
    page.context.close()

    page = new_page(1280, 800, f'#/room?volume={here}')
    expect(page.get_by_label('Drive', exact=True)).to_have_value(here)
    page.evaluate('(id) => { location.hash = `#/room?volume=${encodeURIComponent(id)}`; }', other)
    expect(page.get_by_label('Drive', exact=True)).to_have_value(other)
    page.context.close()

    page = new_page(390, 844, has_touch=True)
    check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), 'room: no sideways scroll at 390 px')
    small = page.locator('.rows label, .plan .btn').evaluate_all('(all) => all.filter((e) => e.getBoundingClientRect().height < 24).length')
    check(small == 0, f'room: every target is at least 24 px high ({small})')
    page.context.close()
    check(not errors, f'room: no page errors: {errors}')
    print('PASS make room: proposal, ticks, sums, drives, copy, 390 px')
    run_first_scan_preview(browser)


def run_first_scan_preview(browser: Browser) -> None:
    """A real view over loopback HTTP: the first answer is useful while the others are still held."""
    class PreviewEngine(FakeEngine):
        def __init__(self):
            super().__init__()
            commands = Path(__file__).resolve().parents[1] / 'contracts/v3/examples/commands'
            self.drives = json.loads((commands / 'volumes.list.result.json').read_text())['volumes'][:1]
            job = json.loads((commands / 'scan.start.result.json').read_text())['job']
            self.roots = []
            self.found = {'Invented folder': 2000}
            self.calls = []
            self.lock = Lock()
            self.gates = {}
            for i in range(12):
                root = self.fake_root(f'E:\\Synthetic-{i:02}')
                root.update(volume_id=self.drives[0]['volume_id'], dataset_class='synthetic')
                root['scan'].update(state='scanning', last_job_id=f'jb_preview_{i}')
                self.roots.append(root)
                root_id = root['root_id']
                self.jobs.append({**job, 'root_id': root_id, 'job_id': f'jb_preview_{i}', 'seq': i + 1})
                self.gates[root_id] = Event()

        def result(self, req):
            payload = req.get('payload') or {}
            if req['command'] != 'tree.slice' or not payload.get('while_reading'):
                return super().result(req)
            root = payload['anchor']['root_id']
            with self.lock:
                self.calls.append(root)
            if not self.gates[root].wait(15):
                return ('deadline_exceeded', 'synthetic preview gate timed out')
            answer = super().result(req)
            for row in answer['nodes']:
                row['node_id'] += '_' + root
            answer['anchor_node_id'] = answer['nodes'][0]['node_id']
            return answer

    engine = PreviewEngine()
    engine.start()
    context = browser.new_context()
    try:
        page = context.new_page()
        page.goto(f'{engine.base}/?transport=http#token={TOKEN}')
        expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
        # Health hydrates the scan book from jobs.list, as it does after the app connects.
        page.evaluate("location.hash = '#/health'")
        wait_until(page, lambda: engine.served.get('jobs.list', 0) > 0)
        page.evaluate("location.hash = '#/room'")
        wait_until(page, lambda: len(engine.calls) >= 4)
        engine.gates[engine.calls[0]].set()
        early = page.get_by_role('region', name='Found so far, the largest first')
        expect(early).to_contain_text('2 files so far')
        expect(page.locator('main p[role=status]', has_text='The largest folders found so far')).to_have_count(1)
        expect(page.get_by_role('region', name='Your plan')).to_have_count(0)
        expect(early.get_by_role('checkbox')).to_have_count(0)
        wait_until(page, lambda: len(engine.calls) >= 5)
        assert len(engine.calls) == 5, 'one completed read opens exactly one additional slot'
        for gate in engine.gates.values():
            gate.set()
        expect(early).to_contain_text('24 files so far')
        assert set(engine.calls) == set(engine.gates), 'all synthetic granted roots get a turn'
        print('PASS Make room bounded first-scan preview: partial result, accessible status, no plan, all 12 roots')
    finally:
        for gate in engine.gates.values():
            gate.set()
        context.close()
        engine.stop()
