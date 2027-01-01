"""Build a consolidated Markdown reading copy and optional standalone HTML book.

Requires mistune only for HTML. This is a developer packaging helper, not an app
runtime dependency. No network, model calls, external fonts or remote assets.
"""
from __future__ import annotations
import argparse
import html
import json
import shutil
import tempfile
from contextlib import ExitStack
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]

def backlog_count(root: Path) -> int:
    """Count durable inventory entries, refusing malformed or duplicate IDs before output."""
    items=json.loads((root/'backlog/issues.json').read_text(encoding='utf-8'))
    if not isinstance(items,list) or any(not isinstance(i,dict) or not isinstance(i.get('id'),str) or not i['id'] for i in items):
        raise ValueError('backlog/issues.json must be an array of items with non-empty IDs')
    ids=[i['id'] for i in items]
    if len(set(ids))!=len(ids):
        raise ValueError('backlog/issues.json contains duplicate IDs')
    return len(ids)

def chapter_rows(root, paths, task_count):
    """Read each input exactly once so both output formats use the same snapshot."""
    for source in paths:
        text = source.read_text(encoding='utf-8')
        title = next((line[2:] for line in text.splitlines() if line.startswith('# ')), source.stem)
        ident = 'chapter-' + source.name[:2]
        note = ('> Retained first-pass chapter. Consult docs/16-implementation-status.md and linked receipts '
                'for current evidence.\n\n' if int(source.name[:2]) < 23 else '')
        yield ident, title, note + text, source.relative_to(root).as_posix()
    extra = [
        ('sources', 'Expansion primary-source ledger', 'docs/EXPANSION-SOURCES.md'),
        ('backlog', f'{task_count}-task implementation backlog', 'backlog/INDEX.md'),
        ('handoff', 'Historical local-agent launch prompt', 'handoff/LOCAL-AGENT-PROMPT.md'),
    ]
    for ident, title, name in extra:
        yield ident, title, (root / name).read_text(encoding='utf-8'), name


def write_section(output, ident, path, text):
    output.write(f'\n---\n\n<a id="{ident}"></a>\n\nSource: `{path}`\n\n')
    output.write(text)
    output.write('\n')


