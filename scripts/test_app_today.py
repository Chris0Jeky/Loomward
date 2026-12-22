"""Today in the browser: the disk on show, the cloth that follows it, and its picks by mouse, keyboard and touch."""
import re

from playwright.sync_api import Browser, Page, expect

# Where the woven part ends, 0..1 of the width: the fell line is the one column of a single colour from top to bottom.
FELL = """() => {
  const c = document.querySelector('canvas.large'), g = c.getContext('2d'), all = g.getImageData(0, 0, c.width, c.height).data;
  for (let x = 0; x < c.width; x++) {
    let same = true;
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
    page.context.close()

    # with motion the line travels to the new level, bare threads swing when crossed, and then everything rests
    page = new_page(1280, 800)
    page.wait_for_timeout(2500)
    rest = page.evaluate(PICTURE)
    page.wait_for_timeout(300)
    check(page.evaluate(PICTURE) == rest, 'today: the cloth is still when nothing happens')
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
    page.context.close()

    for width, height, kw in ((390, 844, {'has_touch': True, 'is_mobile': True}), (320, 256, {})):
        page = new_page(width, height, **kw)
        pick = page.get_by_role('group', name='Volumes', exact=True).locator('button[aria-pressed="false"]').last
        name = pick.locator('strong').text_content().strip()
        pick.tap() if kw else pick.click()
        expect(page.locator('#today-say')).to_contain_text(name)
        check(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), f'1.4.10 Today reflows at {width}px')
        page.context.close()
    check(not errors, f'today: no page errors {errors[:2]}')
