"""Choose the hosted CI jobs a pull request needs, from the same change scope as `verify.py --changed`.

  python scripts/ci_plan.py BASE [--all]   print `job=true|false` lines for $GITHUB_OUTPUT; reasons on stderr

Only pull requests are narrowed: a push to main and a manual run pass --all. Anything unknown, any error, and
any file the workflow itself runs selects every job. The python job always runs, so it has no line here.
"""
import sys
from pathlib import Path
sys.path.insert(0,str(Path(__file__).resolve().parent))
import verify
JOBS=('native','catalog','desktop','app','live')
DESKTOP_CRATES={'loomward-protocol','loomward-http','loomward-service','loomward-broker','loomward-mcp'}  # native/Cargo.toml, scripts/build_broker.py
LIVE_CRATES={'loomward-http','loomward-broker'}  # the programs scripts/test_app.py --live-serve builds and starts
WORKFLOW_FILES=('scripts/ci_plan.py','scripts/verify.py','scripts/rust_tests.py')
def jobs_for(scope,changed,workflow):
    """{job: needed}. scope: verify.Scope or None (unknown); workflow: ci.yml's text."""
    own=[f for f in changed if f.startswith('.github/') or f in WORKFLOW_FILES or (f.startswith('scripts/') and f in workflow)]
    if scope is None or scope.full or own:return dict.fromkeys(JOBS,True)
    crates=set(scope.crates);app=any(f.startswith(('app/','scripts/test_app')) for f in changed)
    return {'native':bool(crates),'catalog':'loomward-catalog' in crates,'app':app,'live':app or bool(crates&LIVE_CRATES),
            'desktop':app or bool(crates&DESKTOP_CRATES) or any(f.startswith(('native/','packaging/')) or f=='LICENSE' for f in changed)}
def plan(base,gather=verify.gather_scope,root=verify.ROOT):
    """(jobs, reasons). Never raises: a failure to decide selects everything."""
    try:
        scope,why=gather(base)
        if scope is None:return dict.fromkeys(JOBS,True),[f'everything: {why}']
        return jobs_for(scope,scope.changed,(Path(root)/'.github/workflows/ci.yml').read_text(encoding='utf-8')),list(scope.reasons)
    except Exception as e:return dict.fromkeys(JOBS,True),[f'everything: {e!r}']  # noqa: BLE001 - fail safe
def main(argv):
    jobs,reasons=(dict.fromkeys(JOBS,True),['everything: not a pull request']) if '--all' in argv or not argv else plan(argv[0])
    print('\n'.join(reasons),file=sys.stderr)
    for job,needed in jobs.items():print(f'{job}={str(needed).lower()}')
    return 0
if __name__=='__main__':raise SystemExit(main(sys.argv[1:]))