def write_markdown(destination, intro, rows, *, keep_bodies):
    """Collect the ToC before touching the destination, without retaining a whole Markdown-only book.

    Keep small copies on the direct section-writer path. Above 1,048,576
    characters, spill Markdown sections to a disposable file, not the destination.
    HTML needs the original chapter text in memory, so never spool it twice.
    """
    chapters = []
    buffered_chars = 0
    with ExitStack() as cleanup:
        body = None
        for ident, title, text, path in rows:
            if body is None and not keep_bodies:
                buffered_chars += len(text)
                if buffered_chars > 1 << 20:
                    body = cleanup.enter_context(tempfile.TemporaryFile(mode='w+', encoding='utf-8'))
                    for index, (old_id, old_title, old_text, old_path) in enumerate(chapters):
                        write_section(body, old_id, old_path, old_text)
                        chapters[index] = (old_id, old_title, None, old_path)
            if body is not None:
                write_section(body, ident, path, text)
                text = None
            chapters.append((ident, title, text, path))
        toc = '\n'.join(f'- [{title}](#{ident})' for ident, title, _, _ in chapters)
        destination.parent.mkdir(parents=True, exist_ok=True)
        with destination.open('w', encoding='utf-8') as output:
            output.write(intro + '## Contents\n\n' + toc + '\n\n')
            if body is None:
                for ident, _, text, path in chapters:
                    write_section(output, ident, path, text)
            else:
                # The spool and destination use identical UTF-8 and platform
                # newline handling. Copy the encoded bytes without decoding
                # the entire snapshot a second time.
                body.seek(0)
                output.flush()
                shutil.copyfileobj(body.buffer, output.buffer, length=64 * 1024)
    return chapters


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--markdown',type=Path,required=True)
    p.add_argument('--html',type=Path)
    args=p.parse_args()
    task_count=backlog_count(ROOT)
    paths=sorted((ROOT/'docs').glob('[0-9][0-9]-*.md'))
    intro=f'''# Loomward
## Research, architecture, thesis and implementation reading copy

This reading copy consolidates {len(paths)} numbered chapters, the source ledger, the {task_count}-item backlog index and the historical local-agent prompt. Counts come from this checkout, not a frozen release label. Detailed issue bodies, source, schemas, experiments and receipts remain in the repository.

**Evidence boundary:** Building this book does not run product tests or qualify a release. Each chapter's claims and measurements retain their own date, revision and platform. Consult `docs/16-implementation-status.md`, `handoff/CHECKPOINT.json` and the linked receipts for implementation status and remaining gates; a generated task count is not a completion count.

Chapters 00-22 preserve the first-pass design and evidence. Historical launch prompts do not override the current repository's `AGENTS.md` or owner decisions. Relative source paths refer to the source checkout.

'''
    chapters = write_markdown(args.markdown, intro, chapter_rows(ROOT, paths, task_count), keep_bodies=bool(args.html))
    if args.html:
        try:import mistune
        except ImportError:raise SystemExit('Markdown built; optional mistune is required for HTML. No dependency was installed.')
        render=mistune.create_markdown(escape=True,plugins=['table','task_lists','strikethrough','url'])
        nav=''.join(f'<a href="#{ident}"><span>{ident.replace("chapter-","")}</span>{html.escape(title)}</a>' for ident,title,_,_ in chapters)
        sections=''.join(f'<section id="{ident}" class="chapter"><div class="source">{html.escape(path)}</div>{render(text)}</section>' for ident,_,text,path in chapters)
        css='''*{box-sizing:border-box}html{scroll-behavior:smooth}body{margin:0;color:#203b33;background:#f6f7f1;font:16px/1.7 system-ui,-apple-system,BlinkMacSystemFont,"Segoe UI",sans-serif}a{color:#286b50;text-decoration-thickness:1px;text-underline-offset:3px}.sidebar{position:fixed;inset:0 auto 0 0;width:288px;background:#183b31;color:#e4efdb;padding:30px 20px;overflow:auto}.sidebar h2{font-size:24px;margin:0 0 8px}.sidebar p{font-size:13px;color:#b7cebc}.sidebar a{display:block;color:#dfebd6;text-decoration:none;font-size:12px;padding:8px;border-radius:4px;line-height:1.4}.sidebar a:hover{background:#305545}.sidebar a span{display:inline-block;min-width:30px;color:#a9ca96}main{margin-left:288px;padding:50px 6vw 100px;max-width:1430px}.cover{border-bottom:2px solid #acbc9e;padding:20px 0 45px}.eyebrow,.source{font-size:12px;letter-spacing:.08em;color:#718568}.cover h1{font-size:clamp(42px,5vw,78px);letter-spacing:-.06em;line-height:1.1;margin:24px 0}.cover h2{font-weight:450;font-size:27px;max-width:730px;line-height:1.35}.status{padding:18px 22px;border:1px solid #c4d3b6;background:#edf3e6;border-radius:10px;max-width:820px}.metrics{display:flex;gap:35px;flex-wrap:wrap;margin:30px 0}.metrics strong{display:block;font-size:30px;color:#294b37}.metrics span{font-size:13px;color:#63755d}.chapter{padding:48px 0;border-bottom:1px solid #d6dfcd;scroll-margin-top:24px}.chapter h1{font-size:34px;line-height:1.25;letter-spacing:-.025em}.chapter h2{margin-top:34px;font-size:24px;line-height:1.35}.chapter h3{font-size:18px;margin-top:28px}.chapter p,.chapter li{max-width:920px}.chapter table{width:100%;border-collapse:collapse;font-size:13px;line-height:1.55;table-layout:auto;background:#fff;margin:20px 0}.chapter th{text-align:left;background:#e5eedc}.chapter th,.chapter td{border:1px solid #d5dfcc;padding:10px 12px;vertical-align:top;overflow-wrap:anywhere}.chapter pre{background:#183b31;color:#e7efdf;padding:20px;border-radius:8px;overflow:auto;font-size:12px;line-height:1.65}.chapter code{font-family:ui-monospace,Consolas,monospace;font-size:.86em;overflow-wrap:anywhere}.chapter p code,.chapter li code{background:#e7edde;padding:2px 4px;border-radius:3px}.chapter blockquote{margin:20px 0;padding:1px 18px;border-left:4px solid #92ab79;background:#eef2e7;color:#51634b}.chapter img{max-width:100%;height:auto}.mobile-toc{display:none}.footer{font-size:13px;color:#61765b;margin-top:40px}@media(max-width:950px){.sidebar{display:none}main{margin:0;padding:30px 5vw}.mobile-toc{display:block;padding:15px;background:#e6eddc;border-radius:8px}.mobile-toc nav{max-height:60vh;overflow:auto}.mobile-toc a{display:block;padding:6px;font-size:13px}.mobile-toc a span{margin-right:10px}.chapter{overflow-wrap:anywhere}.chapter table{font-size:11px}.chapter td,.chapter th{padding:7px}.cover h2{font-size:23px}}@media print{.sidebar,.mobile-toc{display:none}main{margin:0;max-width:none;padding:0}.chapter{break-before:page}.chapter table{font-size:10px}.chapter pre{white-space:pre-wrap;color:#222;background:#eee}.cover{break-after:page}a{color:#222}}'''
        cover=f'''<div class="eyebrow">CONSOLIDATED READING COPY</div><h1>Loomward</h1><h2>A learned workspace companion with explicit evidence, bounded decisions and independent authority.</h2><div class="metrics"><div><strong>{len(paths)}</strong><span>architecture &amp; research chapters</span></div><div><strong>{task_count}</strong><span>dependency-linked local tasks</span></div></div><div class="status"><strong>Reading copy, not a release qualification.</strong> Building this book does not run tests. Chapter measurements retain their own date, revision and platform; consult the implementation status, checkpoint and linked evidence before relying on a capability claim.</div><p>Historical design and launch material is retained as context, not current runtime authority. Source paths refer to the checkout. No external assets are required to read this book.</p>'''
        output=f'<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src \'none\'; style-src \'unsafe-inline\'; img-src data:; base-uri \'none\'; form-action \'none\'"><title>Loomward | Research and architecture</title><style>{css}</style></head><body><aside class="sidebar"><h2>Loomward</h2><p>Architecture &amp; research reading copy</p><nav>{nav}</nav></aside><main><header class="cover">{cover}</header><details class="mobile-toc"><summary>Contents</summary><nav>{nav}</nav></details>{sections}<p class="footer">The project archive contains full source, issue bodies, contracts, tests and receipts. This book distinguishes design targets from executed reference evidence.</p></main></body></html>'
        args.html.parent.mkdir(parents=True,exist_ok=True);args.html.write_text(output,encoding='utf-8')
    print(f'Built {len(chapters)} reading sections: {len(paths)} numbered chapters plus sources/backlog/handoff.')
if __name__=='__main__':main()
