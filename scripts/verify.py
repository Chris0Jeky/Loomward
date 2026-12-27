"""Run available verification gates; missing native tools are never called a pass.

Flags:
  --require-native  fail the run when cargo is missing
  --app             also run the Svelte app in app/: check, unit tests, build, then the
                    Playwright e2e (scripts/test_app.py), stopping at the first failure;
                    reports UNVERIFIED when Node/npm or app/node_modules is missing, and
                    UNVERIFIED for only the e2e when the Playwright package or its Chromium
                    is missing (#154, #186, #431). An explicit --app request returns
                    status 2 if any required app leg is unverified; executed failures
                    return 1 and take precedence. Plain verification keeps app optional.
  --changed [BASE]  the local loop (#1016): format, lint, and test just what a diff (BASE...HEAD plus
                    uncommitted and untracked files; default origin/main) can affect: its crates and
                    every crate that depends on them, the Python suite when a Python input changed, the
                    app's check and unit tests when app/ or contracts/ changed. Runs every crate when it
                    cannot attribute a change or the change can move or delete files. Builds in
                    target/verify without disk flushes (scripts/rust_tests.py). Not run: doctests, the
                    browser tests, native/, live HTTP. Hosted CI and main run those.
"""
import argparse
from collections import defaultdict
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path, PurePath
from typing import NamedTuple
sys.path.insert(0,str(Path(__file__).resolve().parent))
import rust_tests
ROOT=Path(__file__).resolve().parents[1]
# --- --changed scope selection (#1016). Pure functions first; the I/O is gather_scope. ---
FALLBACK_DIRS=('contracts/','fixtures/','schemas/','.cargo/')  # read by crates from outside any crate
FALLBACK_FILES=('Cargo.toml','Cargo.lock','rustfmt.toml','.rustfmt.toml','clippy.toml','.clippy.toml')
INERT_DIRS=('app/','backlog/','bucket/','docs/','evidence/','experiments/','handoff/','native/','packaging/','python/','scripts/','tests/','.github/','.agent-harness/')
PYTHON_DIRS=('python/','tests/','fixtures/','contracts/','scripts/','schemas/','backlog/','docs/','native/','packaging/','handoff/','app/','.github/','evidence/')  # the Python tests read these (grep, 2026-10-30; .github/ workflows, actions and release notes, evidence/v3)
PYTHON_FILES=('pyproject.toml',)
INERT_FILES=('LICENSE','MANIFEST.sha256','.gitignore','pyproject.toml')  # with the root *.md files; any other root file is unknown
STRING=re.compile(r'"((?:[^"\\\n]|\\.)*)"')
TEST_FN=re.compile(r'^(?P<i>[ \t]*)#\[test\]\n(?:(?P=i)#\[.*\n)*(?P=i)fn (?P<name>\w+)\([^\n]*(?<!\})\n.*?^(?P=i)\}$',re.M|re.S)  # rustfmt closes a function at its own indent; a one-line `fn a() {}` is left alone, or it would swallow the next one
TREE_SCAN=re.compile(r'\.parent\(\)\s*\.unwrap\(\)\s*\.parent\(\)|join\("\.\./\.\."\)')
PY_CALL=re.compile(r'Command::new\("(?:py|python3?)"\)')
# Code that moves, deletes or fences the user's files. A change here runs every crate, whatever the graph says.
EFFECT_PATHS=('crates/loomward-operations/','crates/loomward-windows/','crates/loomward-shell/','crates/loomward-backup/','crates/loomward-lab/','crates/loomward-service/src/copy','crates/loomward-service/src/reclaim','crates/loomward-service/src/paths.rs','crates/loomward-service/src/lab.rs','crates/loomward-service/src/backups','crates/loomward-service/src/lib.rs','crates/loomward-service/Cargo.toml')  # lib.rs holds the gate on personal copies (copy_effect_gated); Cargo.toml enables the copy code
EFFECT_CALL=re.compile(r'\b(?:remove_file|remove_dir(?:_all)?|fs::rename|fs::copy|fs::hard_link|MoveFile\w*|DeleteFile\w*|RemoveDirectory\w*|ReplaceFile\w*|CopyFile\w*|SetFileInformationByHandle|NtSetInformationFile|SHFileOperation\w*|IFileOperation|set_len)\b')
class Scope(NamedTuple):
    full:bool;crates:tuple;reasons:tuple;python:tuple;native:bool;scanners:tuple;changed:tuple=();owners:tuple=();only:tuple=()  # owners: crates holding a changed file; only: (crate, test names) when just its tree-scanning tests are needed
