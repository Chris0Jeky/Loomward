"""Create a checksummed source ZIP, excluding runtimes, private state and Git internals.
Run after review/testing. The manifest lives only in the ZIP and is not self-hashed.
"""
from __future__ import annotations
import argparse
import hashlib
import os
import shutil
import subprocess
from pathlib import Path
import zipfile
ROOT=Path(__file__).resolve().parents[1]
EXCLUDED={'.git','.venv','__pycache__','node_modules','target','dist','.loomward','.superpowers','.pytest_cache'}
def source_files(root: Path) -> list[Path]:
    try:
        proc=subprocess.run(['git','-C',str(root),'ls-files','-z'],capture_output=True,check=True)
    except (OSError,subprocess.CalledProcessError):
        raise SystemExit('Cannot list tracked files: '+str(root)+' is not a git checkout or git is unavailable')
    top=subprocess.run(['git','-C',str(root),'rev-parse','--show-toplevel'],capture_output=True,text=True)
    if top.returncode or Path(top.stdout.strip()).resolve()!=root.resolve():
        raise SystemExit('Package from the repository root: '+str(root)+' is not the top of a git checkout')
    untracked=subprocess.run(['git','-C',str(root),'ls-files','--others','--exclude-standard','-z'],capture_output=True,check=True).stdout
    if untracked:
        raise SystemExit('Untracked source files would be silently left out; add or ignore them first')
    files=[]
    for name in sorted(n.decode('utf-8','surrogateescape') for n in proc.stdout.split(b'\0') if n):
        rel=Path(name)
        f=root/rel
        if any(x in EXCLUDED for x in rel.parts):continue
        if f.is_symlink():raise SystemExit('Source package cannot contain symlinks')
        if f.name=='MANIFEST.sha256':continue
        if not f.is_file():raise SystemExit('Missing or non-regular tracked source: '+str(rel))
        if f.name=='.env' or f.suffix.lower() in {'.db','.sqlite','.sqlite3','.pem','.pfx','.key','.pyc','.zip','.bundle'}:raise SystemExit('Unexpected state/private/archive file in source tree: '+str(rel))
        files.append(f)
    return files
def digest_file(path: Path) -> str:
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def write_checked(raw, files):
    # Keep the portable name order, fixed metadata and original manifest placement.
    entries = {f.relative_to(ROOT).as_posix(): f for f in files}
    digests = {name: digest_file(path) for name, path in entries.items()}
    manifest = ''.join(f'{digest}  {name}\n' for name, digest in digests.items()).encode('utf-8')
    names = sorted([*entries, 'MANIFEST.sha256'])
    with zipfile.ZipFile(raw, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name in names:
            info = zipfile.ZipInfo('loomward/' + name, date_time=(2026, 10, 9, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o100644 << 16
            if name == 'MANIFEST.sha256':
                archive.writestr(info, manifest)
            else:
                with entries[name].open('rb') as source:
                    info.file_size = os.fstat(source.fileno()).st_size  # choose ZIP64 when needed
                    with archive.open(info, 'w') as target:
                        shutil.copyfileobj(source, target, length=256 * 1024)
    # Reading each entry to EOF verifies its CRC too. CRC alone cannot detect a
    # file changing between the manifest pass and the write.
    with zipfile.ZipFile(raw) as archive:
        for name, expected in digests.items():
            with archive.open('loomward/' + name) as member:
                if hashlib.file_digest(member, 'sha256').hexdigest() != expected:
                    raise SystemExit('Source changed during packaging: ' + name)
        if archive.read('loomward/MANIFEST.sha256') != manifest:
            raise SystemExit('ZIP manifest verification failed')
    raw.seek(0)
    return len(names), hashlib.file_digest(raw, 'sha256').hexdigest()


def main():
    p=argparse.ArgumentParser();p.add_argument('--output',type=Path,required=True);a=p.parse_args()
    output=a.output.absolute()
    if output==ROOT or ROOT in output.parents:raise SystemExit('Select an output ZIP outside the source tree')
    if output.exists():raise SystemExit('Refusing to overwrite an existing artifact')
    files=source_files(ROOT)
    raw = output.open('x+b')  # do not remove a pre-existing destination on failure
    identity = os.fstat(raw.fileno())
    try:
        with raw:
            count, digest = write_checked(raw, files)
    except BaseException:
        # A failed verification must not leave a plausible-looking artifact. Do
        # not remove a different file if the destination was replaced meanwhile.
        try:
            if os.path.samestat(identity, output.lstat()):
                output.unlink()
        except FileNotFoundError:
            pass
        raise
    print(f'Created {output.name}: {count} source entries, SHA-256 {digest}')
if __name__=='__main__':main()
