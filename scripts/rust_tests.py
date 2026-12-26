"""Build the workspace's tests once, then run only the named crates' test programs, several at a time.

`cargo test -p X` resolves other features than a workspace build and rebuilds shared dependencies, and cargo
runs test programs one after another. This keeps one build (the whole workspace, all features: what hosted
CI builds) and spends the saved time on tests. An unaffected crate costs nothing: cargo finds it up to date.

  py -3 scripts/rust_tests.py [--first=CRATE,...] [CRATE | CRATE:TEST,TEST ...]   (no crate: all of them)

--first runs those crates before the others and stops there when one fails: the quickest useful answer.
CRATE:TEST runs only the named tests of that crate.

A test that fails only because the engine's own time limit ran out (DeadlineExceeded), or only its own check of
how long it took, runs once more, alone, and the result says so: a busy PC is not a defect. Nothing else is repeated, and never a test of code that
moves or deletes files. Unclassified failures (including transcripts over 1 MiB) never retry.
Pass requires one consistent libtest summary; an exact retry must also name every recovered test.
Complete failure output is retained. Hosted CI repeats nothing.
"""
import codecs
from dataclasses import dataclass
import json
import os
import re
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
# libtest prints one terminal summary per executable, including for a filtered-out test target.
# Only lines participating in this protocol need decoding; do not mirror the entire transcript in RAM.
SUMMARY=re.compile(rb'test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; \d+ ignored; \d+ measured; \d+ filtered out(?:; finished in [0-9.]+s)?')
CASE=re.compile(rb'test (\S+) (?:- should panic )?\.\.\. (ok|FAILED)')
BLOCK=64*1024
RETRY_LIMIT=1024*1024  # never retry a failure we cannot classify; still print the complete diagnostic

@dataclass
class Receipt:
    line:str=''
    status:bytes=b''
    passed:int=0
    failed:int=0
    bad:bool=False
    saw_failed:bool=False

    def clean(self):
        return not self.bad and self.status==b'ok' and self.failed==0 and not self.saw_failed

def records(stream,info):
    """Yield only complete libtest protocol candidates; skip stretches of diagnostic bytes in C."""
    carry=b'';skipping=False;stream.seek(0)
    while chunk:=stream.read(BLOCK):
        if skipping:
            end=chunk.find(b'\n')
            if end<0:continue
            chunk=chunk[end+1:];skipping=False
        data=carry+chunk;last=data.rfind(b'\n')
        if last>=0:
            at=0 if data.startswith(b'test ') else data.find(b'\ntest ',0,last)
            while at>=0:
                if data[at:at+1]==b'\n':at+=1
                end=data.index(b'\n',at,last+1)
                if end-at<=BLOCK:yield data[at:end].removesuffix(b'\r')
                else:info.bad=True
                at=data.find(b'\ntest ',end,last)
        carry=data[last+1:]
        if len(carry)>BLOCK:
            if carry.startswith(b'test '):info.bad=True
            carry=b'';skipping=True
    if carry.startswith(b'test '):yield carry.removesuffix(b'\r')

def receipt(stream,tests):
    result=Receipt();seen=set()
    exact='--exact' in tests
    wanted=set(tests)-{'--exact'}
    for line in records(stream,result):
        if line.startswith(b'test result:'):
            match=SUMMARY.fullmatch(line)
            if result.line or not match:result.bad=True
            result.line=line.decode('utf-8','replace')
            if match and max(len(match[2]),len(match[3]))<=12:
                result.status=match[1];result.passed=int(match[2]);result.failed=int(match[3])
            elif match:result.bad=True
        elif line.startswith(b'test '):
            case=CASE.fullmatch(line)
            if case and case[2]==b'FAILED':result.saw_failed=True
            if case and case[2]==b'ok' and wanted:
                full=case[1].decode('utf-8','replace');name=full if exact else full.rsplit('::',1)[-1]
                if name in wanted:seen.add(name)
    return result,seen

def show_log(stream):
    stream.seek(0)
    decoder=codecs.getincrementaldecoder('utf-8')('replace')
    while data:=stream.read(BLOCK):sys.stdout.write(decoder.decode(data))
    print(decoder.decode(b'',final=True),flush=True)

def run_program(program,env,tests=()):
    crate,target,exe,directory=program
    start=time.monotonic();out=tempfile.TemporaryFile()
    try:
        code=subprocess.run([exe,*tests],cwd=directory,env={**env,'CARGO_MANIFEST_DIR':str(directory),'CARGO_PKG_NAME':crate},stdout=out,stderr=subprocess.STDOUT,check=False).returncode
        info,seen=receipt(out,tests)
        if (code==0 and info.clean() and ('--exact' not in tests or
                (info.passed==len(tests)-1 and seen==set(tests)-{'--exact'}))):
            out.close()
            return crate,target,code,time.monotonic()-start,info,seen,None
        return crate,target,code,time.monotonic()-start,info,seen,out
    except BaseException:
        out.close();raise
