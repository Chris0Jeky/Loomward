"""The shell's navigation in the browser: one way for every leg to open a view, and the checks of the drawer itself."""
import re

from playwright.sync_api import Browser, Page, expect


def restyle(page: Page, css: str) -> None:
    """Add a rule to the page. A <style> tag would be refused by the served build's style-src 'self'."""
    page.evaluate('(css) => { const s = new CSSStyleSheet(); s.replaceSync(css); document.adoptedStyleSheets = [...document.adoptedStyleSheets, s]; }', css)


def open_view(page: Page, title: str) -> None:
    """Open a view the way a person does: its group's button (unless that drawer is open), then its link."""
    link = page.locator('nav[aria-label="Views"] .drawer a').filter(has_text=re.compile(f'^{re.escape(title)}$'))
    drawer = link.locator('xpath=ancestor::div[contains(@class, "drawer")]').get_attribute('id')
    button = page.locator(f'nav[aria-label="Views"] [aria-controls="{drawer}"]')
    if button.get_attribute('aria-expanded') != 'true':
        button.click()
    link.click()


def current_view(page: Page) -> str:
    return page.locator('nav[aria-label="Views"] a[aria-current="page"]').text_content()


def run_find(new_page, check) -> None:
    """Ctrl K: find a view, or a file, by typing; and the plain keys 1 2 3."""
    page = new_page(1280, 800)
    nav = page.get_by_role('navigation', name='Views')
    field = nav.get_by_role('combobox', name='Go to a view, or find a file')
    said = page.locator('#drawer-find [role="status"]')
    chosen = lambda: page.evaluate("document.getElementById(document.querySelector('#find-q').getAttribute('aria-activedescendant'))?.textContent.trim() ?? ''")
    lit = lambda: page.locator('nav .group-btn.lit').evaluate_all('(b) => b.map((x) => x.dataset.group).join(" ")')

    start = page.get_by_role('link', name='Files over 4 GiB', exact=True)
    start.focus()
    page.keyboard.press('Control+k')
    expect(field).to_be_focused()
    expect(nav.get_by_role('option')).to_have_count(22)
    page.keyboard.type('re')
    check(chosen() == 'Reclaim', f'find: the best match is chosen ({chosen()})')
    check(lit() == 'workspace decisions', f'find: only the groups that hold a match light up ({lit()})')
    page.keyboard.type('c')
    expect(said).to_contain_text('Enter opens Reclaim.')
    check(page.locator('#find-reclaim mark').text_content() == 'Rec', 'find: the letters that match are lit')
    expect(nav.get_by_role('option', name='Tiers', exact=True)).to_be_disabled()
    page.keyboard.press('Escape')
    expect(start).to_be_focused()
    check(True, 'find: Escape goes back to where Ctrl K was pressed')
    page.keyboard.press('Control+k')
    expect(field).to_have_value('')
    page.keyboard.type('review')
    page.keyboard.press('Enter')
    expect(page.get_by_role('heading', name='Learning review', level=1)).to_be_focused()
    check(nav.get_by_role('option').count() == 0, 'find: Enter opens the view and the drawer closes')
    page.keyboard.press('Control+k')
    page.keyboard.type('review')
    page.keyboard.press('Enter')
    expect(page.get_by_role('heading', name='Learning review', level=1)).to_be_focused()
    check(True, 'find: the view already on show takes the focus back')
    page.keyboard.press('Control+k')
    page.keyboard.type('holiday & plan')
    expect(said).to_contain_text('No view matches. Enter searches your files.')
    page.keyboard.press('Enter')
    expect(page.get_by_placeholder('Search names')).to_have_value('holiday & plan')
    check(True, 'find: what no view answers becomes a search of the granted folders')

    # Ctrl K on a link of a group's drawer: Escape goes back to that link; a click on a dimmed row leaves the field its focus
    nav.get_by_role('button', name='Decisions', exact=True).focus()
    page.keyboard.press('ArrowRight')
    page.keyboard.press('End')
    page.keyboard.press('Control+k')
    page.keyboard.type('rec')
    page.locator('#find-tiers').click(force=True)
    expect(field).to_be_focused()
    page.keyboard.press('Escape')
    expect(nav.get_by_role('link', name='Learning review', exact=True)).to_be_focused()
    check(True, 'find: Escape reopens the drawer Ctrl K was pressed in, on the same link')
    page.keyboard.press('Control+k')
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('ArrowUp')
    page.keyboard.press('ArrowRight')
    expect(nav.get_by_role('list', name='System', exact=True)).to_be_visible()
    page.keyboard.press('Escape')
    expect(nav.get_by_role('button', name='System', exact=True)).to_be_focused()
    check(nav.get_by_role('link').count() == 0, 'find: once another group is opened, Escape belongs to that group')

    # 1 2 3 open a group; not while someone types, and not once they are turned off (2.1.4)
    page.get_by_placeholder('Search names').press('1')
    expect(nav.get_by_role('link')).to_have_count(0)
    page.get_by_role('heading', name='Explorer', level=1).focus()
    page.keyboard.press('3')
    expect(nav.get_by_role('link', name='Observatory', exact=True)).to_be_focused()
    page.keyboard.press('2')
    expect(nav.get_by_role('list', name='Decisions', exact=True)).to_be_visible()
    page.keyboard.press('Escape')
    page.keyboard.press('Control+k')
    nav.get_by_role('checkbox', name='Single keys').uncheck()
    page.keyboard.press('Escape')
    page.reload()
    expect(page.get_by_role('heading', name='Explorer', level=1)).to_be_visible()
    page.keyboard.press('1')
    page.wait_for_timeout(200)
    check(nav.get_by_role('link').count() == 0, '2.1.4 plain-key shortcuts can be turned off, and stay off')
    page.keyboard.press('Control+k')
    expect(field).to_be_focused()
    page.context.close()

    # 400% zoom and a short window: the field stays on screen while the arrows and the file search scroll the rows
    for width, height in ((320, 256), (1280, 400)):
        page = new_page(width, height)
        page.keyboard.press('Control+k')
        restyle(page, '.said { font-size: 1.3rem !important }')  # a status line that wraps leaves less room
        for text, key in (('', 'ArrowUp'), ('zzz', ''), ('up', ''), ('e', 'ArrowDown'), ('e', 'ArrowUp')):
            page.locator('#find-q').fill(text)
            if key:
                page.keyboard.press(key)
            page.wait_for_timeout(150)
            seen = page.evaluate('''() => { const r = (q) => document.querySelector(q)?.getBoundingClientRect(), f = r('#drawer-find .ask'), o = r('[role="option"][aria-selected="true"]');
                return !!o && f.top >= 0 && f.bottom <= innerHeight && o.top >= f.bottom - 1 && o.bottom <= innerHeight + 1; }''')
            check(seen, f'2.4.11 find at {width}x{height}: the field and the chosen row are both on screen ({text or key})')
        page.context.close()


