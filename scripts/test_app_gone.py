"""If it were gone, in the browser on the mock transport: nothing is called safe before it was compared, a comparison
pauses and goes on, folders come out and go back by keyboard, mouse and touch, and what is only there lies on the floor."""
import re

from playwright.sync_api import Browser, Page, expect

STAGE = 'Folders. Press one to pull it out.'
# How much of the floor, the lowest fifth of the picture above its line of text, is painted.
FLOOR = """() => {
  const c = document.querySelector('.stage canvas'), h = Math.floor(c.height * 0.2), g = c.getContext('2d');
  const all = g.getImageData(0, c.height - h, c.width, h).data;
  let n = 0;
  for (let i = 3; i < all.length; i += 4) if (all[i] > 60) n++;
  return n / (c.width * h);
}"""


def run_gone(browser: Browser, base: str, check) -> None:
    errors: list[str] = []

    def new_page(width: int, height: int, **kw) -> Page:
        p = browser.new_context(viewport={'width': width, 'height': height}, **kw).new_page()
        p.set_default_timeout(8000)
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto(f'{base}/?transport=mock#/gone')
        expect(p.get_by_role('group', name=STAGE)).to_be_visible()
        return p

    def answers(page: Page) -> list[str]:
        """The verdict word of every drawn folder, pulled out alone by keyboard."""
        tiles, said = page.get_by_role('group', name=STAGE).get_by_role('button'), []
        for i in range(tiles.count()):
            tiles.nth(i).focus()
            page.keyboard.press('Enter')
            expect(tiles.nth(i)).to_have_attribute('aria-pressed', 'true')
            said.append(page.locator('.say em').inner_text())
            page.keyboard.press('Enter')
            expect(tiles.nth(i)).to_have_attribute('aria-pressed', 'false')
        return said

    page = new_page(1280, 860, reduced_motion='reduce')
    stage = page.get_by_role('group', name=STAGE)
    tiles = stage.get_by_role('button')
    check(tiles.count() >= 8, f'gone: there are folders to pull out ({tiles.count()})')
    check(page.evaluate(FLOOR) == 0, 'gone: nothing lies on the floor at first')
    before = answers(page)
    tiles.nth(before.index('not known what you would lose')).click()
    expect(stage).to_contain_text('nothing is called safe')
    page.get_by_role('button', name='Put it all back').click()
    check('nothing' not in before, f'gone: before a comparison no folder is called safe ({sorted(set(before))})')
    # at rest: what is certain without opening a file, and a word on every folder
    expect(page.locator('.say h2')).to_have_text(re.compile(r'^(At least \d+|Each) of these \d+ folders holds? files that are only there\.$'))
    expect(page.locator('.stage small')).to_have_count(tiles.count())
    check(page.locator('.stage small.safe').count() == 0, 'gone: before a comparison no folder is labelled safe either')
    panel = page.get_by_role('region', name='What was compared')
    expect(panel).to_contain_text('not compared yet')
    panel.get_by_role('button', name='Compare them').click()
    panel.get_by_role('button', name='Pause').click()
    go_on = panel.get_by_role('button', name='Go on')
    expect(go_on).to_be_visible()
    expect(panel).to_contain_text('not compared yet')
    go_on.click()
    expect(panel).to_contain_text('were compared byte by byte')
    expect(page.locator('.say h2')).to_have_text(re.compile(r'^(Without .+, you would lose nothing|\d+ of these \d+ folders hold nothing that is only there)\.$'))
    expect(page.locator('.stage small')).to_have_count(tiles.count())
    labels = page.locator('.stage small').all_inner_texts()
    after = answers(page)
    check([x == 'nothing lost' for x in labels] == [a == 'nothing' for a in after], f'gone: the word on a folder is its own answer ({labels})')
    check('nothing' in after and any(re.match(r'\d', a) for a in after), f'gone: afterwards one folder is safe and others are not ({after})')

    # one safe folder: nothing falls, and the folder that keeps its files is marked
    tiles.nth(after.index('nothing')).click()
    expect(page.locator('.say em')).to_have_text('nothing')
    expect(stage).to_contain_text('Nothing falls: ')
    check(page.evaluate(FLOOR) == 0, 'gone: a safe folder drops nothing')
    expect(page.locator('.stage .keeps').first).to_be_visible()
    # a second one falls: the sentence and the picture agree
    tiles.nth(next(i for i, a in enumerate(after) if re.match(r'\d', a))).click()
    expect(page.locator('.say em')).to_have_text(re.compile(r'^\d'))
    expect(page.locator('.say h2')).to_contain_text('Without these 2 folders')
    check(page.evaluate(FLOOR) > 0, 'gone: what is only there lies on the floor, at once with reduced motion')
    page.get_by_role('button', name='Pretend everything here is gone').click()
    expect(page.locator('.stage button[aria-pressed="false"]')).to_have_count(0)
    said = page.locator('.say em')
    expect(said).to_have_text(re.compile(r'^\d'))
    number = said.inner_text()

    # which of them came from the web: only when asked, as where they came from, and gone with the next answer
    lost = page.get_by_role('region', name='Only here')
    ask = lost.get_by_role('button', name='Which came from the web?')
    ask.focus()
    page.keyboard.press('Enter')
    expect(lost.get_by_role('status')).to_be_focused()
    expect(lost.get_by_role('status')).to_contain_text(re.compile(r'For [\d,]+ of [\d,]+ files, .+, Windows noted a web address when they were saved\.'))
    expect(lost).to_contain_text('Nobody has checked that they are still there')
    expect(lost).to_contain_text('example.org')
    expect(ask).to_have_count(0)

    # a copy is a note: it changes no number and says that nothing was copied
    page.get_by_role('button', name=re.compile('^Keep a copy: ')).first.click()
    notes = page.get_by_role('region', name='You want a copy of')
    expect(notes).to_contain_text('Loomward copies nothing here')
    check(said.inner_text() == number, 'gone: a noted copy does not change the answer')
    page.locator('.stage button').first.click()
    expect(ask).to_be_visible()
    page.get_by_role('button', name='Put it all back').click()
    expect(page.locator('.stage button[aria-pressed="true"]')).to_have_count(0)
    expect(notes).to_be_visible()
    notes.get_by_role('button', name=re.compile('^Take off')).click()
    expect(notes).to_have_count(0)

    # a whole drive: every folder read on it, and what was not read is said each time
    choice = page.get_by_label('In the picture')
    drive = choice.locator('optgroup[label="All that was read on a drive"] option').first
    choice.select_option(value=drive.get_attribute('value'))
    page.get_by_role('button', name='Pretend the whole drive is gone').click()
    expect(page.locator('.say h2')).to_contain_text('Without what was read on ')
    expect(page.locator('.say .notes')).to_contain_text('what was not read is not in this answer')
    expect(page.locator('.stage button[aria-pressed="false"]')).to_have_count(0)
    page.context.close()

    # the drive goes while the page is open: the page says so and answers nothing; when it is back, it answers by itself
    page = new_page(1280, 860, reduced_motion='reduce')
    drives = "(s) => history.replaceState(null, '', location.pathname + '?transport=mock' + s + location.hash)"
    page.locator('.stage button').first.click()
    expect(page.locator('.say em')).to_be_visible()
    page.evaluate(drives, '&drives=away&answers=1500')
    away = page.get_by_text('cannot be reached. Its drive is not connected')
    expect(away).to_be_visible(timeout=8000)
    check(page.locator('.say em').count() == 0, 'gone: while it looks again, the answer from before the drive went is not shown')
    expect(page.locator('.say h2')).to_contain_text('There is no answer for ')
    page.evaluate(drives, '')
    expect(away).to_have_count(0, timeout=8000)
    expect(page.locator('.say em')).to_be_visible()
    check(True, 'gone: an answer from before the drive went does not stay, and comes again with the drive')
    page.context.close()

    # a folder that takes longer than the time between two looks at the drives still gets its word
    page = browser.new_context(viewport={'width': 1280, 'height': 860}, reduced_motion='reduce').new_page()
    page.on('pageerror', lambda e: errors.append(str(e)))
    page.clock.install()
    page.goto(f'{base}/?transport=mock&answers=6500#/gone')
    expect(page.locator('.stage button').first).to_be_visible()
    for _ in range(15):
        page.clock.run_for(1000)
    check(page.locator('.stage small').count() >= 1, 'gone: looking at the drives does not end an answer that takes long')
    page.context.close()

    # with motion the threads travel and then everything rests
    page = new_page(1280, 860)
    page.get_by_role('button', name='Pretend everything here is gone').click()
    expect(page.locator('.say em')).to_be_visible()
    page.wait_for_timeout(2500)
    check(page.evaluate(FLOOR) > 0, 'gone: with motion they come to lie on the floor too')
    page.evaluate('() => { const ask = requestAnimationFrame; window.asked = 0; window.requestAnimationFrame = (f) => { window.asked++; return ask(f); }; }')
    page.wait_for_timeout(300)
    check(page.evaluate('window.asked') == 0, 'gone: a picture at rest asks for no frame')
    page.context.close()

    for width, height, kw in ((390, 844, {'has_touch': True, 'is_mobile': True}), (320, 256, {})):
        page = new_page(width, height, **kw)
        tile = page.get_by_role('group', name=STAGE).get_by_role('button').first
        tile.tap() if kw else tile.click()
        expect(page.locator('.say em')).to_be_visible()
        check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), f'1.4.10 If it were gone reflows at {width}px')
        least = page.evaluate("Math.min(...[...document.querySelectorAll('.stage button')].flatMap((b) => [b.offsetWidth, b.offsetHeight]))")
        check(least >= 24, f'2.5.8 every folder is a target of 24px or more at {width}px ({least})')
        page.context.close()

    # nobody has chosen a folder yet: an example that says it is one, and the way to the first folder
    for width, height in ((1280, 800), (390, 844)):
        page = browser.new_context(viewport={'width': width, 'height': height}, reduced_motion='reduce').new_page()
        page.set_default_timeout(8000)
        page.on('pageerror', lambda e: errors.append(str(e)))
        page.goto(f'{base}/?transport=mock&folders=none#/today')
        expect(page.get_by_role('heading', name='Is your disk full?')).to_be_visible()
        example = page.get_by_role('figure')
        expect(example).to_contain_text('Made-up example')
        expect(example).to_contain_text('These folders are invented')
        expect(example.get_by_role('status')).to_have_text('Photos 2019 (copy) takes 4.80 GiB. Without it you would lose nothing: every file in it has an equal copy elsewhere.')
        example.get_by_role('button', name=re.compile(r'^Old laptop,')).click()
        expect(example.get_by_role('status')).to_have_text('Old laptop takes 9.13 GiB. Without it you would lose 214 files: they exist only there.')
        expect(page.locator('.picks')).to_have_count(0)
        page.evaluate("location.hash = '#/gone'")
        expect(page.get_by_role('heading', name='If it were gone', level=1)).to_be_focused()
        expect(page.get_by_role('heading', name='What would you lose if a folder were gone?')).to_be_visible()
        expect(page.get_by_role('figure').get_by_role('status')).to_have_text('Without Old laptop, you would lose 214 files.')  # there the example still speaks of loss
        page.evaluate("location.hash = '#/today'")
        expect(page.get_by_role('heading', name='Today', level=1)).to_be_focused()
        expect(page.get_by_role('figure')).to_be_visible()
        check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), f'1.4.10 the first screen reflows at {width}px')
        page.context.close()
    check(not errors, f'gone: no page errors {errors}')
