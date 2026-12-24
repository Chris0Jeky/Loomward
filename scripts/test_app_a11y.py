"""WCAG 2.2 AA checks for the Svelte app in app/ (lane L18, issue #157, follow-ups of #156).

Run with `py -3 scripts/test_app.py --a11y` after `npm.cmd --prefix app run build`. Everything runs on the
mock transport against the built app/dist; each check names the success criterion it pins. It measures what
a script can measure (names, focus, geometry, contrast, forced-colours styles). What a screen reader
actually says is NOT proven here: that needs NVDA or Narrator (see the list in the issue).
"""
from __future__ import annotations

import re
from pathlib import Path

from playwright.sync_api import Browser, Page, expect
from test_app_nav import open_view
from test_app_views import TOKEN, FakeEngine, wait_until

ROOT = Path(__file__).resolve().parents[1]
TOKENS = ROOT / 'app' / 'src' / 'styles' / 'tokens.css'
INTERACTIVE = 'button|link|checkbox|radio|combobox|textbox|searchbox|spinbutton|tab|switch|slider|menuitem'


# --- contrast ---------------------------------------------------------------------------------------------

def _lin(c: float) -> float:
    c /= 255
    return c / 12.92 if c <= 0.03928 else ((c + 0.055) / 1.055) ** 2.4


def _lum(rgb: tuple[int, int, int]) -> float:
    r, g, b = rgb
    return 0.2126 * _lin(r) + 0.7152 * _lin(g) + 0.0722 * _lin(b)


def ratio(a: tuple[int, int, int], b: tuple[int, int, int]) -> float:
    la, lb = sorted((_lum(a), _lum(b)), reverse=True)
    return (la + 0.05) / (lb + 0.05)


def hex_rgb(h: str) -> tuple[int, int, int]:
    h = h.lstrip('#')
    return int(h[0:2], 16), int(h[2:4], 16), int(h[4:6], 16)


def css_rgb(s: str) -> tuple[int, int, int]:
    m = re.match(r'rgba?\((\d+),\s*(\d+),\s*(\d+)', s)
    assert m, f'not a colour: {s}'
    return int(m[1]), int(m[2]), int(m[3])


def tokens() -> dict[str, dict[str, str]]:
    src = TOKENS.read_text(encoding='utf-8')
    blocks = {
        'woven-atlas': re.search(r":root,\s*:root\[data-theme='woven-atlas'\] \{(.*?)\n\}", src, re.S),
        'observatory': re.search(r":root\[data-theme='observatory'\] \{(.*?)\n\}", src, re.S),
    }
    return {t: dict(re.findall(r'--([\w-]+):\s*(#[0-9a-fA-F]{6})', m[1])) for t, m in blocks.items() if m}


# --- helpers ------------------------------------------------------------------------------------------------

def goto(page: Page, base: str, view: str, heading: str) -> None:
    page.goto(f'{base}/?transport=mock#/{view}')
    expect(page.get_by_role('heading', name=heading, level=1)).to_be_visible()


def active(page: Page) -> str:
    return page.evaluate("(() => { const a = document.activeElement; return a ? `${a.tagName}|${(a.textContent || '').trim().slice(0, 60)}` : ''; })()")


def visible_labels(page: Page, selector: str) -> list[dict]:
    return page.locator(selector).evaluate_all("""elements => elements.map(el => ({
      name: el.id || el.getAttribute('placeholder') || el.tagName,
      ok: [...(el.labels || [])].some(label => {
        const texts = document.createTreeWalker(label, NodeFilter.SHOW_TEXT);
        for (let text = texts.nextNode(); text; text = texts.nextNode()) {
          const parent = text.parentElement;
          if (!text.textContent.trim() || parent.closest('input,select,textarea,button,.sr-only')) continue;
          if (!parent.checkVisibility({checkOpacity: true, checkVisibilityCSS: true})) continue;
          const range = document.createRange();
          range.selectNodeContents(text);
          if ([...range.getClientRects()].some(r => r.width > 0 && r.height > 0)) return true;
        }
        return false;
      })
    }))""")


CONTEXTS = {'navigation', 'group', 'radiogroup', 'region', 'complementary', 'form', 'dialog', 'banner', 'contentinfo'}


def duplicate_names(page: Page) -> list[str]:
    """Interactive controls that share a role and an accessible name inside the same landmark or group (2.4.6, 4.1.2).

    Rows, list items and table cells do not count as context: the Inspect button of every row has to be told apart
    by its own name. Built from the accessibility tree (aria_snapshot), the nesting from its indentation."""
    seen: dict[tuple, int] = {}
    stack: list[tuple[int, str, str]] = []
    for line in page.locator('body').aria_snapshot().splitlines():
        m = re.match(r'^(\s*)- (\w+)(?:\s+"((?:[^"\\]|\\.)*)")?', line)
        if not m:
            continue
        indent, role, name = len(m[1]), m[2], m[3] or ''
        while stack and stack[-1][0] >= indent:
            stack.pop()
        if re.fullmatch(INTERACTIVE, role) and name:
            ctx = tuple((r, n) for _, r, n in stack if r in CONTEXTS)
            seen[(ctx, role, name)] = seen.get((ctx, role, name), 0) + 1
        stack.append((indent, role, name))
    return [f'{r} "{n}" x{c} in {[x[1] or x[0] for x in ctx]}' for (ctx, r, n), c in seen.items() if c > 1]


def dangling_refs(page: Page) -> list[str]:
    return page.evaluate("""() => [...document.querySelectorAll('[aria-labelledby],[aria-describedby],[aria-controls]')].flatMap((el) =>
      ['aria-labelledby', 'aria-describedby', 'aria-controls'].flatMap((a) => (el.getAttribute(a) || '').split(/\\s+/).filter(Boolean)
        .filter((id) => !document.getElementById(id)).map((id) => `${el.tagName}[${a}=${id}]`)))""")


def tab_to(page: Page, selector: str, limit: int = 60) -> bool:
    for _ in range(limit):
        page.keyboard.press('Tab')
        if page.evaluate('(s) => document.activeElement && document.activeElement.matches(s)', selector):
            return True
    return False