def observe_overview(page: Page) -> None:
    """Remember evidence on the native transition that produced it, even if the driver reads it later."""
    page.evaluate("""() => {
        const runs = window.overviewRuns = [];
        const handles = window.overviewHandles = [];
        const start = document.startViewTransition.bind(document);
        document.startViewTransition = (...args) => {
            const previous = runs.at(-1);
            const obs = { interrupted: !!previous && !previous.finished, finished: false, stage: null };
            const run = start(...args);
            runs.push(obs);
            handles.push(run);
            run.ready.then(() => {
                const stage = document.getAnimations().filter(
                    a => a.effect?.pseudoElement === '::view-transition-group(stage)');
                obs.stage = stage.length;
                obs.open = document.querySelector('dialog[aria-labelledby="all-views"]').open;
                obs.durationMs = Math.max(0, ...stage.map(a => a.effect.getComputedTiming().duration));
                obs.endMs = Math.max(0, ...stage.map(a => a.effect.getComputedTiming().endTime));
            }, () => { obs.skipped = true; });
            run.finished.then(() => { obs.finished = true; }, () => { obs.failed = true; });
            return run;
        };
    }""")


def overview_settled(page: Page) -> None:
    # Chromium may not have taken its first snapshot when the DOM focus changes. A bounded
    # driver watchdog is not an animation-duration budget; endMs above measures the latter.
    page.evaluate("""async () => {
        let timer;
        try {
            await Promise.race([Promise.all(window.overviewHandles.map(h => h.finished)), new Promise((_, fail) => {
                timer = setTimeout(() => fail(new Error('overview transitions did not settle')), 8000);
            })]);
        } finally { clearTimeout(timer); }
    }""")