def norm_ref(text):
    return re.sub(r'^(?:\.{1,2}/|/)+','',text.replace('\\','/'))
def scan_sources(texts):
    """Return (path-like string literals, tests that read the workspace tree, shells out to Python) for one crate's .rs texts.
    The middle value is a tuple of test names, or True when some tree read is not inside a #[test] function.
    ponytail: a text heuristic, not a Rust parser; a path built at run time from pieces that
    are not literals is invisible to it. Hosted CI runs the whole workspace and is the backstop."""
    lits=set();scans=();py=False
    for text in texts:
        for raw in STRING.findall(text):
            # Normalisation only replaces backslashes and strips leading path prefixes. It cannot
            # remove spaces, increase length or make a path separator from an ordinary identifier.
            if len(raw)<=2 or ' ' in raw or ('/' not in raw and '.' not in raw and '\\' not in raw):continue
            ref=norm_ref(raw) if raw.startswith(('.','/')) or '\\' in raw else raw
            if len(ref)>2 and ('/' in ref or '.' in ref):lits.add(ref)
        if 'read_dir' in text and TREE_SCAN.search(text):scans=merge_scans(scans,scanning_tests(text))
        py=py or bool(PY_CALL.search(text))
    return lits,scans,py
def scanning_tests(text):
    """Names of the #[test] functions that read the workspace tree, or True when that happens outside one."""
    found=[];rest=text
    for m in TEST_FN.finditer(text):
        if TREE_SCAN.search(m.group(0)):found.append(m.group('name'));rest=rest.replace(m.group(0),'')
    return True if TREE_SCAN.search(rest) else tuple(found)
def merge_scans(a,b):
    return True if a is True or b is True else a+b
def names(lits,path):
    """True when a literal from a crate can be the file or a directory holding it."""
    return any(path==l or ('/' in l and (path.endswith('/'+l) or path.startswith(l.rstrip('/')+'/'))) for l in lits)
def reader_index(reads):
    """Index the exact, path-prefix and path-suffix cases of names() once per scope."""
    exact=defaultdict(set);prefix=defaultdict(set);suffix=defaultdict(set)
    for crate,(lits,_,_) in reads.items():
        for literal in lits:
            exact[literal].add(crate)
            if '/' in literal:
                prefix[literal.rstrip('/')].add(crate)
                suffix[literal].add(crate)
    return exact,prefix,suffix

def indexed_readers(index,path):
    """All reader crates, matching only complete path component boundaries."""
    exact,prefix,suffix=index
    found=set(exact.get(path,()))
    for at,char in enumerate(path):
        if char=='/':
            found.update(prefix.get(path[:at],()))
            found.update(suffix.get(path[at+1:],()))
    return found

def effect_path(path,text):
    """True when a changed Rust file can move or delete files. text is None for a file that is gone: that counts."""
    if path.startswith(EFFECT_PATHS):return True
    if not path.startswith('crates/') or not path.endswith('.rs') or '/tests/' in path or path.endswith('tests.rs'):return False
    return text is None or bool(EFFECT_CALL.search(text))
