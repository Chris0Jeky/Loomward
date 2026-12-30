"""docs/58 piece 5 in a browser: the restore page and its question against a scripted engine, never a copier."""
from __future__ import annotations

import json
import time
from pathlib import Path

from playwright.sync_api import Page, expect
from test_app_a11y import dangling_refs, duplicate_names
from test_app_views import FakeEngine, TOKEN, ok

EXAMPLES = Path(__file__).resolve().parents[1] / 'contracts/v3/examples'
example = lambda path: json.loads((EXAMPLES / path).read_text(encoding='utf-8'))
CHECK = example('commands/restore.report.result.json')
NEEDED = example('dtos/restore-check-record-needed.json')['value']
PREVIEW = example('commands/restore.preview.result.json')
RECEIPT = example('dtos/restore-receipt-partly.json')['value']
HOSTILE = '<img src=x>\u202egpj.exe'
FOLDERS = {'nd_lab': ['Album', 'Archives', 'New disk', 'Records']}


class RestoreEngine(FakeEngine):
    """Scripted answers only. `calls` holds every restore and copy command in order."""

    def __init__(self) -> None:
        super().__init__()
        self.calls: list[dict] = []
        self.personal = False
        self.outcome: dict = {}  # what the next finished reading says, over the example
        self.reading = 1  # how many reports still say `reading`
        self.preview: dict = {}
        self.receipt: dict = {}
        self.late = 0  # how many looks at an ended one come before its receipt
        self.start_takes = 0.0  # seconds
        self.crowded = False  # its folders hold too many entries to be listed by name
        self.lost = False  # it no longer knows what was begun
        self.answer = 'partly'
        self.state = 'draft'
        self.last: dict | None = None  # what began before the page was loaded

    def result(self, req):
        command, p = req['command'], req.get('payload') or {}
        if command == 'session.hello':
            return {**super().result(req), 'dataset_class': 'personal' if self.personal else 'synthetic'}
        if command == 'tree.slice':
            return {'nodes': [{'node_id': 'nd_atlas', 'kind': 'atlas', 'name': 'Atlas', 'parent': None},
                              {'node_id': 'nd_lab', 'kind': 'root', 'name': 'Test folders', 'parent': 0}]}
        if command == 'tree.children':
            if self.crowded and p['sort'] != 'size_desc':
                return ('resource_budget', 'this sort needs an index for directories over 10,000 children', 'sort_requires_index')
            page = super().result(req)
            row = page['items'][0]
            names = FOLDERS.get(p['node_id'], [])
            return {**page, 'next_cursor': None, 'budget_hit': False,
                    'items': [{**row, 'node_id': f'nd_{n.lower().replace(" ", "_")}', 'name': n, 'kind': 'dir', 'extension': None} for n in names]}
        if not command.startswith(('restore.', 'copy.')):
            return super().result(req)
        if command == 'restore.last':
            return {'last': self.last}
        self.calls.append(req)
        if command in ('restore.check', 'restore.report', 'restore.stop'):
            empty = {'files_back': 0, 'folders_back': 0, 'bytes_back': '0', 'stays_out': [], 'stays_out_count': 0, 'files_out': 0, 'unrecorded': [], 'unrecorded_count': 0, 'record': None}
            if command == 'restore.stop':
                return {**CHECK, **empty, 'state': 'stopped'}
            if command == 'restore.check':
                self.reading = 1
            if self.reading:
                self.reading -= 1
                return {**CHECK, **empty, 'state': 'reading'}
            return {**CHECK, **self.outcome}
        if command == 'restore.preview':
            seen = {**PREVIEW, 'what': p['what'], **self.preview}
            if p['what'] == 'whole':
                seen = {**seen, 'files_out': 0, 'stays_out_count': 0, 'preview': {**seen['preview'], 'folder_name': 'Album (2)'}, 'name_taken': True}
            return seen
        ids = {'operation_id': PREVIEW['preview']['operation_id'], 'digest': PREVIEW['preview']['digest']}
        if command == 'copy.approve':
            return {**ids, 'approved_at': '2026-12-28T00:00:00Z', 'expires_at': '2099-01-01T00:00:00Z'}
        if self.lost:
            return ('not_found', 'unknown copy operation')
        if command == 'copy.start':
            time.sleep(self.start_takes)
        self.state = {'copy.start': 'copying', 'copy.cancel': 'cancelled'}.get(command, self.state)
        ended = self.state not in ('copying', 'publishing', 'cancelling')
        receipt = ended and self.late <= 0
        self.late -= ended
        whole = {'folder_name': 'Album (2)', 'stayed_out': [], 'stayed_out_count': 0, 'files': 4} if self.answer == 'whole' else {}
        return {**ids, 'state': self.state, 'items_total': 5, 'items_verified': 5 if ended else 2, 'leftover_staging_folders': [], 'unjournaled_items': [],
                'unjournaled_item_count': 0, 'refusal': None, 'staging_folder': None if self.state == 'committed' else '~lw-staging-scripted',
                **({'restored': {**RECEIPT, **self.receipt, 'answer': 'not_there' if self.state == 'cancelled' else self.answer, **whole,
                                  'working_folder': '~lw-staging-scripted' if self.state == 'cancelled' else None}} if receipt else {})}

    def names(self) -> list[str]:
        return [c['command'] for c in self.calls]


