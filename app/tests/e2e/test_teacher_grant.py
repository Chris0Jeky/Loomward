"""The Health grant label is display-only; the existing synthetic grant still revokes."""
from playwright.sync_api import expect


def run(ctx):
    page = ctx.page.context.new_page()
    try:
        page.goto(f'{ctx.base}/?transport=mock#/health')
        grants = page.get_by_role('region', name='Grants', exact=True)
        teacher = grants.get_by_role('listitem').filter(has_text='Teacher disclosure')
        expect(teacher).to_contain_text('Teacher disclosure to GPT-6.2 Sol')
        expect(teacher).not_to_contain_text('codex_cli_gpt_6_1_sol')
        revoke = teacher.get_by_role('button', name='Revoke… teacher disclosure to GPT-6.2 Sol', exact=True)
        revoke.click()
        prompt = page.get_by_role('group', name='Revoke grant?')
        expect(prompt).to_contain_text('Teacher disclosure to GPT-6.2 Sol')
        expect(prompt).not_to_contain_text('codex_cli_gpt_6_1_sol')
        prompt.get_by_role('button', name='Keep it', exact=True).click()
        expect(revoke).to_be_focused()
        revoke.click()
        prompt.get_by_role('button', name='Revoke', exact=True).click()
        expect(teacher).to_contain_text('revoked')
        expect(revoke).to_have_count(0)
        expect(page.get_by_text('Revoked Teacher disclosure to GPT-6.2 Sol', exact=False)).to_be_visible()
        return 'PASS: known teacher label, accessible action, confirmation and mock revocation'
    finally:
        page.close()