def covered_controls(page: Page) -> list[str]:
    """Focus each control from near the top edge and again from under the bottom edge; compare its box with the pinned chrome."""
    return page.evaluate("""() => {
      const pinned = [...document.querySelectorAll('.masthead, .rail')].filter((e) => ['fixed', 'sticky'].includes(getComputedStyle(e).position)), out = [];
      const reach = 'main button:not(:disabled), main input:not(:disabled), main select:not(:disabled), main a[href], main summary, main canvas[tabindex], .masthead button, .rail .group-btn';
      for (const el of document.querySelectorAll(reach)) {
        for (const edge of ['top', 'bottom']) {
          const before = el.getBoundingClientRect(); if (!before.width || !before.height) continue;
          document.activeElement.blur();
          window.scrollTo(0, window.scrollY + (edge === 'top' ? before.top - 20 : before.bottom - window.innerHeight + 4));
          el.focus();
          const r = el.getBoundingClientRect();
          // a control that fits the window must be wholly in it; a drawing taller than the window must at least reach into it
          const fits = r.height < window.innerHeight;
          if (fits ? r.top < -0.5 || r.bottom > window.innerHeight + 0.5 : r.bottom <= 0 || r.top >= window.innerHeight) out.push(`${el.tagName} ${(el.textContent || '').trim().slice(0, 30)} off screen from the ${edge}`);
          for (const p of pinned) {
            if (p.contains(el)) continue;
            const m = p.getBoundingClientRect();
            if (r.left < m.right && r.right > m.left && r.top < m.bottom - 0.5 && r.bottom > m.top + 0.5 && r.height < window.innerHeight * 0.6)
              out.push(`${el.tagName} ${(el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 30)} from the ${edge}`);
          }
        }
      }
      return out;
    }""")


def pinned_share(page: Page) -> float:
    """The part of the viewport that chrome keeps for itself while the page scrolls."""
    return page.evaluate("""() => [...document.querySelectorAll('.masthead, .rail')].filter((e) => ['fixed', 'sticky'].includes(getComputedStyle(e).position))
      .reduce((n, e) => { const r = e.getBoundingClientRect(); return n + r.width * r.height; }, 0) / (innerWidth * innerHeight)""")


def check_control_states(page: Page, base: str, check) -> None:
    """1.4.11 applies to hover and selected controls as well as their resting borders."""
    for label in ('Warm', 'Cool'):
        for view, heading in (('atlas', 'Folder map'), ('observatory', 'Observatory')):
            goto(page, base, view, heading)
            page.get_by_role('group', name='Colours').get_by_role('button', name=label, exact=True).click()
            selected = page.locator('.seg button[aria-checked="true"]')
            shadow = selected.evaluate('e => getComputedStyle(e).boxShadow')
            edge = css_rgb(shadow)
            bg = selected.evaluate('e => getComputedStyle(e).backgroundColor')
            outer = page.evaluate('getComputedStyle(document.documentElement).backgroundColor')
            contrast = min(ratio(edge, css_rgb(bg)), ratio(edge, css_rgb(outer)))
            check(contrast >= 3, f'1.4.11 {label} {view}: selected basis indicator is {contrast:.2f}:1 (needs 3:1)')
            page.locator('details.as-text summary').click()
            inspect = page.locator('button.inspect').first
            expect(inspect).to_be_visible()
            inspect.hover()
            edge = css_rgb(inspect.evaluate('e => getComputedStyle(e).borderTopColor'))
            contrast = ratio(edge, css_rgb(outer))
            check(contrast >= 3, f'1.4.11 {label} {view}: hovered Details edge is {contrast:.2f}:1 (needs 3:1)')


def cursor_roundtrip(page: Page, live, crumbs, check) -> None:
    """Open a region that is not the first with the keyboard, go back, and the cursor is still on it (announced on refocus)."""
    drilled = ''
    for k in range(1, 6):
        page.keyboard.press('Home')
        for _ in range(k):
            page.keyboard.press('ArrowRight')
        page.wait_for_timeout(200)
        page.keyboard.press('Enter')
        page.wait_for_timeout(300)
        if crumbs.count() == 2:
            drilled = crumbs.last.inner_text()
            break
    check(bool(drilled), f'a non-first region could be opened with the keyboard ({drilled})')
    page.wait_for_timeout(1000)
    page.keyboard.press('Escape')
    expect(crumbs).to_have_count(1)
    page.wait_for_timeout(1000)
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Tab')
    expect(live).to_contain_text(drilled)
    check(True, f'#157 back lands the keyboard cursor on the region just left ("{drilled}")')


