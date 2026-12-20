"""Remove the workspace's own build outputs from target/, so CI caches only its dependencies (ci.yml).

Every checkout rebuilds the workspace crates, and a changed Cargo.lock restores the previous cache and saves it
again beside the new build: kept outputs would only add up.
"""
import json
import shutil
import subprocess
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
def workspace_names(metadata):
    """The file stems cargo gives the workspace's libraries, programs and test programs."""
    return {t['name'].replace('-','_') for p in metadata['packages'] for t in p['targets']}
def ours(file_name,names):
    """libloomward_core-<hash>.rlib, crash_sweep-<hash>.exe, loomward_core-<hash>.d: anything built from these names."""
    stem=file_name.split('.')[0].rsplit('-',1)[0]
    return stem in names or (stem.startswith('lib') and stem[3:] in names)
def prune(target,names):
    for d in ('incremental','examples'):shutil.rmtree(target/'debug'/d,ignore_errors=True)
    for d in ('test-roots','tmp'):shutil.rmtree(target/d,ignore_errors=True)
    for folder in ('.fingerprint','build'):
        for p in (target/'debug'/folder).glob('loomward-*'):shutil.rmtree(p,ignore_errors=True)
    for d in (target/'debug'/'deps',target/'debug'):
        if d.is_dir():
            for f in d.iterdir():
                if f.is_file() and (d.name=='debug' or ours(f.name,names)):f.unlink()
if __name__=='__main__':
    metadata=json.loads(subprocess.check_output(['cargo','metadata','--no-deps','--format-version','1'],cwd=ROOT))
    prune(ROOT/'target',workspace_names(metadata))