def interrupted_return(page: Page, wall, tile: str, motion: str, check) -> None:
    """Escape cancels an in-flight opening. An earlier opening must not stand in for the return."""
    initial = page.evaluate('window.overviewRuns.length')
    page.keyboard.press('m')
    expect(wall.get_by_role('link', name=tile, exact=True)).to_be_focused()
    before = page.evaluate('window.overviewRuns.length')
    page.keyboard.press('Escape')
    expect(wall).to_have_count(0)  # don't infer success from no animation before the key was handled
    overview_settled(page)
    runs = page.evaluate('i => window.overviewRuns.slice(i)', before)
    good_return = (before == initial + 1 and len(runs) == 1 and runs[0].get('interrupted') and runs[0].get('open') is False
                   and (runs[0].get('stage') or 0) > 0 and runs[0]['durationMs'] >= 120 and runs[0]['endMs'] <= 700)
    check(good_return if motion == 'no-preference' else before == initial and not runs,
          f'overview ({motion}): interrupted return has its own stage; return transitions: {runs}')


def run_overview(new_page, check) -> None:
    """All views at once: M or the wordmark, arrows between the tiles, and the way back."""
    for motion in ('no-preference', 'reduce'):
        page = new_page(1280, 800, reduced_motion=motion)
        observe_overview(page)
        wall = page.get_by_role('dialog', name='All views')
        start = page.get_by_role('link', name='Files over 4 GiB', exact=True)
        start.focus()
        page.keyboard.press('m')
        expect(wall.get_by_role('link')).to_have_count(22)
        expect(wall.get_by_role('link', name='Today', exact=True)).to_be_focused()
        expect(wall.get_by_role('link', name='Today', exact=True)).to_have_attribute('aria-current', 'page')
        page.keyboard.press('Escape')
        expect(wall).to_have_count(0)
        expect(start).to_be_focused()
        page.keyboard.press('m')
        expect(wall.get_by_role('link', name='Today', exact=True)).to_be_focused()
        page.keyboard.press('ArrowDown')
        expect(wall.get_by_role('link', name='Make room', exact=True)).to_be_focused()
        page.keyboard.press('ArrowRight')
        page.keyboard.press('ArrowRight')
        page.keyboard.press('ArrowRight')
        page.keyboard.press('Enter')
        expect(page.get_by_role('heading', name='Duplicates', level=1)).to_be_focused()
        expect(wall).to_have_count(0)
        overview_settled(page)
        check(page.evaluate("document.querySelectorAll('[style*=view-transition-name]').length") == 0, f'overview ({motion}): nothing is left marked for a movement')
        check(page.evaluate('window.overviewRuns.every(r => (r.endMs ?? 0) <= 700)'),
              f'overview ({motion}): stage movements fit the 700 ms envelope')
        moves = page.evaluate('window.overviewRuns.length')
        check(moves == (4 if motion == 'no-preference' else 0), f'overview ({motion}): {moves} movements for four steps')
        # the view already on show, by mouse; and M again is the way back
        page.get_by_role('button', name='Loomward, all views').click()
        wall.get_by_role('link', name='Duplicates', exact=True).click()
        expect(page.get_by_role('heading', name='Duplicates', level=1)).to_be_focused()
        page.keyboard.press('m')
        expect(wall).to_have_count(1)
        page.keyboard.press('m')
        expect(wall).to_have_count(0)
        # two presses in a row, faster than the movement
        page.keyboard.press('m')
        page.keyboard.press('Escape')
        page.wait_for_timeout(900)
        check(wall.count() == 0, f'overview ({motion}): Escape right after M is not lost')
        interrupted_return(page, wall, 'Duplicates', motion, check)
        # Escape right after M on a link of a drawer takes the opening back, not only the drawer
        page.keyboard.press('2')
        page.keyboard.press('m')
        page.keyboard.press('Escape')
        page.wait_for_timeout(700)
        if wall.count():  # without motion the dialog was already there, and Escape closed it
            check(False, f'overview ({motion}): Escape right after M on a drawer link is lost')
        expect(page.get_by_role('navigation', name='Views').get_by_role('link')).to_have_count(0)
        # from a link of a drawer, which closes behind the dialog, Escape goes to the drawer's button
        page.keyboard.press('2')
        page.keyboard.press('m')
        expect(wall).to_have_count(1)
        page.wait_for_timeout(700)
        page.keyboard.press('Escape')
        expect(page.get_by_role('navigation', name='Views').get_by_role('button', name='Decisions', exact=True)).to_be_focused()
        page.wait_for_timeout(700)
        page.keyboard.press('m')
        expect(wall.get_by_role('link', name='Duplicates', exact=True)).to_be_focused()
        page.keyboard.press('ArrowRight')
        page.keyboard.press('Enter')
        page.keyboard.press('Enter')
        expect(page.get_by_role('heading', name='Developer clutter', level=1)).to_be_focused()
        expect(wall).to_have_count(0)
        page.context.close()
    for width, height, kw in ((390, 844, {'has_touch': True, 'is_mobile': True}), (320, 256, {})):
        page = new_page(width, height, **kw)
        page.get_by_role('button', name='Loomward, all views').click()
        wall = page.get_by_role('dialog', name='All views')
        expect(wall.get_by_role('link', name='Today', exact=True)).to_be_focused()
        check(wall.evaluate('(d) => d.scrollWidth <= d.clientWidth'), f'1.4.10 all views reflow at {width}px')
        page.keyboard.press('End')
        last = wall.get_by_role('link', name='Updates', exact=True)
        expect(last).to_be_focused()
        page.wait_for_timeout(300)
        check(last.evaluate('(a) => { const r = a.getBoundingClientRect(); return r.top >= 0 && r.bottom <= innerHeight; }'), f'2.4.7 the last tile is on screen when it has the focus at {width}px')
        last.tap() if kw else last.click()
        expect(page.get_by_role('heading', name='Updates', level=1)).to_be_focused()
        page.context.close()