def select_scope(changed,packages,workspace_root,reads,effects=()):
    """Map changed repo-relative files to workspace crates and close over dependents.

    A dependent is affected through normal and build dependencies at any depth. A dev-dependency reaches
    only the crate that declares it: its tests use the changed crate, its own dependents never link it.
    effects: the changed files that can move or delete files; any of them selects the whole workspace.

    Only a crate that owns a changed file has its dependents added: a crate that merely reads
    the file from disk (readers, tree scanners) sees the change itself, and its dependents do not.

    packages: `cargo metadata --no-deps` packages; reads: {crate: scan_sources(...)}."""
    changed=tuple(changed)
    root=PurePath(workspace_root)
    dirs={PurePath(p['manifest_path']).parent.relative_to(root).as_posix():p['name'] for p in packages}
    members=set(dirs.values());rdeps={n:set() for n in members};testers={n:set() for n in members}
    for p in packages:
        for d in p['dependencies']:
            if d.get('path') and d['name'] in members:(testers if d.get('kind')=='dev' else rdeps)[d['name']].add(p['name'])
    scanners=tuple(sorted(n for n,r in reads.items() if r[1]));pyrunners=sorted(n for n,r in reads.items() if r[2])
    seeds=set();extra=set();why=[];full=[];python=[];native=False;rust_text=False
    # A few direct lookups cost less than building an index for a tiny diff.
    indexed=reader_index(reads) if len(changed)>=4 else None
    ordered_dirs=sorted(dirs,key=len,reverse=True)
    for f in (c.replace('\\','/') for c in changed):
        if f.startswith(PYTHON_DIRS) or f in PYTHON_FILES:python.append(f)
        native=native or f.startswith('native/')
        rust_text=rust_text or f.endswith(('.rs','Cargo.toml'))
        owner=next((dirs[d] for d in ordered_dirs if f.startswith(d+'/')),None)
        found=indexed_readers(indexed,f) if indexed is not None else {n for n,r in reads.items() if names(r[0],f)}
        readers=sorted(found-{owner})+(pyrunners if f.startswith('python/') else [])
        if f in effects:full.append(f'{f}: can move or delete files')
        if owner:seeds.add(owner);why.append(f'{f} -> crate {owner}')
        elif f.startswith('crates/'):full.append(f'{f}: inside crates/ but in no workspace member')
        elif f in FALLBACK_FILES or f.startswith(FALLBACK_DIRS) or f.startswith('rust-toolchain'):full.append(f'{f}: shared build or data input')
        elif readers:why.append(f'{f} -> read by crate {", ".join(readers)}')
        elif f.startswith(INERT_DIRS) or f in INERT_FILES or ('/' not in f and f.endswith('.md')):why.append(f'{f} -> no crate reads it')
        else:full.append(f'{f}: cannot attribute this path to a crate')
        if owner and readers:why.append(f'{f} -> also read by crate {", ".join(readers)}')
        extra.update(readers)
    if scanners and (seeds or extra or rust_text):
        why.append('tree-scanning tests always join a Rust change: '+', '.join(scanners))
    owners=tuple(sorted(seeds));todo=list(seeds)
    while todo:
        for dep in rdeps[todo.pop()]:
            if dep not in seeds:seeds.add(dep);todo.append(dep)
    for crate in seeds:extra|=testers[crate]
    joined=set(scanners) if scanners and (seeds or extra or rust_text) else set()
    only=() if full else tuple((c,reads[c][1]) for c in sorted(joined-seeds-extra) if reads[c][1] is not True)
    return Scope(bool(full),tuple(sorted(members if full else seeds|extra|joined)),tuple(full+why),tuple(python),native,scanners,tuple(changed),owners,only)
def git_paths(raw):
    """Git -z emits verbatim slash-separated paths, not quoted display names."""
    if not raw:return []
    if not raw.endswith(b'\0'):raise ValueError('Git path inventory was not NUL-terminated')
    files=raw[:-1].decode('utf-8').split('\0')
    # Literal POSIX backslashes and control characters are not Windows separators
    # or safe diagnostic text. An ambiguous/undecodable inventory selects all jobs.
    if any(not f or f.startswith('/') or '\\' in f or
           any(ord(c)<32 or ord(c)==127 for c in f) or
           any(part in ('','.','..') for part in f.split('/')) for f in files):
        raise ValueError('Git path inventory contains an unsupported path')
    return files

def crate_source_texts(root,workspace):
    """Walk exactly the crate's Rust source tree, pruning build targets before descent."""
    def fail(error):
        raise error
    def rust_name(name):
        return (name.lower() if os.name=='nt' else name).endswith('.rs')
    for directory,dirs,files in os.walk(root,topdown=True,onerror=fail,followlinks=False):
        dirs[:]=sorted(d for d in dirs if d!='target')
        # The old reader failed closed on a directory named like a Rust file.
        if any(rust_name(d) for d in dirs):raise ValueError('directory named like a Rust source file')
        for name in sorted(files):
            if rust_name(name):
                path=Path(directory)/name
                if path.is_symlink():path.resolve().relative_to(workspace)
                yield path.read_text(encoding='utf-8',errors='replace')

