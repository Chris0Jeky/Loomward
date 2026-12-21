"""LW-119 developer clutter: the mock transport's scripted report (candidates, an unknown size, a budget hit,
a root with no evidence) and the empty state against the real service. Advice only: no control acts on a folder.
Synthetic names only."""
from __future__ import annotations
import re
from playwright.sync_api import Page, expect


def run_clutter(page: Page, base: str) -> None:
    page.goto(f'{base}/?transport=mock#/clutter')
    expect(page.get_by_role('heading', name='Developer clutter', level=1)).to_be_visible()
    expect(page.get_by_text('You could remove these; Loomward will not.')).to_be_visible()
    table = page.get_by_role('table', name=re.compile('^Candidate folders'))
    expect(table).to_be_visible()
    rows = table.locator('tbody tr')
    expect(rows).to_have_count(2)
    # Ranked by recorded size, each beside the manifest that made its name a candidate.
    expect(rows.nth(0)).to_contain_text('target')
    expect(rows.nth(0)).to_contain_text('beside Cargo.toml')
    expect(rows.nth(0)).to_contain_text('2.00 GiB')
    expect(rows.nth(0)).to_contain_text('Build output')
    # An unknown size stays the word "unknown", never 0.
    expect(rows.nth(1)).to_contain_text('node_modules')
    expect(rows.nth(1).locator('td.r')).to_contain_text('unknown')
    assert '0 B' not in rows.nth(1).inner_text(), 'an unknown size must not read as zero'
    expect(rows.nth(1)).to_contain_text('Rebuild cost: not assessed yet.')
    # Rebuild cost, model hosts and stale worktrees are not assessed, and say so.
    items = page.get_by_role('region', name='Not assessed yet').get_by_role('listitem')
    expect(items).to_have_count(3)
    for i in range(3):
        expect(items.nth(i)).to_contain_text('Not assessed yet')
    # Advice only: one button reads the advice again and one reads worktrees; nothing acts on a folder.
    buttons = page.locator('main').get_by_role('button')
    expect(buttons).to_have_count(2)
    expect(buttons.nth(0)).to_have_text('Look again')
    expect(buttons.nth(1)).to_have_text('Read worktrees')
    # LW-160 worktrees run only when asked, then show evidence and the owner's own plain remove step.
    worktrees = page.get_by_role('region', name=re.compile('^Worktrees'))
    expect(worktrees.get_by_role('table')).to_have_count(0)
    buttons.nth(1).click()
    wt_table = worktrees.get_by_role('table', name=re.compile('^Worktrees of sample-app'))
    expect(wt_table).to_be_visible()
    expect(worktrees.get_by_role('heading', level=2)).to_contain_text('4 worktrees, 1 looking finished, 1 unknown')
    wt_rows = wt_table.locator('tbody tr')
    expect(wt_rows).to_have_count(4)
    expect(wt_rows.nth(1)).to_contain_text('Looks finished')
    expect(wt_rows.nth(1)).to_contain_text('idle 12 days')
    step = wt_rows.nth(1).locator('pre code')
    expect(step).to_contain_text('worktree remove')
    assert '--force' not in step.inner_text(), 'the owner step never forces'
    expect(wt_rows.nth(2)).to_contain_text('not pushed')
    expect(wt_rows.nth(3)).to_contain_text('Outside this folder')
    expect(wt_rows.nth(3)).to_contain_text('Unknown')
    expect(wt_rows.nth(3)).to_contain_text('outside the granted folder: not read')
    expect(worktrees.get_by_text('git worktree list: stopped at the time budget')).to_be_visible()
    expect(page.locator('main').get_by_role('button')).to_have_count(2)
    # The root with no evidence is never reported clean.
    select = page.get_by_label('Granted root')
    options = select.locator('option')
    assert options.count() >= 2, 'the mock offers more than one active root'
    select.select_option(index=1)
    expect(page.get_by_text('None found in what has been scanned. That is not a clean result.')).to_be_visible()
    expect(page.get_by_text('This root is not fully known.')).to_be_visible()
    expect(table).to_have_count(0)
    # Another root clears the worktree report rather than showing the first root's worktrees.
    expect(wt_table).to_have_count(0)
    page.get_by_role('button', name='Read worktrees').click()
    expect(worktrees.get_by_text('No Git checkout is in this folder or directly inside it.')).to_be_visible()
    # A search that ran out of budget says so and lists nothing.
    select.select_option(value='rt_mock_9')
    expect(page.get_by_text('The search ran out of budget.')).to_be_visible()
    expect(table).to_have_count(0)
    expect(page.get_by_text('No build output or cache folder is recorded')).to_have_count(0)
    page.get_by_role('button', name='Read worktrees').click()
    expect(worktrees.get_by_text('The time budget ran out.')).to_be_visible()
    expect(worktrees.get_by_text('No repository here could be read. That is not a clean result.')).to_be_visible()
    # A phone-width window scrolls the table, not the page.
    page.set_viewport_size({'width': 390, 'height': 844})
    select.select_option(index=0)
    expect(table).to_be_visible()
    assert page.evaluate('document.documentElement.scrollWidth <= window.innerWidth'), 'the page scrolls sideways at 390px'
    page.set_viewport_size({'width': 1440, 'height': 900})
    print('PASS developer clutter (mock): ranked advice, unknown size, not-assessed, partial and budget-hit states, worktrees on request, no action')


