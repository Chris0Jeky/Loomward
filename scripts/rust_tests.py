"""Build the workspace's tests once, then run only the named crates' test programs, several at a time.

`cargo test -p X` resolves other features than a workspace build and rebuilds shared dependencies, and cargo
runs test programs one after another. This keeps one build (the whole workspace, all features: what hosted
CI builds) and spends the saved time on tests. An unaffected crate costs nothing: cargo finds it up to date.
"""
import json
import os
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor,as_completed
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
BUILD=['cargo','test','--locked','--workspace','--all-features','--no-run','--message-format=json-render-diagnostics']
# Its own build folder: these settings differ from a plain `cargo build`, and a switch rebuilds everything.
TARGET=ROOT/'target'/'verify'
TIMES=TARGET/'test-times.json'
SETTINGS={
    'CARGO_TARGET_DIR':str(TARGET),'CARGO_INCREMENTAL':'0','CARGO_PROFILE_DEV_DEBUG':'line-tables-only','CARGO_PROFILE_TEST_DEBUG':'line-tables-only',
    # SQLite's own switch: every sync call is still made and checked, only the disk flush itself is skipped.
    # A flush matters when power fails, which no test can do for real (the power-cut tests simulate it above
    # this layer); a killed process loses nothing. Programs in TARGET are for tests only, never for real data.
    'LIBSQLITE3_FLAGS':'-DSQLITE_NO_SYNC'}
def build_env(env):
    return {**env,**SETTINGS}
def programs(lines):
    """(crate, target name, executable, crate directory) for each test program in cargo's JSON messages."""
    found=[]
    for line in lines:
        if not line.startswith('{'):continue
        m=json.loads(line)
        if m.get('reason')!='compiler-artifact' or not m.get('executable') or not m['profile']['test']:continue
        directory=Path(m['manifest_path']).parent
        found.append((directory.name,m['target']['name'],m['executable'],directory))
    return found
def run_program(program,env):
    crate,target,exe,directory=program
    start=time.monotonic()
    with tempfile.TemporaryFile() as out:
        code=subprocess.run([exe],cwd=directory,env={**env,'CARGO_MANIFEST_DIR':str(directory),'CARGO_PKG_NAME':crate},stdout=out,stderr=subprocess.STDOUT,check=False).returncode
        out.seek(0);text=out.read().decode('utf-8','replace')
    return crate,target,code,time.monotonic()-start,text
def main(crates=None,workers=None):
    """Run the crates' tests (None: every crate). Return 0 only when the build and every program passed."""
    env=build_env(os.environ);start=time.monotonic()
    build=subprocess.run(BUILD,cwd=ROOT,env=env,stdout=subprocess.PIPE,text=True,encoding='utf-8',check=False)
    if build.returncode:print('FAIL test build');return 1
    print(f'built in {time.monotonic()-start:.0f} s',flush=True)
    every=programs(build.stdout.splitlines())
    chosen=[p for p in every if crates is None or p[0] in crates]
    missing=set(crates or ())-{p[0] for p in every}
    if missing or not chosen:print(f'FAIL no test program for {", ".join(sorted(missing)) or "the selection"}');return 1
    try:last=json.loads(TIMES.read_text(encoding='utf-8'))
    except (OSError,ValueError):last={}
    chosen.sort(key=lambda p:-last.get(f'{p[0]} {p[1]}',1e9))  # longest first, so no long program starts last
    failed=[]
    cores=os.cpu_count() or 2;workers=workers or max(1,min(4,cores//4))
    # Each program gets its share of the cores: full thread counts side by side starve the deadline tests.
    env={'RUST_TEST_THREADS':str(max(2,cores//workers)),**env}
    with ThreadPoolExecutor(workers) as pool:
        for done in as_completed([pool.submit(run_program,p,env) for p in chosen]):
            crate,target,code,seconds,text=done.result();last[f'{crate} {target}']=round(seconds,1)
            tail=[l for l in text.splitlines() if l.startswith('test result:')]
            print(f'{"FAIL" if code else "ok"} {crate} {target} {seconds:.1f} s {tail[-1] if tail else "no result line"}',flush=True)
            if code or not tail:failed.append(f'{crate} {target}');print(text,flush=True)
    TIMES.write_text(json.dumps(last,indent=1),encoding='utf-8')
    print(f'{len(chosen)} of {len(every)} test programs in {time.monotonic()-start:.0f} s'+(f'; FAILED: {", ".join(failed)}' if failed else ''),flush=True)
    return 1 if failed else 0
if __name__=='__main__':raise SystemExit(main(sys.argv[1:] or None))