def pick(page: Page, what: str, *path: str) -> None:
    group = page.get_by_role('group', name=what, exact=True)
    group.get_by_role('button', name=f': {what}').first.click()
    for name in path:
        group.get_by_role('button', name=f'Open {name}: {what}', exact=True).click()
    group.get_by_role('button', name=f'Use {path[-1]}: {what}', exact=True).click()
    expect(group.locator('strong')).to_have_text(path[-1])


def fits(page: Page, what: str, shots: Path | None, name: str) -> None:
    """At a wide and a narrow window: nothing wider than the page, every name its own; and a picture when asked for."""
    for width in (1280, 390):
        page.set_viewport_size({'width': width, 'height': 900})
        ok(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), f'restore: {what} fits at {width}px')
        wrong = duplicate_names(page) + dangling_refs(page)
        ok(not wrong, f'restore: every control of {what} has its own name at {width}px {wrong or ""}')
        if shots:
            shots.mkdir(parents=True, exist_ok=True)
            page.screenshot(path=str(shots / f'{name}-{width}.png'), full_page=not page.locator('dialog[open]').count())
    page.set_viewport_size({'width': 1360, 'height': 900})


def run_restore(page: Page, base: str, shots: Path | None = None) -> None:
    page.goto(f'{base}/?transport=mock#/restore')
    expect(page.get_by_role('heading', name='Restoring is not open for your files yet')).to_be_visible()
    ok(page.get_by_role('button', name='Check the archive').count() == 0, 'restore: without an engine the page offers nothing to press')

    engine = RestoreEngine()
    engine.start()
    try:
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/restore'")
        check = page.get_by_role('button', name='Check the archive')
        expect(check).to_be_disabled()
        pick(page, 'Archive to bring back', 'Test folders', 'Album')
        expect(check).to_be_disabled()
        pick(page, 'Folder with its record', 'Test folders', 'Records')
        fits(page, 'the first step', shots, 'restore-start')

        # Records that disagree: the owner names one, by an ID and never a path.
        engine.outcome = {**NEEDED}
        check.click()
        found = page.get_by_role('region', name='What the check found')
        expect(found.get_by_role('heading', name='Reading the archive…')).to_be_visible()
        ok(page.get_by_role('region', name='The new folder').count() == 0, 'restore: nothing can be asked for while the archive is read')
        expect(found.get_by_role('heading', name='Which record should Loomward go by?')).to_be_visible()
        fits(page, 'the choice of a record', shots, 'restore-records')
        three = [*CHECK['stays_out'], {'name': HOSTILE, 'why': 'link'}]
        engine.outcome = {'stays_out': three, 'stays_out_count': 3, 'files_out': 3, 'record_named': True}
        engine.preview = {'stays_out_count': 3, 'files_out': 3, 'record_named': True}
        engine.receipt = {'stayed_out': three, 'stayed_out_count': 3}
        with page.expect_request(lambda request: request.method == 'POST'
                                 and request.url == f'{engine.base}/api/v3/call'
                                 and request.post_data_json.get('command') == 'restore.check') as record_check:
            found.get_by_role('button', name='Go by record 2, kept on 14 February 2026').click()
        ok(record_check.value.post_data_json['payload']['record_id'] == NEEDED['record_files'][1]['record_id'], 'restore: the record that was pressed is the one that is sent')

        # What cannot come back is named before anything can be asked for.
        expect(found.get_by_role('heading', name='3 files cannot come back')).to_be_visible()
        expect(found.get_by_role('list', name='What cannot come back')).to_contain_text('2019/IMG_0412.jpg Its content is not what the record says')
        expect(found).to_contain_text('U+202E')
        ok(page.locator('main img').count() == 0, 'restore: a hostile name stays text')
        expect(found).to_contain_text('You chose this record. It was not compared with any other.')
        place = page.get_by_role('region', name='The new folder')
        ok(place.get_by_role('button', name='Bring it all back…').count() == 0, 'restore: a damaged archive offers no whole restore')
        part = place.get_by_role('button', name='Bring back 2 files…')
        expect(part).to_be_disabled()
        engine.crowded = True
        page.get_by_role('group', name='Where it goes', exact=True).get_by_role('button', name='Choose: Where it goes').click()
        page.get_by_role('button', name='Open Test folders: Where it goes').click()
        expect(page.get_by_text('listed by size, the largest first')).to_be_visible()
        expect(page.get_by_role('button', name='Use Test folders: Where it goes')).to_be_enabled()
        page.get_by_role('button', name='Choose: Where it goes').click()
        pick(page, 'Where it goes', 'Test folders', 'New disk')
        engine.crowded = False
        fits(page, 'a damaged archive', shots, 'restore-damaged')

        # Leaving the page is no answer, and the question does not come back by itself.
        part.click()
        expect(page.get_by_role('dialog')).to_be_visible()
        page.evaluate("location.hash = '#/today'")
        expect(page.get_by_role('heading', name='Today', level=1)).to_be_visible()
        page.evaluate("location.hash = '#/restore'")
        expect(part).to_be_enabled()
        ok(page.locator('dialog[open]').count() == 0, 'restore: a question that was left does not open again by itself')

        # The question: Cancel first, Escape is a no, and a no sends nothing.
        part.click()
        question = page.get_by_role('dialog', name='Bring back only what is still good of Album?')
        expect(question).to_be_visible()
        expect(question.get_by_role('button', name='Cancel')).to_be_focused()
        ok(question.get_by_role('button').all_inner_texts() == ['Cancel', 'Bring back 2 files'], 'restore: Cancel comes first in the question')
        for said in ('31 January 2026', 'New disk', 'Album (incomplete)', '2 files in 3 folders', '3 files, listed on the page', 'You chose this record', 'weaker copy', 'may have had another name', 'removed from the working folder'):
            expect(question).to_contain_text(said)
        fits(page, 'the question', shots, 'restore-question')
        page.keyboard.press('Escape')
        expect(question).to_have_count(0)
        expect(page.get_by_role('status').filter(has_text='You chose Cancel')).to_be_visible()
        part.click()
        question.get_by_role('button', name='Cancel').click()
        expect(question).to_have_count(0)
        ok(not [n for n in engine.names() if n.startswith('copy.')], 'restore: neither Cancel nor Escape sends anything')

        # A yes starts exactly that, once.
        part.click()
        engine.start_takes = 1.5
        question.get_by_role('button', name='Bring back 2 files').click()
        running = page.get_by_role('region', name='The restore')
        expect(running.get_by_role('heading', name='Starting…')).to_be_visible()
        expect(running.get_by_role('heading', name='Bringing it back…')).to_be_focused(timeout=8000)
        engine.start_takes = 0.0
        ok(page.get_by_text('No answer yet').count() == 0, 'restore: a start that takes its time is no lost answer')
        expect(part).to_be_disabled()
        ok(page.get_by_text('~lw-staging').count() == 0, 'restore: the working folder is not shown as a result')
        engine.late, engine.state = 1, 'committed'
        expect(running.get_by_role('heading', name='Finishing…')).to_be_visible(timeout=8000)
        expect(running.get_by_role('heading', name='What was still good is back')).to_be_visible(timeout=8000)
        expect(running).to_contain_text('no reason to delete the archive')
        expect(running.get_by_role('list', name='What stayed out')).to_contain_text('2019/IMG_0413.jpg It is no longer in the archive.')
        ok([n for n in engine.names() if n.startswith('copy.') and n != 'copy.status'] == ['copy.approve', 'copy.start'], 'restore: one yes approves and starts once')
        fits(page, 'the receipt', shots, 'restore-partly')

        # A whole one, whose name is taken, and a cancel.
        engine.outcome = {'state': 'all', 'stays_out': [], 'stays_out_count': 0, 'files_out': 0, 'files_back': 4, 'unrecorded': [], 'unrecorded_count': 0}
        engine.answer, engine.state, engine.preview = 'whole', 'draft', {}
        check.click()
        expect(found.get_by_role('heading', name='Everything can come back')).to_be_visible(timeout=8000)
        ok(place.get_by_role('heading', name='Bring back what is still good').count() == 0, 'restore: a whole archive offers no partial restore')
        whole = place.get_by_role('button', name='Bring it all back…')
        whole.click()
        question = page.get_by_role('dialog', name='Bring back all of Album?')
        expect(question).to_contain_text('That name is taken there')
        expect(question).to_contain_text('Album (2)')
        question.get_by_role('button', name='Bring it all back').click()
        running.get_by_role('button', name='Cancel the restore').click()
        expect(running.get_by_role('heading', name='Nothing came back')).to_be_visible()
        expect(running).to_contain_text('It is not your restored folder')
        whole.click()
        question.get_by_role('button', name='Bring it all back').click()
        expect(running.get_by_role('heading', name='Bringing it back…')).to_be_visible()
        engine.state = 'committed'
        expect(running.get_by_role('heading', name='Everything is back')).to_be_visible(timeout=8000)
        fits(page, 'a whole restore', shots, 'restore-whole')

        # The engine lost it: the page says so, claims nothing, and is free again.
        engine.outcome = {}
        check.click()
        expect(part).to_be_enabled(timeout=8000)
        engine.state = 'draft'
        part.click()
        question = page.get_by_role('dialog', name='Bring back only what is still good of Album?')
        question.get_by_role('button', name='Bring back 2 files').click()
        expect(running.get_by_role('heading', name='Bringing it back…')).to_be_visible()
        engine.lost = True
        expect(running.get_by_role('heading', name='What became of it is not known')).to_be_visible(timeout=8000)
        ok('othing was written' not in running.inner_text(), 'restore: a lost restore is not called one that wrote nothing')
        expect(check).to_be_enabled()
        fits(page, 'a lost restore', shots, 'restore-lost')
        begun = engine.names().count('copy.start')
        engine.lost = False

        # A page that is loaded again finds the restore that still runs, follows it to its end and offers nothing meanwhile.
        engine.last = {'operation_id': PREVIEW['preview']['operation_id'], 'digest': PREVIEW['preview']['digest'], 'what': 'whole',
                       'archive_name': HOSTILE, 'destination_name': 'New disk', 'folder_name': 'Album (2)'}
        engine.answer, engine.state, engine.receipt = 'whole', 'copying', {}
        page.goto(f'{engine.base}/?again=1#token={TOKEN}')
        page.evaluate("location.hash = '#/restore'")
        expect(running.get_by_role('heading', name='Bringing it back…')).to_be_visible(timeout=8000)
        expect(running).to_contain_text('began before the page was loaded')
        ok(page.locator('main img').count() == 0 and 'U+202E' in running.inner_text(), 'restore: a hostile name of an earlier restore stays text')
        expect(page.get_by_role('button', name='Choose: Archive to bring back')).to_be_disabled()
        engine.state = 'committed'
        expect(running.get_by_role('heading', name='Everything is back')).to_be_visible(timeout=8000)
        expect(running).to_contain_text('made in New disk')
        expect(running).to_contain_text('Loomward has not looked at the new folder since.')
        expect(running).to_contain_text('Whether you chose this record yourself is not written down.')
        ok([n for n in engine.names() if n == 'copy.start'] == ['copy.start'] * begun, 'restore: loading the page again starts nothing')
        fits(page, 'an earlier restore', shots, 'restore-earlier')

        # The owner's own files: the page offers nothing, whatever the engine might answer.
        engine.personal = True
        before = len(engine.calls)
        page.goto(f'{engine.base}/?personal-restore=1#token={TOKEN}')
        expect(page.get_by_role('status', name='Session status')).to_contain_text('Files shown: yours')
        page.evaluate("location.hash = '#/restore'")
        expect(page.get_by_role('heading', name='Restoring is not open for your files yet')).to_be_visible()
        ok(page.get_by_role('button', name='Check the archive').count() == 0 and len(engine.calls) == before, 'restore: a personal session can press nothing and sends nothing')
        fits(page, 'the closed page', shots, 'restore-closed')
    finally:
        engine.stop(page)
        page.set_viewport_size({'width': 1360, 'height': 900})


if __name__ == '__main__':
    import argparse
    import threading
    import test_app as app
    from playwright.sync_api import sync_playwright

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--screenshots', type=Path)
    parser.add_argument('--browser', choices=('chromium', 'firefox', 'webkit'), default='chromium')
    args = parser.parse_args()
    app.DIST = Path(__file__).resolve().parents[1] / '.loomward/app-e2e'
    app.build_app(app.DIST, development=True)
    server = app.ThreadingHTTPServer(('127.0.0.1', 0), app.Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with sync_playwright() as pw:
            browser = getattr(pw, args.browser).launch(headless=True)
            page = browser.new_page(viewport={'width': 1360, 'height': 900})
            errors: list[str] = []
            page.on('pageerror', lambda error: errors.append(str(error)))
            page.on('console', lambda message: errors.append(message.text) if message.type == 'error' else None)
            run_restore(page, f'http://127.0.0.1:{server.server_port}', args.screenshots)
            ok(not errors, f'restore: no console or page errors: {errors}')
            browser.close()
    finally:
        server.shutdown()