def run_sway(new_page, check) -> None:
    """What hangs by a thread swings once when it is touched, and not at all with reduced motion."""
    for motion, swings in (('no-preference', True), ('reduce', False)):
        page = new_page(1280, 800, reduced_motion=motion)
        sways = "(el) => el.getAnimations({ subtree: true }).some((a) => a.animationName === 'sway')"
        nav = page.get_by_role('navigation', name='Views')
        icon = nav.get_by_role('button', name='System', exact=True)
        icon.hover()
        check(icon.evaluate(sways) == swings, f'sway ({motion}): the icon swings under the mouse')
        page.wait_for_timeout(1400)
        check(not icon.evaluate(sways), f'sway ({motion}): it rests again while the mouse stays')
        # the keyboard touches them too, and so are the tiles of all views
        page.mouse.move(700, 790)
        nav.get_by_role('button', name='Workspace', exact=True).focus()
        page.keyboard.press('Tab')
        check(nav.get_by_role('button', name='Decisions', exact=True).evaluate(sways) == swings, f'sway ({motion}): the icon swings when the keyboard reaches it: {swings}')
        page.keyboard.press('m')
        wall = page.get_by_role('dialog', name='All views')
        backups = wall.get_by_role('link', name='Backups', exact=True)
        expect(backups).to_be_visible()
        page.wait_for_timeout(700)
        tiers = wall.get_by_role('listitem').filter(has=page.get_by_role('link', name='Tiers', exact=True))
        tiers.hover()
        check(tiers.evaluate(sways) == swings, f'sway ({motion}): a tile swings under the mouse: {swings}')
        # held, it stops where it is: the point under the mouse stays the tile's until it is let go
        page.mouse.down()
        # the browser stops an animation at its next frame, so the first reading waits for that
        held = tiers.evaluate('async (el) => { await Promise.all(el.getAnimations().map((a) => a.ready)); return getComputedStyle(el).rotate; }')
        page.wait_for_timeout(200)
        check(tiers.evaluate('(el) => getComputedStyle(el).rotate') == held, f'press ({motion}): a held tile keeps still ({held})')
        page.mouse.move(2, 2)
        page.mouse.up()
        backups.focus()
        page.keyboard.press('ArrowLeft')
        check(page.evaluate("(() => { const el = document.activeElement.closest('li'); return el.getAnimations().some((a) => a.animationName === 'sway'); })()") == swings, f'sway ({motion}): a tile swings when the keyboard reaches it: {swings}')
        page.context.close()
    # a tile that swings is still where the arrow keys expect it
    page = new_page(2560, 1000)
    page.keyboard.press('m')
    wall = page.get_by_role('dialog', name='All views')
    expect(wall.get_by_role('link', name='Today', exact=True)).to_be_focused()
    page.wait_for_timeout(700)
    up = []
    for _ in range(2):
        wall.get_by_role('link', name='Backups', exact=True).focus()
        page.keyboard.press('ArrowUp')
        up.append(page.evaluate('document.activeElement.textContent.trim()'))
        page.evaluate("document.activeElement.closest('li').previousElementSibling.style.rotate = '1deg'")  # its lower corner now reaches further down
    check(up[0] == up[1] != 'Backups', f'sway: Up goes to the same tile while its neighbour swings ({up})')
    # a press at the very edge still counts when it is let go, for the button gives way without shrinking
    back = wall.get_by_role('button', name='Back', exact=True)
    back.hover(position={'x': 1, 'y': back.bounding_box()['height'] / 2})  # waits until the button stands still and is on top
    stands = back.bounding_box()
    page.mouse.down()
    expect(back).not_to_have_css('box-shadow', 'none')
    page.wait_for_timeout(300)
    check(back.bounding_box() == stands, 'press: the held button is as large as before')
    page.mouse.up()
    expect(wall).to_have_count(0)
    check(True, 'press: let go at the edge, the button still acts')
    page.context.close()


