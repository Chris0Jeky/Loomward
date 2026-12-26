"""Linux differential benchmark of the real rust_tests.py coordinator, not a Cargo/Rust build.

Run from the checkout: python3 experiments/evaluation/rust_runner_receipts.py --pairs 5
Python executables stand in for Cargo and four libtest programs; the runner CLI/worker pool,
stdio redirection, timings, temp files and success/failure paths are real.
"""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
BASE = '73de16587924c53f4adbe88a8077c8bcff5b9392'
WORKER = """import os, sys
from pathlib import Path
name = Path(sys.argv[0]).name
with open(os.environ['VISITS'], 'a') as f: print(name, file=f)
data = (b'synthetic diagnostic ' + b'x'*1003 + b'\\n')
for i in range(int(os.environ['NOISE_MIB'])):
    sys.stdout.buffer.write(data * 1023)
sys.stdout.buffer.flush()
print('test tests::' + name + ' ... ok')
result = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'
if name=='first' and os.environ.get('FAULT')=='contradiction':
    result = result.replace('ok.', 'FAILED.').replace('0 failed', '1 failed')
print(result)
"""
CARGO = """import json,os
from pathlib import Path
root=Path(os.environ['FIXTURE'])
for crate,target in [('primary','first'),('primary','second'),('dependent','third'),('dependent','fourth')]:
    print(json.dumps(dict(reason='compiler-artifact',executable=str(root/'bin'/target),
          profile=dict(test=True),target=dict(name=target),manifest_path=str(root/crate/'Cargo.toml'))))
"""
MONITOR = """import json,os,resource,runpy,sys,time
target=sys.argv.pop(1);start=time.monotonic()
try:runpy.run_path(target,run_name='__main__')
except SystemExit as ex:code=ex.code
r=resource.getrusage(resource.RUSAGE_SELF)
with open(os.environ['METRICS'],'w') as f:json.dump(dict(wall_s=time.monotonic()-start,cpu_s=r.ru_utime+r.ru_stime,rss_kib=r.ru_maxrss),f)
sys.exit(code)
"""


def run(root, runner, mib, fault=''):
    visits = root/'visits'
    visits.write_text('')
    receipt = root/'metric.json'
    env = dict(os.environ, PATH=str(root/'bin')+os.pathsep+os.environ['PATH'], FIXTURE=str(root),
               VISITS=str(visits), METRICS=str(receipt), NOISE_MIB=str(mib), FAULT=fault)
    proc = subprocess.run([sys.executable, '-c', MONITOR, str(runner), '--first=primary', 'primary', 'dependent'],
                          env=env, capture_output=True, text=True)
    stages = visits.read_text().splitlines()
    if not fault:
        assert proc.returncode == 0 and '4 of 4 test programs' in proc.stdout, (proc.returncode,proc.stdout[-500:],proc.stderr)
        assert sorted(stages[:2]) == ['first','second'] and sorted(stages[2:]) == ['fourth','third'], stages
    return dict(**json.loads(receipt.read_text()), code=proc.returncode, programs=len(stages))


def main():
    opts = argparse.ArgumentParser(description=__doc__)
    opts.add_argument('--base-ref',default=BASE); opts.add_argument('--pairs',type=int,default=5)
    opts.add_argument('--mib',type=int,default=24); args=opts.parse_args()
    if not sys.platform.startswith('linux'):raise SystemExit('Linux resource counters and executable fixtures required.')
    if args.pairs<1 or not 0<args.mib<=128:raise SystemExit('pairs >=1; mib in 1..128')
    with tempfile.TemporaryDirectory() as temp:
        root=Path(temp)
        for p in ['bin','dependent','primary']:(root/p).mkdir()
        for name,body in [('cargo',CARGO), *((n,WORKER) for n in ['first','second','third','fourth'])]:
            path=root/'bin'/name;path.write_text('#!'+sys.executable+'\n'+body);path.chmod(0o755)
        runners={}
        for key,content in [('before',subprocess.check_output(['git','show',args.base_ref+':scripts/rust_tests.py'],cwd=ROOT)),
                            ('after',(ROOT/'scripts/rust_tests.py').read_bytes())]:
            folder=root/key
            (folder/'scripts').mkdir(parents=True);(folder/'target/verify').mkdir(parents=True)
            runners[key]=folder/'scripts/rust_tests.py';runners[key].write_bytes(content)
        out={'base':args.base_ref,'pairs':args.pairs,'mib_label_per_program':args.mib,'cases':{}}
        for size in (0,args.mib):
            rows={k:[] for k in runners}
            for i in range(args.pairs):
                for k in (list(runners) if i%2==0 else list(reversed(runners))):
                    rows[k].append(run(root,runners[k],size))
            out['cases'][str(size)]={'runs':rows,'medians':{k:{m:round(statistics.median(r[m] for r in group),5)
                     for m in ('wall_s','cpu_s','rss_kib')} for k,group in rows.items()}}
        out['fault']={k:run(root,r,0,'contradiction') for k,r in runners.items()}
        assert out['fault']['before']['code']==0 and out['fault']['after']['code']==1
        assert out['fault']['before']['programs']==4 and out['fault']['after']['programs']==2
        print(json.dumps(out,indent=2))

if __name__=='__main__':main()