def gather_scope(base,run=subprocess.run,root=ROOT):
    """Real I/O for --changed: returns (Scope, None) or (None, why the scope could not be computed)."""
    def out(cmd):
        r=run(cmd,cwd=root,capture_output=True,check=False)
        if r.returncode:raise RuntimeError(f'{" ".join(cmd[:2])} failed: {(r.stderr or b"").decode("utf-8",errors="replace").strip()[:200]}')
        return r.stdout
    try:
        files=set(git_paths(out(['git','diff','--no-renames','--name-only','-z',f'{base}...HEAD'])))
        files|=set(git_paths(out(['git','diff','--no-renames','--name-only','-z','HEAD'])))|set(git_paths(out(['git','ls-files','--others','--exclude-standard','-z'])))
        meta=json.loads(out(['cargo','metadata','--no-deps','--format-version','1']).decode('utf-8'))
        workspace=Path(meta['workspace_root']).resolve()
        if workspace!=Path(root).resolve():raise ValueError('cargo metadata names a different workspace')
        reads={}
        for p in meta['packages']:
            d=Path(p['manifest_path']).parent
            d.resolve().relative_to(workspace)
            reads[p['name']]=scan_sources(crate_source_texts(d,workspace))
        files=sorted(files)
        def text(f):
            try:return (Path(root)/f).read_text(encoding='utf-8',errors='replace')
            except OSError:return None
        effects={f for f in files if effect_path(f,text(f) if f.endswith('.rs') else '')}
        return select_scope(files,meta['packages'],meta['workspace_root'],reads,effects),None
    except (RuntimeError,OSError,ValueError,KeyError) as e:return None,str(e)
def scope_summary(scope,base,why=None):
    """Lines that state exactly what a --changed run covered; a selection is never called the workspace."""
    if scope is None:return [f'SCOPE full workspace and Python suite (cannot compute the change scope: {why})']
    lines=[f'SELECTION against {base}:']+['  '+r for r in scope.reasons]
    python='Python suite: '+(f'ran (Python input changed: {", ".join(scope.python[:3])}{", ..." if len(scope.python)>3 else ""})' if scope.python else 'not run (no changed file is a Python input)')
    if scope.full:lines.append('SCOPE Rust: full workspace (fallback above); '+python)
    else:
        lines.append(f'SCOPE Rust: selected crates only ({", ".join(scope.crates) or "none"}); hosted CI runs every job the change can affect. '+python)
    if scope.native:lines.append('native/ changed; native was not run (excluded from the workspace)')
    return lines
def playwright_gap():
    """Why the Playwright e2e cannot run, or None when the package and its bundled Chromium are present."""
    if importlib.util.find_spec('playwright') is None:return 'the Python playwright package is not installed (py -3 -m pip install playwright)'
    probe=subprocess.run([sys.executable,'-c','import sys\nfrom playwright.sync_api import sync_playwright\nwith sync_playwright() as p:sys.stdout.write(p.chromium.executable_path)'],capture_output=True,text=True,check=False)
    if probe.returncode:return 'Playwright could not start (py -3 -m playwright install chromium)'
    if not os.path.exists(probe.stdout.strip()):return 'the Chromium browser for Playwright is not installed (py -3 -m playwright install chromium)'
    return None
def app_legs(root,which,isdir,e2e_gap):
    """Return (legs, notes): legs run in order; notes are UNVERIFIED lines printed instead of skipped legs."""
    npm=which('npm.cmd' if os.name=='nt' else 'npm')
    if not npm or not which('node'):return [],['UNVERIFIED Svelte app: Node or npm is missing; no app success is claimed']
    if not isdir(root/'app'/'node_modules'):return [],['UNVERIFIED Svelte app: app/node_modules is missing (run `npm ci --prefix app`); no app success is claimed']
    legs=[('Svelte app check',[npm,'--prefix','app','run','check']),('Svelte app unit tests',[npm,'--prefix','app','run','test']),('Svelte app build',[npm,'--prefix','app','run','build'])]
    gap=e2e_gap()
    if gap:return legs,[f'UNVERIFIED Svelte app e2e: {gap}; no e2e success is claimed']
    return legs+[('Svelte app Playwright e2e',[sys.executable,'scripts/test_app.py'])],[]