def run_nav(browser: Browser, base: str, check) -> None:
    """Spine and drawer: mouse, keyboard, touch, phone, high zoom."""
    errors: list[str] = []

    def new_page(width: int, height: int, **kw) -> Page:
        p = browser.new_context(viewport={'width': width, 'height': height}, **kw).new_page()
        p.set_default_timeout(8000)
        p.on('pageerror', lambda e: errors.append(str(e)))
        p.goto(f'{base}/?transport=mock#/today')
        expect(p.get_by_role('heading', name='Today', level=1)).to_be_visible()
        return p

    focused = lambda p: p.evaluate('document.activeElement.textContent.trim()')
    page = new_page(1280, 800)
    nav = page.get_by_role('navigation', name='Views')
    workspace, decisions, system = (nav.get_by_role('button', name=n, exact=True) for n in ('Workspace', 'Decisions', 'System'))
    expect(workspace).to_have_attribute('aria-current', 'true')
    check(nav.get_by_role('link').count() == 0, 'navigation: with no drawer open its links are out of the tab order and the accessibility tree')

    # a click opens, a second click closes, a click elsewhere closes
    decisions.click()
    expect(nav.get_by_role('list', name='Decisions', exact=True).get_by_role('link')).to_have_count(7)
    expect(decisions).to_have_attribute('aria-expanded', 'true')
    expect(nav.get_by_role('link', name='Reclaim', exact=True)).to_have_accessible_description('Space on one volume, by possible next step')
    system.click()
    expect(nav.get_by_role('link')).to_have_count(8)
    system.click()
    expect(nav.get_by_role('link')).to_have_count(0)
    decisions.click()
    page.mouse.click(1100, 600)
    expect(nav.get_by_role('link')).to_have_count(0)
    check(True, 'navigation: one drawer at a time; the same button, or a click outside, closes it')

    # a mouse at rest opens it too, and leaving closes it; Escape closes it wherever the focus is (1.4.13)
    system.hover()
    expect(nav.get_by_role('link')).to_have_count(8)
    page.mouse.move(1100, 600)
    expect(nav.get_by_role('link')).to_have_count(0)
    system.hover()
    expect(nav.get_by_role('link')).to_have_count(8)
    page.keyboard.press('Escape')
    expect(nav.get_by_role('link')).to_have_count(0)
    check(True, '1.4.13 navigation: a drawer opened by hover closes on leaving and on Escape')
    page.mouse.move(1100, 600)

    # a drawer that closes is gone at once: it is not seen, clicked or focused for a moment longer (it used to be, for 220 ms)
    system.click()
    decisions.click()
    check(page.evaluate("[...document.querySelectorAll('.drawer')].filter((d) => !d.inert).map((d) => d.id).join()") == 'drawer-decisions', 'navigation: only the open drawer can be reached')
    check(page.evaluate("[...document.querySelectorAll('.drawer')].filter((d) => getComputedStyle(d).visibility === 'visible').map((d) => d.id).join()") == 'drawer-decisions', 'navigation: only the open drawer is seen, so a click cannot land under a fading one')
    row = nav.get_by_role('link', name='Duplicates', exact=True).bounding_box()
    hit = page.evaluate('([x, y]) => document.elementFromPoint(x, y).closest(".drawer")?.id', [row['x'] + 20, row['y'] + 8])
    check(hit == 'drawer-decisions', f'navigation: a click during the change of drawers lands in the new one ({hit})')
    page.keyboard.press('Escape')
    page.keyboard.press('Tab')
    check(not page.evaluate('!!document.activeElement.closest(".drawer")'), 'navigation: Tab right after Escape does not enter the closing drawer')
    # a mouse coming to rest does not take the drawer from under the keyboard
    decisions.focus()
    page.keyboard.press('ArrowRight')
    system.hover()
    page.wait_for_timeout(400)
    page.mouse.move(1100, 600)
    page.wait_for_timeout(600)
    expect(nav.get_by_role('link', name='Make room', exact=True)).to_be_focused()
    page.keyboard.press('Escape')
    # and one the mouse opened stays when the focus goes in, even if the mouse has already left
    page.mouse.move(1100, 600)
    system.hover()
    expect(nav.get_by_role('link')).to_have_count(8)
    page.mouse.move(1100, 600)
    nav.get_by_role('link', name='Alerts', exact=True).focus()
    page.wait_for_timeout(600)
    expect(nav.get_by_role('link', name='Alerts', exact=True)).to_be_focused()
    page.keyboard.press('Escape')
    # the skip link is not under the navigation
    page.locator('.skip').focus()
    check(page.evaluate("(() => { const r = document.querySelector('.skip').getBoundingClientRect(); return document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2).className.includes('skip'); })()"), '2.4.11 the skip link is on top when it has the focus')

    # keyboard: arrows between groups, into the drawer and back; Escape returns to the button; Enter opens the view
    workspace.focus()
    page.keyboard.press('ArrowDown')
    expect(decisions).to_be_focused()
    page.keyboard.press('ArrowRight')
    expect(nav.get_by_role('link', name='Make room', exact=True)).to_be_focused()
    page.keyboard.press('ArrowUp')
    expect(nav.get_by_role('link', name='Learning review', exact=True)).to_be_focused()
    page.keyboard.press('Escape')
    expect(decisions).to_be_focused()
    page.keyboard.press('Enter')
    page.keyboard.press('Tab')
    check(focused(page) == 'Make room', f'2.4.3 navigation: Tab from an open group goes into its drawer ({focused(page)})')
    page.keyboard.press('End')
    page.keyboard.press('Tab')
    expect(system).to_be_focused()
    page.keyboard.press('Enter')
    expect(nav.get_by_role('link')).to_have_count(8)
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Shift+Tab')
    expect(nav.get_by_role('link')).to_have_count(0)
    check(not page.evaluate('document.activeElement.closest(".rail")'), f'2.4.11 navigation: the drawer closes when the focus leaves it ({focused(page)})')
    decisions.focus()
    page.keyboard.press('ArrowRight')
    page.keyboard.press('End')
    page.keyboard.press('Enter')
    expect(page.get_by_role('heading', name='Learning review', level=1)).to_be_focused()
    expect(nav.get_by_role('link')).to_have_count(0)
    expect(decisions).to_have_attribute('aria-current', 'true')
    check(True, '2.1.1 navigation: a view can be opened with the keyboard alone, and the drawer closes behind it')
    # the view already on show: no route change, so the shell itself puts the focus back in the page
    open_view(page, 'Learning review')
    expect(page.get_by_role('heading', name='Learning review', level=1)).to_be_focused()
    expect(nav.get_by_role('link')).to_have_count(0)
    page.context.close()

    # touch on a phone: the bar is at the bottom and leaves the page's last control reachable
    page = new_page(390, 844, has_touch=True, is_mobile=True)
    nav = page.get_by_role('navigation', name='Views')
    nav.get_by_role('button', name='System', exact=True).tap()
    box = nav.get_by_role('link', name='Updates', exact=True).bounding_box()
    bar = nav.get_by_role('button', name='System', exact=True).bounding_box()
    check(box['y'] + box['height'] <= bar['y'], f'navigation: on a phone the sheet ends above the bar ({box["y"] + box["height"]:.0f} <= {bar["y"]:.0f})')
    nav.get_by_role('link', name='Updates', exact=True).tap()
    expect(page.get_by_role('heading', name='Updates', level=1)).to_be_focused()
    check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), '1.4.10 the shell does not scroll sideways on a phone')
    page.evaluate('window.scrollTo(0, document.body.scrollHeight)')
    gap = page.evaluate("document.querySelector('.rail').getBoundingClientRect().top - document.querySelector('footer').getBoundingClientRect().bottom")
    check(gap >= -1, f'2.4.11 on a phone the end of the page clears the bar ({gap:.0f}px)')
    # find with a finger: its own button, and the field has the focus at once
    nav.get_by_role('button', name='Find', exact=True).tap()
    field = nav.get_by_role('combobox', name='Go to a view, or find a file')
    expect(field).to_be_focused()
    field.fill('backup')
    nav.get_by_role('option', name='Backups', exact=True).tap()
    expect(page.get_by_role('heading', name='Backups', level=1)).to_be_focused()
    page.context.close()

    # 400% zoom: the bar is part of the page, and its drawer opens in line instead of over the content
    page = new_page(320, 256)
    nav = page.get_by_role('navigation', name='Views')
    nav.get_by_role('button', name='Decisions', exact=True).click()
    expect(nav.get_by_role('link', name='Reclaim', exact=True)).to_be_visible()
    check(page.evaluate("getComputedStyle(document.querySelector('.drawer.open')).position") == 'relative', '1.4.10 at 400% zoom the drawer opens in the page')
    open_view(page, 'Reclaim')
    expect(page.get_by_role('heading', name='Reclaim', level=1)).to_be_focused()
    expect(page.get_by_role('heading', name='Reclaim', level=1)).to_be_in_viewport()
    check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), '1.4.10 the shell reflows at 320 px')
    # choosing the view already on show: the drawer closes first, so its heading ends up on screen
    nav.get_by_role('button', name='Decisions', exact=True).click()
    nav.get_by_role('link', name='Reclaim', exact=True).click()
    expect(page.get_by_role('heading', name='Reclaim', level=1)).to_be_focused()
    expect(page.get_by_role('heading', name='Reclaim', level=1)).to_be_in_viewport()
    page.context.close()

    # a short phone: every link a key reaches in a drawer is above the bar
    page = new_page(390, 520)
    nav = page.get_by_role('navigation', name='Views')
    low = []
    for name in ('Workspace', 'Decisions', 'System'):
        nav.get_by_role('button', name=name, exact=True).focus()
        page.keyboard.press('ArrowRight')
        page.keyboard.press('Home')
        page.wait_for_timeout(500)
        for _ in range(nav.get_by_role('link').count()):
            low.append(page.evaluate("document.querySelector('.group-btn').getBoundingClientRect().top - document.activeElement.getBoundingClientRect().bottom"))
            page.keyboard.press('ArrowDown')
        page.keyboard.press('Escape')
    check(len(low) == 22 and min(low) >= 0, f'2.4.11 on a short phone no drawer link takes the focus under the bar ({len(low)} links, least {min(low):.0f}px above)')
    page.context.close()

    # reduced motion: the drawer is there at once
    page = new_page(1280, 800, reduced_motion='reduce')
    page.get_by_role('navigation', name='Views').get_by_role('button', name='System', exact=True).click()
    check(page.evaluate("getComputedStyle(document.querySelector('.drawer.open')).transitionProperty") == 'none' and page.evaluate("getComputedStyle(document.querySelector('.drawer.open')).opacity") == '1', 'reduced motion: the drawer does not slide or fade')
    page.context.close()
    # a window made narrow puts the bar under a mouse that lies still: nothing may open over the page until the mouse itself moves
    page = new_page(1280, 844)
    nav = page.get_by_role('navigation', name='Views')
    page.mouse.move(150, 800)
    page.set_viewport_size({'width': 390, 'height': 844})
    page.wait_for_timeout(700)
    under = page.evaluate("document.elementFromPoint(150, 800).closest('.group-btn')?.dataset.group ?? null")
    check(under is not None, f'the bar came under the still mouse ({under})')
    check(nav.get_by_role('link').count() == 0, 'a mouse that lies still opens no drawer')
    page.mouse.move(154, 803)
    page.mouse.move(156, 804)
    expect(nav.locator(f'[data-group="{under}"]')).to_have_attribute('aria-expanded', 'true')
    check(True, 'the same mouse, once moved, opens the drawer it is on')
    page.context.close()
    run_find(new_page, check)
    run_overview(new_page, check)
    run_sway(new_page, check)
    check(not errors, f'navigation: no page errors {errors[:2]}')