# Never repeated, whatever the failure says: tests of code that writes, copies, moves or deletes files. That is
# these crates, every service test outside its general `tests` module, and any test with one of these words.
EFFECT_CRATES={'loomward-windows','loomward-operations','loomward-backup','loomward-shell','loomward-lab'}
EFFECT_TESTS=re.compile(r'copy|copie|backup|crash|forget|reclaim|duplicate|delet|remov|restor|effect|mov[ei]|diagnostic|export|replac|save|writes|renam')
def only_slow(block):
    """Whether a failed test's output shows nothing but lost time: the engine's limit, or its own `elapsed() <` check.

    A check with a message of its own does not count: in a wait loop it says something never happened."""
    if 'code: DeadlineExceeded' in block:return True
    at=re.findall(r'panicked at (.+\.rs):(\d+):\d+:$',block,re.M)
    if len(at)!=1:return False
    try:lines=(ROOT/at[0][0]).read_text(encoding='utf-8').splitlines()
    except OSError:return False
    line=int(at[0][1]);return bool(re.match(r'\s*assert!\(\s*\w+\.elapsed\(\) < [\w:]+\(\w+\)(,?\s*\)|,\s*"\{:\?\}")','\n'.join(lines[line-1:line+3])))
def timed_out(crate,text):
    """The failed tests when every one of them only ran out of time and may be repeated; else none."""
    names=re.findall(r'^test (\S+) (?:- should panic )?\.\.\. FAILED$',text,re.M)
    blocks=dict(re.findall(r'^---- (\S+) stdout ----\n(.*?)(?=^---- |^failures:|\Z)',text,re.M|re.S))
    total=re.search(r'^test result: FAILED\. \d+ passed; (\d+) failed',text,re.M)
    if not names or not total or int(total[1])!=len(names) or crate in EFFECT_CRATES:return []
    ok=all(only_slow(blocks.get(n,'')) and not EFFECT_TESTS.search(n.lower()) and (crate!='loomward-service' or n.startswith('tests::')) for n in names)
    return names if ok else []
def parse(args):
    """({crate: its test names, () for all} or None for every crate, the crates to run first)."""
    first=[c for a in args if a.startswith('--first=') for c in a[8:].split(',') if c]
    crates={c:tuple(t.split(',')) if t else () for c,_,t in (a.partition(':') for a in args if not a.startswith('--first='))}
    return crates or None,first
def main(crates=None,workers=None,first=()):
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
    failed=[];late=[]
    cores=os.cpu_count() or 2;workers=workers or max(1,min(4,cores//4))
    # Each program gets its share of the cores: full thread counts side by side starve the deadline tests.
    env={'RUST_TEST_THREADS':str(max(2,cores//workers)),**env}
    crates=crates or {};ran=0;unseen={c:set(t) for c,t in crates.items() if t}
    stages=[s for s in ([p for p in chosen if p[0] in first],[p for p in chosen if p[0] not in first]) if s]
    for stage in stages:
        if failed:print(f'STOP: {len(chosen)-ran} test programs of other crates not run, because the changed crate failed',flush=True);break
        with ThreadPoolExecutor(workers) as pool:
            jobs={pool.submit(run_program,p,env,crates.get(p[0],())):p for p in stage}
            for done in as_completed(jobs):
                crate,target,code,seconds,info,seen,log=done.result();ran+=1
                if crate in unseen:unseen[crate]-=seen
                else:last[f'{crate} {target}']=round(seconds,1)
                bad=code!=0 or not info.clean()
                print(f'{"FAIL" if bad else "ok"} {crate} {target} {seconds:.1f} s {info.line or "no result line"}',flush=True)
                if bad:
                    failed.append(f'{crate} {target}')
                    with log:
                        size=log.seek(0,os.SEEK_END)
                        if code and not info.bad and info.status==b'FAILED' and size<=RETRY_LIMIT:
                            log.seek(0);names=timed_out(crate,log.read().decode('utf-8','replace').replace('\r\n','\n'))
                            if names:late.append((jobs[done],names))
                        elif size>RETRY_LIMIT:
                            print('Not eligible for automatic timing retry: transcript exceeds 1 MiB.',flush=True)
                        show_log(log)
        for program,names in late:
            crate,target,code,seconds,info,seen,log=run_program(program,{**env,'RUST_TEST_THREADS':'1'},('--exact',*names))
            if code or not info.clean() or info.passed!=len(names) or seen!=set(names):
                print(f'FAIL {crate} {target} again, alone: exact retry receipt did not match',flush=True)
                if log is not None:
                    with log:show_log(log)
                continue
            failed.remove(f'{crate} {target}')
            if crate in unseen:unseen[crate]-={n.rsplit('::',1)[-1] for n in seen}
            print(f'BUSY PC: {crate} {target} ran out of time, then passed alone in {seconds:.1f} s: {", ".join(names)}',flush=True)
        late.clear()
    if not failed:
        for c,names in unseen.items():
            if names:failed.append(f'{c}: did not run {", ".join(sorted(names))}');print(f'FAIL {failed[-1]}',flush=True)
    TIMES.write_text(json.dumps(last,indent=1),encoding='utf-8')
    print(f'{ran} of {len(every)} test programs in {time.monotonic()-start:.0f} s'+(f'; FAILED: {", ".join(failed)}' if failed else ''),flush=True)
    return 1 if failed else 0
if __name__=='__main__':
    selected,early=parse(sys.argv[1:]);raise SystemExit(main(selected,first=early))