def live_clutter(page: Page, token: str, check, live_call) -> None:
    """Over the real HTTP adapter: an unknown root is not_found, a limit out of range is refused, and a scanned root with no
    project file answers a complete, honest report (no candidate, nothing invented, what is not assessed named)."""
    unknown = live_call(page, token, 'clutter.developer', {'root_id': 'rt_unknownroot', 'limit': 5})
    check(not unknown['ok'] and unknown['error']['code'] == 'not_found', f'clutter.developer refuses an unknown root: {unknown}')
    bad = live_call(page, token, 'clutter.developer', {'root_id': 'rt_unknownroot', 'limit': 201})
    check(not bad['ok'] and bad['error']['code'] == 'invalid_request', f'an out-of-range limit is refused: {bad}')
    roots = [r for r in live_call(page, token, 'roots.list', {})['result']['roots'] if r['grant_state'] == 'active']
    check(bool(roots), 'the live catalogue holds a root to ask about')
    report = live_call(page, token, 'clutter.developer', {'root_id': roots[0]['root_id'], 'limit': 50})
    check(report['ok'] and report['meta']['catalog_rev'] is not None, f'clutter.developer answers over HTTP: {report}')
    result = report['result']
    check(result['root_id'] == roots[0]['root_id'] and result['budget_hit'] is False and result['candidates'] == [], f'a root with no project file lists nothing: {result}')
    check([n['topic'] for n in result['not_assessed']] == ['regeneration_cost', 'model_host_lifecycle', 'stale_worktrees'], 'what is not assessed is named')
    page.evaluate("location.hash = '#/clutter'")
    expect(page.get_by_role('heading', name='Developer clutter', level=1)).to_be_visible()
    expect(page.get_by_text('Not assessed yet', exact=True).first).to_be_visible()
    check(page.locator('#clutter-error').inner_text() == '', 'clutter: the view loaded from the engine with no error')
    check(page.get_by_role('table', name=re.compile('^Candidate folders')).count() == 0, 'clutter: no table where nothing was found')
    # LW-160 over HTTP: an unknown root is refused, and so is the live fixture root, which is no registered lab
    # root: worktrees.report is admitted like a content check (q-10), and the panel shows the refusal, not a list.
    gone = live_call(page, token, 'worktrees.report', {'root_id': 'rt_unknownroot'})
    check(not gone['ok'] and gone['error']['code'] == 'not_found', f'worktrees.report refuses an unknown root: {gone}')
    wt = live_call(page, token, 'worktrees.report', {'root_id': roots[0]['root_id']})
    check(not wt['ok'] and wt['error']['code'] == 'permission_denied' and (wt['error']['detail'] or {}).get('reason') == 'synthetic_session_requires_lab_root',
          f'worktrees.report admits lab roots only in a synthetic session: {wt}')
    page.get_by_role('button', name='Read worktrees').click()
    expect(page.locator('#worktrees-error')).not_to_have_text('')
    check(page.get_by_role('region', name=re.compile('^Worktrees')).get_by_role('table').count() == 0, 'worktrees: a refused read lists nothing')
    print('PASS live developer clutter: unknown root refused, a scanned root answers an honest report, worktrees admission enforced')