def run_app(legs,run,env):
    """Run the app legs in order and stop at the first failure; True when every leg passed."""
    for name,command in legs:
        print('\nRUN '+name,flush=True)
        if run(command,cwd=ROOT,env=env,check=False).returncode:
            print('FAIL '+name,flush=True);print('STOP Svelte app legs after the first failure',flush=True);return False
        print('PASS '+name,flush=True)
    return True
def main(argv=None,*,which=shutil.which,run=subprocess.run,isdir=os.path.isdir,e2e_gap=playwright_gap,scope_for=gather_scope):
    p=argparse.ArgumentParser();p.add_argument('--require-native',action='store_true');p.add_argument('--app',action='store_true',help='require Svelte app checks, build and Playwright e2e; exit 2 if unverified')
    p.add_argument('--changed',nargs='?',const='origin/main',metavar='BASE',help='local loop: only the crates BASE...HEAD (default origin/main) can affect; hosted CI on main runs the whole workspace');a=p.parse_args(argv)
    env=dict(os.environ,PYTHONPATH=str(ROOT/'python'));failed=False
    commands=[('Python suite',[sys.executable,'-m','unittest','discover','-s','tests'])]
    scope=why=None;summary=[]
    if a.changed and which('cargo'):
        scope,why=scope_for(a.changed);summary=scope_summary(scope,a.changed,why)
        for line in summary:print(line,flush=True)
    if scope and not scope.python:commands=[]
    loop_env=rust_tests.build_env(env)
    if which('cargo'):
        if a.changed:
            crates=() if scope is None or scope.full else scope.crates
            only=dict(scope.only) if scope else {}
            chosen=[f'{c}:{",".join(only[c])}' if c in only else c for c in crates]
            first=[f'--first={",".join(scope.owners)}'] if scope and scope.owners else []
            commands.append(('Rust format (whole workspace)',['cargo','fmt','--all','--','--check']))
            if scope is None or scope.full or crates:commands.extend([
                ('Rust lint (whole workspace)',['cargo','clippy','--locked','--workspace','--all-targets','--all-features','--','-D','warnings']),
                ('Rust unit tests ('+(f'{len(crates)} selected crates' if crates else 'whole workspace')+')',[sys.executable,'scripts/rust_tests.py',*first,*chosen])])
        else:commands.extend([('Rust format',['cargo','fmt','--all','--','--check']),('Rust unit tests',['cargo','test','--workspace','--no-fail-fast']),('Rust lint',['cargo','clippy','--workspace','--all-targets','--','-D','warnings'])])
    else:
        print('UNVERIFIED Rust: cargo is missing; no native success is claimed',flush=True)
        failed=a.require_native
    legs,notes=app_legs(ROOT,which,isdir,e2e_gap) if a.app else ([],[])
    if not a.app and a.changed and (scope is None or any(f.startswith(('app/','contracts/')) for f in scope.changed)):
        legs,notes=app_legs(ROOT,which,isdir,lambda:'not part of --changed')
        legs=legs[:2]  # check and unit tests; the build and the browser tests are hosted CI's
        if legs:notes=[]
    for line in notes:print(line,flush=True)
    for name,command in commands:
        print('\nRUN '+name,flush=True)
        result=run(command,cwd=ROOT,env=loop_env if a.changed else env,check=False)
        if result.returncode:failed=True;print('FAIL '+name,flush=True)
        else:print('PASS '+name,flush=True)
    if not run_app(legs,run,env):failed=True
    if summary:print('\n'+'\n'.join(l for l in summary if l.startswith(('SCOPE','native/'))),flush=True)  # restate the scope last so a log tail cannot read as a full pass
    # Missing optional Rust does not fail plain verification. An explicitly requested
    # app gate is different: successful available legs do not qualify the missing legs.
    return 1 if failed else (2 if notes else 0)
if __name__=='__main__':raise SystemExit(main())