def run_a11y(browser: Browser, base: str, check) -> None:
    from test_app_inventory import run_inventory
    inventory_page = browser.new_page(viewport={'width': 1440, 'height': 900})
    run_inventory(inventory_page, base, check)
    inventory_page.close()
    errors: list[str] = []

    def new_page(width: int = 1280, height: int = 800, **kw) -> Page:
        ctx = browser.new_context(viewport={'width': width, 'height': height}, **kw)
        p = ctx.new_page()
        p.set_default_timeout(8000)
        p.on('pageerror', lambda e: errors.append(f'pageerror: {e}'))
        p.on('console', lambda m: m.type == 'error' and errors.append(f'console: {m.text}'))
        return p

    # The label probe must accept both HTML associations, and reject names that are not visibly labelled.
    page = new_page()
    page.set_content('''
      <label><span>Wrapped name</span><input id="wrapped"></label>
      <label for="explicit">Explicit scope</label><select id="explicit"><option>All</option></select>
      <input id="missing" aria-label="Accessible only">
      <label for="nonexistent">Broken association</label><input id="broken">
      <label for="hidden" hidden>Hidden label</label><input id="hidden">
      <label style="visibility:hidden">Invisible label<input id="invisible"></label>
      <label for="hidden-text"><span style="display:none">Hidden words</span></label><input id="hidden-text">
      <label><span class="sr-only">Screen reader only</span><input id="sr-only"></label>
      <label><select id="option-only"><option>An option is not a label</option></select></label>
    ''')
    found = {item['name']: item['ok'] for item in visible_labels(page, 'input,select')}
    expected = {'wrapped': True, 'explicit': True, 'missing': False, 'broken': False, 'hidden': False,
                'invisible': False, 'hidden-text': False, 'sr-only': False, 'option-only': False}
    check(found == expected, f'3.3.2 label probe accepts both associations and refuses missing, broken or hidden labels: {found}')
    page.context.close()

    # --- 1.4.10 / 1.4.4 / 2.4.11: the chrome does not eat a zoomed viewport ------------------------------------
    for w, h, label in ((320, 256, '400% zoom'), (640, 360, '200% zoom'), (640, 800, 'a narrow window'), (1280, 400, 'a short window')):
        page = new_page(w, h)
        goto(page, base, 'tiers', 'Tiers')
        expect(page.get_by_role('button', name='Simulate', exact=True)).to_be_enabled()
        covered = covered_controls(page)
        check(not covered, f'2.4.11 no focused control is under pinned chrome at {w}x{h}: {covered[:3]}')
        check(pinned_share(page) < 0.15, f'1.4.10 pinned chrome takes {pinned_share(page):.0%} of the viewport at {w}x{h} ({label})')
        if w <= 760 and h <= 500:
            check(pinned_share(page) == 0, f'1.4.10 nothing pins at {w}x{h}')
        for view, heading in (('explorer', 'Explorer'), ('collections', 'Collections'), ('room', 'Make room'), ('atlas', 'Folder map'), ('observatory', 'Observatory'), ('companion', 'Companion'), ('health', 'Grants & health')):
            goto(page, base, view, heading)
            expect(page.locator('main canvas, main table, main .rows').first).to_be_visible()
            if view == 'room':
                page.evaluate("document.querySelectorAll('main details').forEach((d) => { d.open = true; })")
            if view in ('atlas', 'observatory'):
                page.locator('details.as-text summary').click()
                expect(page.locator('details.as-text button.inspect').first).to_be_visible()
            covered = covered_controls(page)
            check(not covered, f'2.4.11 {view}: no focused control is under pinned chrome at {w}x{h}: {covered[:3]}')
        page.context.close()

    # 2.4.11 at ordinary sizes: the navigation is pinned (a column, or a bar on a phone) and never lies over a focused control.
    for w, h in ((1280, 800), (900, 600), (800, 700), (390, 844)):
        page = new_page(w, h)
        goto(page, base, 'tiers', 'Tiers')
        expect(page.get_by_role('button', name='Simulate', exact=True)).to_be_enabled()
        check(0 < pinned_share(page) < 0.15, f'the navigation stays pinned at {w}x{h} and takes {pinned_share(page):.0%} of it')
        covered = covered_controls(page)
        check(not covered, f'2.4.11 no focused control is under pinned chrome at {w}x{h}: {covered[:3]}')
        page.context.close()

    # --- unique names, row headers, dangling references (2.4.6, 4.1.2, 1.3.1) ---------------------------------------
    page = new_page()
    for view, heading in (('explorer', 'Explorer'), ('collections', 'Collections'), ('room', 'Make room'), ('atlas', 'Folder map'), ('observatory', 'Observatory'), ('tiers', 'Tiers'), ('companion', 'Companion'), ('health', 'Grants & health'), ('backups', 'Backups')):
        goto(page, base, view, heading)
        expect(page.locator('main canvas, main table, main .vols, main .rows').first).to_be_visible()
        if view in ('atlas', 'observatory'):
            expect(page.locator('main details.as-text li').first).to_be_attached()
            page.locator('main details.as-text summary').click()
            n = page.locator('main details.as-text button.inspect').count()
            check(n >= 2, f'{view}: the region list has {n} Details buttons to tell apart')
        if view == 'tiers':
            expect(page.get_by_role('button', name='Simulate', exact=True)).to_be_enabled()
            page.get_by_role('button', name='Simulate', exact=True).click()
            expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
        if view == 'health':
            expect(page.get_by_role('button', name=re.compile('^Revoke…')).first).to_be_visible()
            n = page.get_by_role('button', name=re.compile('^Revoke…')).count()
            check(n >= 2, f'health: {n} Revoke… triggers to tell apart')
            labels = page.get_by_role('button', name=re.compile('^Revoke…')).evaluate_all('(bs) => bs.map(b => b.getAttribute("aria-label"))')
            check(all(name and name.startswith('Revoke… ') for name in labels), '2.4.6 every root and grant Revoke trigger names its target')
        if view == 'companion':
            expect(page.locator('main table.procs tbody tr').first).to_be_visible()
        dups = duplicate_names(page)
        check(not dups, f'{view}: no two controls share a role and an accessible name {dups[:4]}')
        check(not dangling_refs(page), f'{view}: no aria-labelledby, describedby or controls points at a missing id: {dangling_refs(page)}')
        if view in ('explorer', 'tiers', 'companion', 'health'):
            heads = page.evaluate("[...document.querySelectorAll('main table tbody tr')].filter((tr) => tr.children.length > 2 && !tr.firstElementChild.matches('th[scope=row]')).length")
            check(heads == 0, f'{view}: the first cell of every data row is a row header (th scope=row); {heads} rows lack th[scope=row]')
    # role=status must not replace the list semantics of the session chips
    check(page.evaluate("document.querySelector('ul.status').getAttribute('role')") is None, '1.3.1 the session chip list keeps its list role')
    check(page.get_by_role('status', name='Session status').locator('ul.status li').count() == 4, '4.1.3 the session status is a status region around the list')
    page.context.close()

    # --- 2.4.7: keyboard focus that the app moves itself keeps a visible ring (the app's focus token) ----------------
    page = new_page()
    goto(page, base, 'tiers', 'Tiers')
    page.keyboard.press('Tab')
    expect(page.locator('a.skip')).to_be_focused()
    page.keyboard.press('Enter')  # Skip to content moves focus to the main region
    expect(page.locator('main')).to_be_focused()
    ring = page.evaluate("() => { const s = getComputedStyle(document.querySelector('main')); return { focusVisible: document.querySelector('main').matches(':focus-visible'), style: s.outlineStyle, width: s.outlineWidth }; }")
    check(ring['focusVisible'] and ring['style'] != 'none' and ring['width'] != '0px', f'2.4.7 after Skip to content the keyboard focus on main shows a ring: {ring}')
    page.context.close()

    # Forget record by keyboard moves focus to the Backups heading; that focus must show the ring too.
    page = new_page()
    goto(page, base, 'backups', 'Backups')
    forget = page.get_by_role('button', name=re.compile('^Forget the evidence for'))
    expect(forget.first).to_be_visible()
    forget.first.focus()
    page.keyboard.press('Enter')
    expect(page.get_by_role('heading', name='Backups', level=1)).to_be_focused()
    ring = page.evaluate("() => { const h = document.activeElement, s = getComputedStyle(h); return { tag: h.tagName, focusVisible: h.matches(':focus-visible'), style: s.outlineStyle, width: s.outlineWidth }; }")
    check(ring['tag'] == 'H1' and ring['focusVisible'] and ring['style'] != 'none' and ring['width'] != '0px', f'2.4.7 after Forget record by keyboard the heading that takes focus shows a ring: {ring}')
    page.context.close()

    # --- 1.4.11: control edges ---------------------------------------------------------------------------------------
    toks = tokens()
    for theme, v in toks.items():
        edge = v.get('control-line')
        check(edge is not None, f'{theme}: tokens.css defines --control-line')
        if edge is None:
            continue
        worst = min(ratio(hex_rgb(edge), hex_rgb(v[bg])) for bg in ('bg', 'surface', 'raised'))
        check(worst >= 3.0, f'1.4.11 {theme}: --control-line is {worst:.2f}:1 or more on bg, surface and raised (needs 3:1)')
    page = new_page()
    for theme, label in (('woven-atlas', 'Warm'), ('observatory', 'Cool')):
        goto(page, base, 'explorer', 'Explorer')
        page.get_by_role('button', name=label, exact=True).click()
        panel_bg = css_rgb(page.evaluate("getComputedStyle(document.querySelector('main .panel')).backgroundColor"))
        page_bg = hex_rgb(toks[theme]['bg'])
        low = []
        for sel in ('main button.btn', 'main input[type=search]', 'main select', '.masthead .themes button'):
            col = css_rgb(page.evaluate("(s) => getComputedStyle(document.querySelector(s)).borderTopColor", sel))
            r = min(ratio(col, panel_bg), ratio(col, page_bg))
            if r < 3.0:
                low.append(f'{sel} {r:.2f}')
        check(not low, f'1.4.11 {theme}: button, input, select and theme-toggle edges are 3:1 against their surroundings {low}')
        goto(page, base, 'atlas', 'Folder map')
        col = css_rgb(page.evaluate("getComputedStyle(document.querySelector('.seg')).borderTopColor"))
        check(ratio(col, page_bg) >= 3.0, f'1.4.11 {theme}: the basis switch edge is {ratio(col, page_bg):.2f}:1')
    page.context.close()

    page = new_page()
    check_control_states(page, base, check)
    page.context.close()

    # --- 2.4.3 / 4.1.3: focus and announcements ------------------------------------------------------------------------
    page = new_page()
    goto(page, base, 'tiers', 'Tiers')
    sim = page.get_by_role('button', name='Simulate', exact=True)
    expect(sim).to_be_enabled()
    check(page.get_by_role('checkbox', name=re.compile('^Assume not pinned')).count() == 9, '2.4.6 all nine candidate checkboxes have a group-specific name')
    sim_live = page.locator('main p.sr-only[role=status]').element_handle()
    check(sim_live is not None and sim_live.text_content() == '', '4.1.3 the simulation result region exists empty before Simulate')
    sim.click()
    expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
    expect(page.get_by_role('status').filter(has_text='Simulation finished')).to_be_attached()
    check(sim_live.evaluate('e => e.isConnected && e.textContent.includes("Simulation finished")'), '4.1.3 Simulate fills the same persistent result region')
    check(active(page).startswith('BUTTON|Simulate'), f'2.4.3 focus stays on Simulate after the result arrives ({active(page)})')
    page.get_by_role('button', name=re.compile('^Show')).nth(2).click()
    expect(page.get_by_role('status').filter(has_text='proposed moves')).to_be_attached()
    check(active(page).startswith('BUTTON|Show'), f'2.4.3 focus stays on the Show button that was pressed ({active(page)})')
    expect(page.get_by_role('table', name='Proposed placements').locator('tbody tr').first).to_be_visible()
    heads = page.evaluate("[...document.querySelectorAll('main table tbody tr')].filter((tr) => tr.children.length > 2 && !tr.firstElementChild.matches('th[scope=row]')).length")
    check(heads == 0, f'tiers with proposals shown: every data row starts with th[scope=row]; {heads} rows lack it')

    goto(page, base, 'health', 'Grants & health')
    revoke_live = page.locator('p.ok.live').element_handle()
    check(revoke_live is not None and revoke_live.text_content() == '', '4.1.3 the revocation result region exists empty before Revoke')
    trigger = page.get_by_role('button', name=re.compile('^Revoke…')).first
    trigger.click()
    group = page.get_by_role('group', name=re.compile('Revoke root access'))
    expect(group).to_be_focused()
    group.get_by_role('button', name='Keep it').click()
    check(active(page).startswith('BUTTON|Revoke'), f'2.4.3 Keep it returns focus to the Revoke… button ({active(page)})')
    page.get_by_role('button', name=re.compile('^Revoke…')).first.click()
    page.get_by_role('group', name=re.compile('Revoke root access')).get_by_role('button', name='Revoke', exact=True).click()
    expect(page.get_by_role('status').filter(has_text='Revoked')).to_be_visible()
    check(revoke_live.evaluate('e => e.isConnected && e.textContent.includes("Revoked")'), '4.1.3 Revoke fills the same persistent result region')
    expect(page.locator('p.ok.live')).to_be_focused()
    check(not active(page).startswith('BODY'), f'2.4.3 focus is not dropped to the body after Revoke ({active(page)})')

    # the result text is read from a focused status: a hidden character in a root path is spelled out there too
    goto(page, base, 'health', 'Grants & health')
    row = page.locator('main section[aria-labelledby="h-roots"] tbody tr', has_text='reports')
    row.get_by_role('button', name=re.compile('^Revoke…')).click()
    page.get_by_role('group', name=re.compile('Revoke root access')).get_by_role('button', name='Revoke', exact=True).click()
    expect(page.locator('p.ok.live')).to_contain_text('Revoked')
    said = page.locator('p.ok.live').inner_text()
    check('U+202E' in said and '‮' not in said, f'4.1.3 invariant: the Revoke result spells the hidden character out, not raw: "{said[:60]}"')

    goto(page, base, 'companion', 'Companion')
    expect(page.locator('main table.procs tbody tr').first).to_be_visible()
    page.get_by_role('button', name=re.compile('^Explain')).first.click()
    expect(page.get_by_role('region', name='Explanation')).to_be_visible()
    check(active(page).startswith('H3|About'), f'4.1.3 Explain moves focus to the explanation heading ({active(page)})')

    goto(page, base, 'explorer', 'Explorer')
    expect(page.locator('main table tbody tr').first).to_be_visible()
    page.get_by_label('Search names').fill('script')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_role('button', name='Clear search')).to_be_visible()
    page.get_by_role('button', name='Clear search').click()
    expect(page.get_by_label('Search names')).to_be_focused()
    check(True, '2.4.3 Clear search hands focus to the search box')

    # Load more hands focus on only while the reader is still there: one who moved on is not pulled back
    goto(page, base, 'explorer', 'Explorer')
    page.get_by_label('Search names').fill('delta')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_role('button', name='Load more')).to_be_visible()
    page.evaluate("""() => { const more = [...document.querySelectorAll('main button')].find((b) => b.textContent.trim() === 'Load more');
        more.focus(); more.click(); document.querySelector('input[type=search]').focus(); }""")
    expect(page.locator('main table tbody tr')).to_have_count(100)
    page.wait_for_timeout(300)
    check(page.evaluate("document.activeElement.matches('input[type=search]')"), f'2.4.3 Load more does not take focus back from where the reader went ({active(page)})')

    # a route change lands on the new view's heading (nothing else announces it)
    open_view(page, 'Folder map')
    expect(page.get_by_role('heading', name='Folder map', level=1)).to_be_focused()
    check(True, '2.4.3 a route change moves focus to the new heading')
    page.context.close()

    # --- 3.3.2: visible labels; 1.4.3: placeholders ----------------------------------------------------------------------
    page = new_page()
    goto(page, base, 'explorer', 'Explorer')
    labels = visible_labels(page, 'main form input, main form select')
    check(all(x['ok'] for x in labels), f'3.3.2 every Explorer filter has a visible label {labels}')
    ph = css_rgb(page.evaluate("getComputedStyle(document.querySelector('input[type=search]'), '::placeholder').color"))
    bg = css_rgb(page.evaluate("getComputedStyle(document.querySelector('input[type=search]')).backgroundColor"))
    check(ratio(ph, bg) >= 4.5, f'1.4.3 the placeholder reads at {ratio(ph, bg):.2f}:1')

    # a hidden-character badge is introduced to assistive technology (CSS generated content is read, and stays out of innerText)
    goto(page, base, 'explorer', 'Explorer')
    expect(page.locator('main .ctl').first).to_be_attached()
    before = page.evaluate("getComputedStyle(document.querySelector('main .ctl'), '::before').content")
    check('hidden character' in before, f'badge: assistive technology hears "hidden character" before the code ({before})')
    check('hidden character' not in page.locator('main .ctl').first.inner_text(), 'badge: the visible text is still only the code')

    # --- 2.5.8: target size ---------------------------------------------------------------------------------------------
    for view, heading in (('explorer', 'Explorer'), ('collections', 'Collections'), ('room', 'Make room'), ('atlas', 'Folder map'), ('observatory', 'Observatory'), ('tiers', 'Tiers'), ('companion', 'Companion'), ('health', 'Grants & health'), ('backups', 'Backups')):
        goto(page, base, view, heading)
        page.wait_for_timeout(300)
        small = page.evaluate("""() => [...document.querySelectorAll('button, a[href], select, input')].filter((el) => !el.closest('.skip') && !el.classList.contains('skip')).flatMap((el) => {
            const box = el.type === 'checkbox' || el.type === 'radio' ? (el.closest('label') || el) : el;
            const r = box.getBoundingClientRect(); if (!r.width || !r.height || r.x < 0) return [];
            return r.width < 24 - 0.5 || r.height < 24 - 0.5 ? [`${el.tagName} "${(el.textContent || el.getAttribute('aria-label') || '').trim().slice(0, 24)}" ${r.width.toFixed(0)}x${r.height.toFixed(0)}`] : [];
        })""")
        check(not small, f'2.5.8 {view}: every target is at least 24x24 px {small[:3]}')
    page.context.close()

    # --- Atlas: canvas keyboard, click-then-drill path (#156) ----------------------------------------------------------------
    page = new_page()
    goto(page, base, 'atlas', 'Folder map')
    expect(page.locator('main .status')).to_contain_text('files and folders')
    page.wait_for_timeout(2200)  # the loom reveal
    crumbs = page.locator('main nav[aria-label="Location"] button')
    live = page.locator('#atlas-live')

    # click then drill through the text list: select X, then open X. The old inspector path repeated the last part.
    page.locator('main details.as-text summary').click()
    listed = page.locator('main details.as-text li').first.inner_text()
    check(re.search(r'scanned folder.*tier \d.*(labelled|loomward’s guess|several kinds|no label|no guess|not looked at yet).*at least \d+ inside could not be read', listed, re.S | re.I) is not None, f'1.1.1 the text list gives kind, thread states and denied count below: "{listed[:200]}"')
    row = page.locator('main details.as-text li', has=page.locator('button.open')).first
    name = row.locator('button.open').inner_text().strip()
    row.locator('button.inspect').click()
    expect(page.locator('main aside.inspector h2')).to_have_text(name)
    row.locator('button.open').click()
    expect(crumbs).to_have_count(2)
    expect(page.locator('#threads-h')).to_be_visible()
    page.wait_for_timeout(300)
    parts = page.locator('main aside.inspector .path bdi').all_inner_texts()
    trail = crumbs.all_inner_texts()
    check(parts == trail, f'#156 click then drill: the inspector path is the trail, the last part is not repeated: {parts} vs {trail}')

    # a pointer click on a region selects it and opens it in one gesture: no part of the path repeats
    crumbs.first.click()
    expect(crumbs).to_have_count(1)
    page.wait_for_timeout(1000)
    box = page.locator('main canvas').first.bounding_box()
    page.mouse.click(box['x'] + box['width'] * 0.2, box['y'] + box['height'] * 0.4)
    expect(crumbs).to_have_count(2)
    page.mouse.move(0, 0)
    page.wait_for_timeout(1000)
    parts = page.locator('main aside.inspector .path bdi').all_inner_texts()
    check(all(a != b for a, b in zip(parts, parts[1:])), f'#156 a click that opens a region does not repeat a path part: {parts}')
    crumbs.first.click()
    expect(crumbs).to_have_count(1)
    page.wait_for_timeout(1000)

    # keyboard focus announces the region under the cursor (1.3.1 / 4.1.3 for a canvas)
    check(tab_to(page, 'main canvas'), 'the cloth is a Tab stop')
    expect(live).not_to_have_text('')
    expect(live).to_contain_text('Enter opens it')
    first = live.inner_text().split(', ')[0]
    check(bool(first), f'4.1.3 focusing the cloth announces the active region: "{live.inner_text()[:70]}"')
    said = live.inner_text()
    check(re.search(r'^[^,]+, (scanned folder|folder|file|drive|all folders|smaller items), ', said) is not None, f'1.1.1 the announcement names the kind: "{said[:90]}"')
    check(re.search(r'(tier \d|drive speed not known)', said) is not None and re.search(r'labelled|loomward’s guess|several kinds|no label|no guess|not looked at yet', said, re.I) is not None and re.search(r'at least \d+ inside could not be read', said) is not None,
          f'1.1.1 the announcement carries the thread states and the denied count below: "{said}"')
    # edge feedback: from the first region, one direction has no neighbour
    page.keyboard.press('Home')
    page.keyboard.press('ArrowLeft')
    page.keyboard.press('ArrowUp')
    expect(live).to_contain_text('Nothing further')
    check(True, '4.1.3 an arrow key with no region that way says so')
    # at the top level Escape has nowhere to go and says so
    page.keyboard.press('Escape')
    expect(live).to_contain_text('Already at the top')
    check(True, '4.1.3 Escape at the top level says so')

    cursor_roundtrip(page, live, crumbs, check)

    # 1.4.13: the hover tooltip can be dismissed with Escape
    box = page.locator('main canvas').first.bounding_box()
    page.mouse.move(box['x'] + box['width'] * 0.3, box['y'] + box['height'] * 0.4)
    expect(page.locator('main .tip')).to_have_count(1)
    check(page.locator('main .tip').count() == 1, 'hovering a region shows the tooltip')
    page.keyboard.press('Escape')
    expect(page.locator('main .tip')).to_have_count(0)
    check(page.locator('main .tip').count() == 0, '1.4.13 Escape dismisses the tooltip')

    # ... and inside a region, the Escape that dismisses a tooltip does not also go back up a level (#169)
    drilled = False
    for k in range(1, 6):
        page.keyboard.press('Home')
        for _ in range(k):
            page.keyboard.press('ArrowRight')
        page.wait_for_timeout(200)
        page.keyboard.press('Enter')
        page.wait_for_timeout(300)
        if crumbs.count() == 2:
            drilled = True
            break
    check(drilled, 'a region could be opened with the keyboard for the tooltip check')
    page.wait_for_timeout(1000)
    box = page.locator('main canvas').first.bounding_box()
    page.mouse.move(box['x'] + box['width'] * 0.3, box['y'] + box['height'] * 0.4)
    expect(page.locator('main .tip')).to_have_count(1)
    check(page.locator('main .tip').count() == 1, 'hovering a region of the drilled view shows the tooltip')
    page.keyboard.press('Escape')
    expect(page.locator('main .tip')).to_have_count(0)
    check(page.locator('main .tip').count() == 0 and crumbs.count() == 2, f'1.4.13 Escape over a tooltip dismisses it and stays in the region ({crumbs.count()} crumbs)')
    page.mouse.move(0, 0)
    page.keyboard.press('Escape')
    expect(crumbs).to_have_count(1)
    check(True, '1.4.13 with no tooltip showing, Escape goes back as before')
    page.context.close()

    # --- Observatory: announcements, pause, gauge text -----------------------------------------------------------------------------
    page = new_page()
    goto(page, base, 'observatory', 'Observatory')
    expect(page.locator('main .orbit .help')).to_contain_text('files and folders')
    page.wait_for_timeout(800)
    obs_crumbs = page.locator('main nav[aria-label="Location"] button')
    check(tab_to(page, 'main canvas'), 'the sunburst is a Tab stop')
    expect(page.locator('#obs-live')).to_contain_text('Enter opens it')
    cursor_roundtrip(page, page.locator('#obs-live'), obs_crumbs, check)
    page.locator('main details.as-text summary').click()
    row = page.locator('main details.as-text li', has=page.locator('button.inspect')).first
    row.locator('button.inspect').click()
    expect(page.locator('main aside.inspector h2')).to_have_text(row.locator('button.open').inner_text())
    shown = page.locator('main aside.inspector h2').inner_text()
    expect(page.locator('#obs-live')).to_contain_text(shown.split(' ')[0])
    check(True, '4.1.3 Inspect in the Observatory speaks the region')
    gauges = page.evaluate("[...document.querySelectorAll('.gauges canvas')].map((c) => [c.getAttribute('role'), c.getAttribute('aria-label')])")
    check(len(gauges) == 4 and all(r == 'img' and l for r, l in gauges), f'1.1.1 the four gauges are images with a text alternative {gauges}')
    vram = [l for r, l in gauges if l.startswith('GPU memory')][0]
    check(' 0 B' not in vram and ('unknown' in vram or re.search(r'of \d', vram) is not None), f'invariant 4: the VRAM text alternative never says "0 B": "{vram}"')
    check(page.locator('main button', has_text='Rotate left').count() == 1 and page.locator('main button', has_text='Rotate right').count() == 1, '2.5.7 orbit has a single-pointer alternative to the drag')
    seq = lambda: page.locator('.res-note .seq').inner_text()
    expect(page.locator('.res-note .seq')).to_be_attached()
    page.get_by_role('button', name='Pause updates').click()
    expect(page.locator('.res-note [role=status]')).to_contain_text('Paused')
    before = seq()
    page.wait_for_timeout(2600)
    check(seq() == before, f'2.2.2 paused: the sample number holds ({before})')
    page.get_by_role('button', name='Resume updates').click()
    expect(page.locator('.res-note .seq')).not_to_have_text(before, timeout=9000)
    check(seq() != before, f'2.2.2 resumed: samples arrive again ({before} -> {seq()})')

    # Process strip: a persistent live region, ordinary links, and sequential keyboard order.
    strip = page.get_by_role('region', name='Processes', exact=True)
    expect(strip.get_by_role('link')).to_have_count(5)
    strip_status = strip.get_by_role('status').element_handle()
    check(strip_status.evaluate('e => e.getAttribute("aria-live") === "polite" && e.getAttribute("aria-atomic") === "true"'),
          '4.1.3 the process strip has a persistent polite, atomic live region')
    page.get_by_label('Process lens').focus()
    page.keyboard.press('Tab')
    expect(strip.get_by_role('link').first).to_be_focused()
    page.keyboard.press('Tab')
    expect(strip.get_by_role('link').nth(1)).to_be_focused()
    names = strip.get_by_role('link').evaluate_all('(links) => links.map(e => e.getAttribute("aria-label"))')
    check(all(re.fullmatch(r'Explain .+, process \d+, in Companion', name or '') for name in names), '2.4.6 each strip link names the process, PID and Companion destination')
    page.get_by_role('button', name='Pause updates').click()
    expect(strip.get_by_role('status')).to_contain_text('Paused')
    check(strip_status.evaluate('e => e.isConnected && e.textContent.includes("Paused")'), '4.1.3 pause updates the existing process status node')
    page.get_by_role('button', name='Resume updates').click()
    wait_until(page, '() => !document.querySelector("#strip-status").textContent.includes("Paused")')
    for label in ('Warm', 'Cool'):
        page.get_by_role('group', name='Colours').get_by_role('button', name=label).click()
        for selector in ('.process-name', '.process-detail', '.metric-label', '#strip-status'):
            fg = css_rgb(page.evaluate('(s) => getComputedStyle(document.querySelector(s)).color', selector))
            bg = css_rgb(page.evaluate('getComputedStyle(document.documentElement).backgroundColor'))
            check(ratio(fg, bg) >= 4.5, f'1.4.3 strip {selector} in {label}: {ratio(fg, bg):.2f}:1')
    page.set_viewport_size({'width': 320, 'height': 844})
    check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), '1.4.10 process strip reflows at 320 px')
    page.get_by_label('Process lens').focus()
    page.keyboard.press('Tab')
    focus = strip.get_by_role('link').first
    expect(focus).to_be_focused()
    check(focus.evaluate('e => { const r = e.getBoundingClientRect(); return r.left >= 0 && r.right <= innerWidth && r.width >= 24 && r.height >= 24 && getComputedStyle(e).outlineStyle !== "none"; }'),
          '2.4.7/2.5.8 strip links have visible focus and 24 px targets at 320 px')
    page.context.close()

    # --- Companion: no re-sort under focus, pause ------------------------------------------------------------------------------------
    page = new_page()
    goto(page, base, 'companion', 'Companion')
    expect(page.locator('main table.procs tbody tr').first).to_be_visible()
    page.get_by_label('Largest by').select_option('cpu_desc')
    page.wait_for_timeout(500)
    order = lambda: page.locator('main table.procs tbody th button').all_inner_texts()
    sample = lambda: int(re.search(r'Rows from sample ([\d,]+)', page.locator('main section[aria-labelledby="h-proc"]').text_content()).group(1).replace(',', ''))
    # 4.1.3 persistent status regions: the node is in the page, empty, before its text arrives, and is the same node after
    paused_h, waiting_h = page.locator('#proc-paused').element_handle(), page.locator('#proc-waiting').element_handle()
    check(paused_h.text_content() == '' and waiting_h.text_content() == '', '4.1.3 the Paused and newer-sample status regions are in the page, empty, before they speak')
    page.get_by_role('button', name=re.compile('^Explain')).nth(2).focus()
    held = order()
    page.wait_for_timeout(3600)
    check(order() == held, '2.2.2 rows do not re-sort while a control inside the table has focus')
    expect(page.locator('#proc-waiting')).to_contain_text('A newer sample is waiting')
    check(waiting_h.evaluate('e => e.isConnected && e.getAttribute("role") === "status"'), '4.1.3 "A newer sample is waiting" is spoken by the region that was already there')
    page.get_by_role('heading', name='Companion', level=1).evaluate('el => { el.tabIndex = -1; el.focus(); }')
    expect(page.locator('#proc-waiting')).to_have_text('')
    check(waiting_h.evaluate('e => e.isConnected'), '4.1.3 the waiting note is emptied, not removed')

    # 2.2.2 focus held by a table that goes without a focusout (some browsers fire none when a focused element is hidden or
    # removed): the flag-based hold stuck for good. Focus is asked at each sample, so the next one is shown (#169).
    page.evaluate("window.addEventListener('focusout', (e) => e.stopImmediatePropagation(), true)")
    page.get_by_role('button', name=re.compile('^Explain')).nth(1).focus()
    page.wait_for_timeout(3600)
    expect(page.locator('#proc-waiting')).to_contain_text('A newer sample is waiting')
    before = sample()
    page.locator('main .tbl-wrap').nth(1).evaluate('e => { e.hidden = true; }')
    wait_until(page, lambda: sample() > before)
    check(sample() > before, f'2.2.2 a table that vanished under focus, with no focusout, no longer holds the rows ({before} -> {sample()})')
    page.locator('main .tbl-wrap').nth(1).evaluate('e => { e.hidden = false; }')

    page.get_by_role('button', name='Pause updates').click()
    expect(page.locator('#proc-paused')).to_contain_text('Paused: the table keeps sample')
    check(paused_h.evaluate('e => e.isConnected && e.getAttribute("role") === "status"'), '4.1.3 "Paused" is spoken by the region that was already there')
    held, held_sample = order(), sample()
    page.wait_for_timeout(3600)
    check(order() == held and sample() == held_sample, '2.2.2 paused: the table holds')
    # #169: a sort change while paused re-orders the held sample; it does not fetch a newer one (and takes no lease)
    page.get_by_label('Largest by').select_option('name_asc')
    expect(page.locator('main table.procs tbody th button').first).not_to_have_text(held[0])
    page.wait_for_timeout(3600)
    check(sample() == held_sample, f'2.2.2 paused: a sort change keeps the sample the pause was taken on ({held_sample} -> {sample()})')
    expect(page.locator('#proc-paused')).to_contain_text(f'keeps sample {held_sample}')
    page.get_by_role('button', name='Resume updates').click()
    expect(page.locator('#proc-paused')).to_have_text('')
    page.context.close()

    # --- forced colours: current and checked states carry more than colour ---------------------------------------------------------------
    page = new_page(1280, 900, forced_colors='active')
    goto(page, base, 'atlas', 'Folder map')
    css = lambda sel, prop: page.evaluate("([s, p]) => getComputedStyle(document.querySelector(s))[p]", [sel, prop])
    check(css(".rail a[aria-current='page']", 'backgroundColor') != css('.rail .drawer a:not([aria-current])', 'backgroundColor'), '1.4.1 forced colours: the current rail link has its own background')
    check(css(".seg button[aria-checked='true']", 'backgroundColor') != css(".seg button[aria-checked='false']", 'backgroundColor'), '1.4.1 forced colours: the checked basis has its own background')
    check('underline' in css(".crumb[aria-current='location']", 'textDecorationLine'), '1.4.1 forced colours: the current crumb is underlined')
    goto(page, base, 'observatory', 'Observatory')
    check(css(".seg button[aria-checked='true']", 'backgroundColor') != css(".seg button[aria-checked='false']", 'backgroundColor'), '1.4.1 forced colours: the checked basis has its own background in the Observatory')
    check('underline' in css(".crumb[aria-current='location']", 'textDecorationLine'), '1.4.1 forced colours: the current crumb is underlined in the Observatory')
    expect(page.locator('.process-strip a').first).to_be_visible()
    check('underline' in css('.process-strip a', 'textDecorationLine'), '1.4.1 forced colours: process explanation links retain an underline')
    page.get_by_label('Process lens').focus()
    page.keyboard.press('Tab')
    expect(page.locator('.process-strip a').first).to_be_focused()
    check(css('.process-strip a', 'outlineStyle') != 'none', '2.4.7 forced colours: process explanation links retain their focus outline')
    goto(page, base, 'explorer', 'Explorer')
    check('underline' in css('th.basis', 'textDecorationLine') and 'underline' not in css('thead th:first-child', 'textDecorationLine'), '1.4.1 forced colours: the sorted size column is underlined')
    goto(page, base, 'tiers', 'Tiers')
    expect(page.get_by_role('button', name='Simulate', exact=True)).to_be_enabled()
    page.get_by_role('button', name='Simulate', exact=True).click()
    expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
    check(css('.alts tr.current', 'outlineStyle') != 'none' and css('.alts tbody tr:not(.current)', 'outlineStyle') == 'none', '1.4.1 forced colours: the plan on show is outlined')
    page.context.close()

    # --- scan controls on Grants & health (2.4.3, 2.5.8, 4.1.2, 4.1.3, 1.4.1, 2.3.3) --------------------------------------------------
    page = new_page(1280, 900)
    goto(page, base, 'health', 'Grants & health')
    live = page.locator('p.scanlive')
    check(live.get_attribute('role') == 'status' and live.inner_text() == '', '4.1.3 the scan status region is in the page before any scan, empty, role=status')
    page.evaluate("document.querySelector('p.scanlive').dataset.same = 'yes'")
    lab = page.locator('ul.scans li', has_text='[mock] lab-complete')
    names = page.locator('ul.scans').get_by_role('button').evaluate_all('(bs) => bs.map((b) => b.getAttribute("aria-label") + "|" + b.textContent.trim())')
    check(all(n.split('|')[1] and n.split('|')[0].lower().find(n.split('|')[1].lower()) != -1 for n in names), f'2.5.3 each scan button names its root and contains its visible text: {names[:3]}')
    small = page.evaluate("""() => [...document.querySelectorAll('ul.scans button')].map((b) => b.getBoundingClientRect()).filter((r) => r.width < 24 || r.height < 24).length""")
    check(small == 0, f'2.5.8 every scan button is at least 24 x 24 px ({small} smaller)')
    # keyboard only: Tab to the Scan button, press Enter; the same node becomes Cancel and keeps focus
    page.get_by_role('button', name='Scan [mock] lab-complete', exact=True).focus()
    page.evaluate("document.activeElement.dataset.mark = 'primary'")
    page.keyboard.press('Enter')
    expect(page.get_by_role('button', name='Cancel scan of [mock] lab-complete', exact=True)).to_be_focused()
    check(page.evaluate("document.activeElement.dataset.mark") == 'primary', '2.4.3 Scan becomes Cancel on the same element: focus is not dropped')
    expect(live).to_contain_text('Scanning')
    check(page.evaluate("document.querySelector('p.scanlive').dataset.same") == 'yes', '4.1.3 the scan state is said in the region that was already in the page')
    check(page.locator('[role=progressbar], [role=meter], progress, meter').count() == 0, '1.3.1 a running scan with no reported progress has no progress role')
    check(page.evaluate("getComputedStyle(document.querySelector('.scanbar')).display") != 'none' and page.locator('.scanbar').get_attribute('aria-hidden') == 'true', '1.1.1 the moving bar is decoration: hidden from assistive technology, the words carry the state')
    small = page.evaluate("""() => [...document.querySelectorAll('ul.scans button')].map((b) => b.getBoundingClientRect()).filter((r) => r.width < 24 || r.height < 24).length""")
    check(small == 0, '2.5.8 the Cancel button is also at least 24 x 24 px')
    # cancelling: the button stays (aria-disabled, not disabled) so focus and the pending state remain readable
    page.keyboard.press('Enter')
    expect(page.get_by_role('button', name='Cancelling scan of [mock] lab-complete', exact=True)).to_have_attribute('aria-disabled', 'true')
    check(page.evaluate("document.activeElement.dataset.mark") == 'primary', '2.4.3 the cancelling button keeps focus')
    expect(live).to_contain_text('Cancelled', timeout=5000)
    expect(lab.get_by_role('button', name='Scan [mock] lab-complete', exact=True)).to_be_focused()
    # Refresh disappears once its scan starts: focus follows to the same root's Cancel button, not to the page (2.4.3)
    refresh = page.get_by_role('button', name='Refresh scan of [mock] lab-complete', exact=True)
    expect(refresh).to_be_visible()
    refresh.focus()
    page.keyboard.press('Enter')
    expect(page.get_by_role('button', name='Cancel scan of [mock] lab-complete', exact=True)).to_be_focused()
    check(active(page).startswith('BUTTON|Cancel') and page.locator('ul.scans li', has_text='[mock] lab-complete').get_by_role('button', name=re.compile('^Refresh')).count() == 0, f'2.4.3 Refresh hands focus to Cancel when its scan starts ({active(page)})')
    page.keyboard.press('Enter')
    expect(page.get_by_role('button', name='Scan [mock] lab-complete', exact=True)).to_be_focused(timeout=5000)
    # a refused scan is said too, and does not move focus
    page.get_by_role('button', name=re.compile(r'^Scan \[mock\] Synthetic Alpha$')).click()
    expect(live).to_contain_text('registered lab roots only')
    check(active(page).startswith('BUTTON|Scan'), f'2.4.3 focus stays on the Scan button after a refusal ({active(page)})')
    check(page.locator('ul.scans li', has_text='Synthetic Alpha').locator('.problem').count() == 1, '3.3.1 the refusal is written next to the root it concerns')
    check(not duplicate_names(page), f'4.1.2 no two controls share a role and name while scans are on screen: {duplicate_names(page)[:3]}')
    page.context.close()

    # reduced motion: the sweeping bar stands still; forced colours: the bar draws in a system colour, and the words remain
    page = new_page(1280, 900, reduced_motion='reduce')
    goto(page, base, 'health', 'Grants & health')
    page.get_by_role('button', name='Scan [mock] lab-complete', exact=True).click()
    expect(page.locator('.scanbar')).to_be_visible()
    check(page.evaluate("getComputedStyle(document.querySelector('.scanbar i')).animationName") == 'none', '2.3.3 reduced motion: the scan bar does not animate')
    page.context.close()
    page = new_page(1280, 900, forced_colors='active')
    goto(page, base, 'health', 'Grants & health')
    page.get_by_role('button', name='Scan [mock] lab-complete', exact=True).click()
    expect(page.locator('.scanbar')).to_be_visible()
    expect(page.locator('ul.scans li', has_text='[mock] lab-complete')).to_contain_text('Scanning')
    bar = page.evaluate("() => ({ bg: getComputedStyle(document.querySelector('.scanbar i')).backgroundColor, canvas: getComputedStyle(document.body).backgroundColor, edge: getComputedStyle(document.querySelector('.scanbar')).borderTopColor })")
    check(bar['bg'] != bar['canvas'] and bar['edge'] != bar['canvas'], f'1.4.1 forced colours: the scan bar and its edge are not the canvas colour ({bar})')
    page.context.close()

    # --- Add a folder on Grants & health, with a native picker present (2.4.3, 2.5.3, 2.5.8, 3.3.1, 4.1.2, 4.1.3) ---------------------
    page = new_page(1280, 900)
    goto(page, base, 'health', 'Grants & health')
    note = page.locator('main .note')
    check(note.inner_text().strip() == 'Folders are added in the desktop app.' and page.get_by_role('button', name='Add a folder…').count() == 0,
          '3.3.2 without a picker the page says where folders are added and offers no dead button')
    page.context.close()
    engine = FakeEngine()
    engine.grant_picker, engine.grant_mode, engine.grant_delay = True, 'cancelled', 0.8
    engine.start()
    try:
        page = new_page(1280, 900)
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/health'")
        expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()
        add = page.get_by_role('button', name='Add a folder…', exact=True)
        status = page.locator('.add p.live')
        expect(add).to_be_visible()
        box = add.bounding_box()
        check(box['width'] >= 24 and box['height'] >= 24, f"2.5.8 the Add a folder button is at least 24 x 24 px ({box['width']:.0f} x {box['height']:.0f})")
        check(add.evaluate('(b) => b.tagName') == 'BUTTON' and status.get_attribute('role') == 'status' and status.inner_text() == '',
              '4.1.2 a real button, and a status region that is in the page and empty before any use')
        page.evaluate("document.querySelector('.add p.live').dataset.same = 'yes'")
        add.focus()
        page.evaluate("document.activeElement.dataset.mark = 'add'")
        page.keyboard.press('Enter')
        expect(status).to_have_text('Waiting for you to choose a folder in the Windows dialog.')
        check(add.get_attribute('aria-disabled') == 'true' and page.evaluate("document.activeElement.dataset.mark") == 'add',
              '2.4.3 while the dialog is open the button is aria-disabled, not disabled: it keeps keyboard focus')
        expect(status).to_have_text('No folder was added.')
        check(page.evaluate("document.querySelector('.add p.live').dataset.same") == 'yes', '4.1.3 both states are said in the region that was already in the page')
        check(page.evaluate("document.activeElement.dataset.mark") == 'add' and add.get_attribute('aria-disabled') is None, '2.4.3 focus is on the button when the dialog closes, and it can be used again')
        check(page.locator('main p.bad.live').inner_text() == '', '3.3.1 cancelling is not an error: the alert region stays empty')
        check(not duplicate_names(page), f'4.1.2 no two controls share a role and name: {duplicate_names(page)[:3]}')
        page.context.close()
    finally:
        engine.stop()

    check(not errors, f'no console errors or page errors in the accessibility leg: {errors[:3]}')
