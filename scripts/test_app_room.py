"""Make room, in the browser on the mock transport: the proposal, ticks by keyboard and mouse, the sums, the drive asked for,
a plan to copy, and a width of 390 px. Every folder is invented."""
import re

from playwright.sync_api import Browser, Page, expect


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
