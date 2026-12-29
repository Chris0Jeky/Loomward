"""docs/58 piece 5: the Restore page and the real restore engine together, on invented files only.

Windows NTFS and a standard user: everywhere else the engine refuses every folder, and this says UNVERIFIED.

  py -3 scripts/test_app_restore_live.py [--browser PATH] [--only NAME]... [--shots DIR]

It makes lab folders under target/test-roots, lets `loomward-native verify-tree --keep-record` keep the records,
and then does everything else as an owner would: in the page, with one yes per restore. What came back is compared
with what was written into the originals, byte for byte, by this script and not by Loomward.

The cases that need another disk run only when LOOMWARD_RESTORE_DISKS names a folder with one empty folder per
disposable volume in it (`DISKS`); see `Disks` for what may be asked of the one who made them. None is ever a
volume that holds anything else.
"""
from __future__ import annotations

import argparse
import ctypes
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

from playwright.sync_api import Browser, Page, expect, sync_playwright

from test_app_restore import pick

ROOT = Path(__file__).resolve().parents[1]
DIST = ROOT / 'app' / 'dist'
SMALL = {
    'one.raw': b'first picture' * 700,
    'two.raw': b'second picture' * 900,
    'empty.txt': b'',
    'sub/na\u00efve \U0001f600.raw': b'an odd name' * 50,
    'sub/deep/three.bin': bytes(range(256)) * 5000,  # more than one block of the reader
    'read only.txt': b'fixed',
}
MANY = 1500  # enough files that a run can be met half-way


def check(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)
    print('PASS restore live:', msg, flush=True)


def long(path: Path) -> str:
    return '\\\\?\\' + str(path)


def contents(folder: Path) -> dict[str, bytes | None]:
    """Every name under it, with the bytes of a file and None for a folder."""
    return {p.relative_to(folder).as_posix(): None if p.is_dir() else p.read_bytes() for p in sorted(folder.rglob('*'))}


def times(folder: Path) -> dict[str, tuple[int, int]]:
    return {p.relative_to(folder).as_posix(): (p.stat().st_mtime_ns, p.stat().st_ctime_ns) for p in sorted(folder.rglob('*')) if p.is_file()}


def fill(folder: Path, files: dict[str, bytes]) -> None:
    for name, data in files.items():
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    (folder / 'empty folder').mkdir()


def flip(path: Path, at: int = 10) -> None:
    """One other byte, with the size and the times as they were: only the record can tell."""
    was = path.stat()
    data = bytearray(path.read_bytes())
    data[at] ^= 1
    path.write_bytes(data)
    os.utime(path, ns=(was.st_atime_ns, was.st_mtime_ns))


class Held:
    """A file that another program has open and shares with nobody."""

    def __init__(self, path: Path) -> None:
        self.path = path

    def __enter__(self) -> Held:
        create = ctypes.windll.kernel32.CreateFileW
        create.restype = ctypes.c_void_p
        self.handle = create(str(self.path), 0x80000000, 0, None, 3, 0, None)
        assert self.handle not in (None, ctypes.c_void_p(-1).value), 'the file could not be held'
        return self

    def __exit__(self, *_: object) -> None:
        ctypes.windll.kernel32.CloseHandle(ctypes.c_void_p(self.handle))


class Lab:
    """Invented originals, archives with kept records, and places for new folders."""

    def __init__(self, base: Path, bins: Path, disks: Disks) -> None:
        self.base, self.bins, self.disks = base, bins, disks
        self.state, self.root = base / 'state', base / 'lab'
        self.records, self.place = self.root / 'records', self.root / 'place'
        self.others: list[Path] = []
        self.runs = 0
        self.proc: subprocess.Popen | None = None
        self.url = ''

    def register(self, *others: Path) -> None:
        self.others = list(others)
        subprocess.run([str(self.bins / 'examples/lab_roots.exe'), str(self.state), str(self.root), *map(str, others)], check=True)
        self.records.mkdir()
        self.place.mkdir()

    def archive(self, name: str, files: dict[str, bytes], drive: Path | None = None) -> tuple[Path, dict[str, bytes | None]]:
        """An archive with a kept record, and what its originals held. The originals are gone afterwards."""
        original = self.base / 'originals' / name
        archive = (drive or self.root / 'drive') / name
        fill(original, files)
        # Data with hidden streams, attributes and times, as Explorer copies them; robocopy's codes below 8 are good.
        copied = subprocess.run(['robocopy', str(original), str(archive), '/E', '/COPY:DAT', '/DCOPY:DAT', '/NFL', '/NDL', '/NJH', '/NJS', '/NP'], capture_output=True, text=True)
        assert copied.returncode < 8, copied.stdout
        self.runs += 1
        kept = subprocess.run([str(self.bins / 'loomward-native.exe'), 'verify-tree', str(original), str(archive), '--state-dir', str(self.base / f'verify-{self.runs}'), '--keep-record', str(self.records)],
                              capture_output=True, text=True, encoding='utf-8', env=dict(os.environ, LOOMWARD_TEST_KEEP_ON_SAME_VOLUME='1'))
        assert kept.returncode == 0, f'{name}: {kept.stderr}\n{kept.stdout[:3000]}'
        held = contents(original)
        shutil.rmtree(original)
        return archive, held

    def serve(self) -> str:
        grants = [a for root in (self.root, *self.others) for a in ('--grant-root', str(root))]
        self.log = open(self.base / 'serve.log', 'ab')
        self.proc = subprocess.Popen([str(self.bins / 'loomward-serve.exe'), '--state-dir', str(self.state), '--static', str(DIST), *grants], stdout=subprocess.PIPE, stderr=self.log, text=True)
        self.url = self.proc.stdout.readline().strip()
        assert '/#token=' in self.url, (self.base / 'serve.log').read_text(errors='replace')
        return self.url

    def kill(self) -> None:
        """TerminateProcess, as a crash: nothing is written or closed any more by the program itself."""
        if self.proc and self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(timeout=20)


class Disks:
    """Disposable volumes. `ask` writes `<what>.ask` beside them and waits until who made them renames it to
    `<what>.done`: `readonly-NAME`, `writable-NAME`, `remove-NAME`, `attach-NAME`. `small` holds about 1.2 GiB, the
    others at least 2 GiB, because Loomward leaves 1 GiB free."""

    def __init__(self) -> None:
        folder = os.environ.get('LOOMWARD_RESTORE_DISKS')
        self.folder = Path(folder) if folder else None

    def path(self, name: str) -> Path:
        return Path((self.folder / f'{name}.path').read_text(encoding='utf-8').strip())

    def ask(self, what: str) -> None:
        done = self.folder / f'{what}.done'
        done.unlink(missing_ok=True)
        (self.folder / f'{what}.ask').write_text('')
        deadline = time.monotonic() + 60
        while not done.exists():
            assert time.monotonic() < deadline, f'nobody did {what}'
            time.sleep(0.05)
        said = done.read_text(encoding='utf-8-sig').strip()
        assert said == 'ok', f'{what}: {said}'


class Owner:
    """What an owner does in the page."""

    def __init__(self, page: Page, shots: Path | None) -> None:
        self.page, self.shots = page, shots
        self.found = page.get_by_role('region', name='What the check found')
        self.to = page.get_by_role('region', name='The new folder')
        self.run = page.get_by_role('region', name='The restore')
        self.question = page.get_by_role('dialog')
        self.answer = self.run.get_by_role('heading', level=2)

    def shot(self, name: str) -> None:
        if self.shots:
            self.shots.mkdir(parents=True, exist_ok=True)
            self.page.screenshot(path=str(self.shots / f'{name}.png'), full_page=not self.page.locator('dialog[open]').count())

    def scan(self) -> None:
        page = self.page
        page.evaluate("location.hash = '#/health'")
        rows = page.locator('ul.scans li')
        expect(rows.first).to_be_visible()
        for row in rows.all():
            row.get_by_role('button', name=re.compile('^Scan ')).click()
            expect(row.locator('.job')).to_contain_text('Finished', timeout=120000)

    def open(self) -> None:
        self.page.evaluate("location.hash = '#/restore'")
        expect(self.page.get_by_role('heading', name='Restore', level=1)).to_be_visible()

    def look(self, *archive: str, records: tuple[str, ...] = ('lab', 'records')) -> None:
        pick(self.page, 'Archive to bring back', *archive)
        pick(self.page, 'Folder with its record', *records)
        self.page.get_by_role('button', name='Check the archive').click()

    def finds(self, heading: str) -> None:
        expect(self.found.get_by_role('heading', name=heading)).to_be_visible(timeout=60000)

    def asks(self, button: str, *place: str) -> None:
        pick(self.page, 'Where it goes', *place)
        self.to.get_by_role('button', name=button).click()

    def yes(self) -> None:
        expect(self.question.get_by_role('button', name='Cancel')).to_be_focused(timeout=30000)
        self.question.get_by_role('button').last.click()

    def ends(self, heading: str, timeout: int = 120000) -> str:
        """The end that the page tells, once it tells one."""
        expect(self.answer).not_to_have_text(re.compile('Starting|Bringing it back|Finishing|Stopping|No answer yet'), timeout=timeout)
        said = self.run.inner_text()
        check(self.answer.inner_text() == heading, f'the page says "{heading}" ({self.answer.inner_text()!r})')
        return said


def staging(folder: Path) -> list[str]:
    return [p.name for p in folder.iterdir() if p.name.startswith('~lw-staging-')]


# --- the cases --------------------------------------------------------------------------------------------------
# Each takes the owner, the lab and what `prepare` made for it. Archives are made before the first scan.

def whole(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    before, was = contents(archive), times(archive)
    for name in ('Album', 'Album (2)'):
        o.look('lab', 'drive', 'Album')
        o.finds('Everything can come back')
        o.asks('Bring it all back…', 'lab', 'place')
        expect(o.question).to_contain_text('It goes to the drive that holds the archive')
        ok = o.question.inner_text()
        check(name in ok and ('That name is taken there' in ok) == (name != 'Album'), f'the question names the new folder {name}')
        check('6 files in 4 folders' in ok, 'the question counts what the check and the receipt count')
        o.shot(f'whole-question-{name}')
        o.yes()
        said = o.ends('Everything is back')
        o.shot(f'whole-{name}')
        check(name in said and '6 files in 4 folders' in said, 'the receipt names the folder and counts what is in it')
        check(contents(lab.place / name) == held, f'{name} holds every byte of the lost originals and nothing else')
        check({n: t[0] for n, t in times(lab.place / name).items()} == {n: t[0] for n, t in was.items()}, 'the dates are those of the archive')
        check(not staging(lab.place), 'no working folder is left')
    check(contents(archive) == before and times(archive) == was, 'the archive is as it was')


def damaged(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    flip(archive / 'one.raw')
    (archive / 'sub/deep/three.bin').unlink()
    (archive / 'later.txt').write_bytes(b'not in the record')
    before = contents(archive)
    o.look('lab', 'drive', 'Damaged')
    o.finds('2 files cannot come back')
    listed = o.found.get_by_role('list', name='What cannot come back').inner_text()
    check('one.raw' in listed and 'sub/deep/three.bin' in listed and len(listed.splitlines()) == 2, 'the damaged and the missing file are named, and only they')
    check(o.to.get_by_role('button', name='Bring it all back…').count() == 0, 'a whole restore is not offered')
    o.shot('damaged-check')
    o.asks('Bring back 4 files…', 'lab', 'place')
    o.yes()
    said = o.ends('What was still good is back')
    o.shot('damaged')
    check('2 entries stayed out' in said, 'the receipt counts what stayed out')
    good = {n: b for n, b in held.items() if n not in ('one.raw', 'sub/deep/three.bin')}
    check(contents(lab.place / 'Damaged (incomplete)') == good, 'the new folder holds what was still good and nothing else')
    check(contents(archive) == before, 'the damaged archive is as it was')


def no_record(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    o.look('lab', 'unrecorded', 'Loose')
    o.finds('No record of this archive')
    o.shot('no-record')
    listed = o.found.get_by_role('list', name='Records you can go by').get_by_role('listitem')
    check(listed.count() > 0 and all('not made for this folder' in t for t in listed.all_inner_texts()), 'the records of other folders are said to be of other folders')
    check(o.to.count() == 0, 'without a record nothing can be asked for')


def weaker_record(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """The folder that held the first copy is empty: the copy beside the archive is enough, and is said to be weaker."""
    o.look('lab', 'drive', 'Album', records=('lab', 'nothing'))
    o.finds('Everything can come back')
    check('It is the weaker copy' in o.found.inner_text(), 'the page says that it goes by the weaker copy')
    o.asks('Bring it all back…', 'lab', 'weaker')
    expect(o.question).to_contain_text('It is the weaker copy')
    o.yes()
    o.ends('Everything is back')
    check(contents(lab.root / 'weaker/Album') == held, 'the weaker copy brings back every byte')


def changed_after_check(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    o.look('lab', 'drive', 'Changed')
    o.finds('Everything can come back')
    (archive / 'two.raw').write_bytes(b'rewritten by its owner')
    o.asks('Bring it all back…', 'lab', 'place')
    expect(o.page.get_by_role('alert').or_(o.page.get_by_text('The archive changed after it was checked')).first).to_be_visible(timeout=30000)
    said = o.page.locator('main').inner_text()
    o.shot('changed-after-check')
    check('The archive changed after it was checked. Check it again.' in said and o.question.count() == 0, 'a file that changed after the check stops the question')
    o.look('lab', 'drive', 'Changed')
    o.finds('1 file cannot come back')
    check(not (lab.place / 'Changed').exists(), 'nothing was written')


def changed_after_question(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """Size and dates stay as they were. Windows still notes the change, and the start looks again before it writes."""
    o.look('lab', 'drive', 'Rotten')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'place')
    expect(o.question).to_be_visible(timeout=30000)
    flip(archive / 'two.raw')
    o.yes()
    expect(o.page.get_by_role('status').filter(has_text='The archive changed after it was checked. Check it again.')).to_be_visible(timeout=30000)
    o.shot('changed-after-question')
    check(o.found.count() == 0 and o.run.count() == 0, 'what the page said of the archive before is gone')
    check(not (lab.place / 'Rotten').exists() and not [n for n in staging(lab.place)], 'nothing was written')
    o.look('lab', 'drive', 'Rotten')
    o.finds('1 file cannot come back')


def half_way(o: Owner) -> None:
    """Until the page shows that some entries are written and the rest are not."""
    seen = re.compile(r'([\d,]+) of ([\d,]+) entries are written')
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        m = seen.search(o.run.inner_text())
        if m and 0 < int(m[1].replace(',', '')) < int(m[2].replace(',', '')):
            print('half-way:', m[0], flush=True)
            return
        assert 'back' in o.answer.inner_text() and 'Everything' not in o.answer.inner_text() or 'Starting' in o.answer.inner_text(), f'it ended before it was met half-way: {o.answer.inner_text()}'
        o.page.wait_for_timeout(100)
    raise AssertionError('it was never met half-way')


def changed_half_way(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """A file whose turn has not come changes while the restore runs, first in a whole one, then in one of what is
    still good. In that one another file is held by a program too."""
    late, later = '29/1499.bin', '28/1498.bin'
    o.look('lab', 'drive', 'Many changing')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'changing')
    o.yes()
    half_way(o)
    flip(archive / late)
    said = o.ends('Nothing came back')
    o.shot('changed-half-way')
    check('The archive changed after it was checked.' in said, 'the page says why')
    left = staging(lab.root / 'changing')
    check([p.name for p in (lab.root / 'changing').iterdir()] == left and len(left) == 1 and left[0] in said, 'only the working folder is there, and it is named')
    if o.run.get_by_role('button', name='Close this restore').count():
        o.run.get_by_role('button', name='Close this restore').click()
        expect(o.run.get_by_role('button', name='Close this restore')).to_have_count(0)
    o.look('lab', 'drive', 'Many changing')
    o.finds('1 file cannot come back')
    o.asks(f'Bring back {MANY - 1:,} files…', 'lab', 'changing')
    o.yes()
    half_way(o)
    with Held(archive / later):
        said = o.ends('What was still good is back')
    o.shot('held-half-way')
    check('2 entries stayed out' in said and later in said and 'It could not be read when it was its turn.' in said, 'a file that another program held stays out and is named')
    good = {n: b for n, b in held.items() if n not in (late, later)}
    check(contents(lab.root / 'changing/Many changing (incomplete)') == good, 'the rest came back')


def cancelled(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    before = contents(archive)
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'stopped')
    o.yes()
    half_way(o)
    o.shot('half-way')
    o.run.get_by_role('button', name='Cancel the restore').click()
    said = o.ends('Nothing came back')
    o.shot('cancelled')
    left = staging(lab.root / 'stopped')
    check([p.name for p in (lab.root / 'stopped').iterdir()] == left and len(left) == 1, 'only the working folder is there')
    check(left[0] in said, 'the page names it and says that it is not the restored folder')
    check(contents(archive) == before, 'the archive is as it was')


def killed(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """The program dies half-way. After the next start the owner sees what became of it, and can ask again."""
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'killed')
    o.yes()
    half_way(o)
    lab.kill()
    o.page.wait_for_timeout(4000)
    o.shot('killed-page')
    print('the page without its engine:', o.page.locator('main').inner_text()[-900:].replace('\n', ' | '), flush=True)
    there = [p.name for p in (lab.root / 'killed').iterdir()]
    check(there == staging(lab.root / 'killed') and len(there) == 1, 'after the crash there is a working folder and nothing under the name')
    o.page.goto('about:blank')
    o.page.goto(lab.serve())
    o.open()
    expect(o.run).to_be_visible(timeout=30000)
    said = o.ends('Nothing came back')
    o.shot('killed-next-start')
    check('This restore of Many began before the page was loaded.' in said and there[0] in said, 'the next start says what became of it and names the working folder')
    check([p.name for p in (lab.root / 'killed').iterdir()] == there, 'the next start removes nothing and finishes nothing')
    if o.run.get_by_role('button', name='Close this restore').count():
        o.run.get_by_role('button', name='Close this restore').click()
        expect(o.run.get_by_role('button', name='Close this restore')).to_have_count(0)
    expect(o.page.get_by_text('is putting its list of folders in order')).to_have_count(0, timeout=60000)
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'killed')
    o.yes()
    o.ends('Everything is back')
    check(contents(lab.root / 'killed/Many') == held, 'a new restore starts from the archive and brings back every byte')


def reloaded(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """The page is loaded again while a restore runs."""
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'reloaded')
    o.yes()
    half_way(o)
    o.page.reload()
    o.open()
    expect(o.run).to_contain_text('This restore of Many began before the page was loaded.', timeout=30000)
    o.shot('reloaded')
    expect(o.page.get_by_role('button', name='Check the archive')).to_be_disabled()
    said = o.ends('Everything is back')
    check('made in reloaded' in said, 'after a reload the page follows the restore to its end')
    check(contents(lab.root / 'reloaded/Many') == held, 'a reload stops nothing')


def no_right_to_write(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """A folder in which this user may not write."""
    closed = lab.root / 'closed'
    who = f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}"
    subprocess.run(['icacls', str(closed), '/deny', f'{who}:(WD,AD)', '/Q'], check=True, capture_output=True)
    try:
        o.look('lab', 'drive', 'Album')
        o.finds('Everything can come back')
        o.asks('Bring it all back…', 'lab', 'closed')
        o.yes()
        said = o.ends('Nothing came back')
        o.shot('no-right-to-write')
        check('the new place could not be written to' in said, 'the page says why')
        check(not any(closed.iterdir()), 'nothing was written')
    finally:
        subprocess.run(['icacls', str(closed), '/remove:d', who, '/Q'], check=True, capture_output=True)


# --- with other disks ---------------------------------------------------------------------------------------------

def tell(o: Owner, what: str) -> str:
    said = o.page.locator('main').inner_text()
    print(f'{what}:', said[-1100:].replace('\n', ' | '), flush=True)
    return said


def from_another_disk(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """The archive on one disk, the record on another and the new folder on a third."""
    o.look('lab-away', 'Far')
    o.finds('Everything can come back')
    check('weaker copy' not in o.found.inner_text(), 'a record on another disk is not the weaker one')
    o.asks('Bring it all back…', 'lab-second')
    expect(o.question).to_be_visible(timeout=30000)
    said = o.question.inner_text()
    check('It goes to another drive than the original was on.' in said and 'If that drive fails' not in said, 'the question tells the drives apart')
    o.shot('another-disk-question')
    o.yes()
    o.ends('Everything is back')
    check(contents(lab.disks.path('second') / 'Far') == held, 'every byte came back from one disk to another')


def disk_too_small(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    o.look('lab', 'drive', 'Bulk')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab-small')
    expect(o.to.get_by_role('list', name='Why it cannot go there')).to_be_visible(timeout=30000)
    o.shot('disk-too-small')
    check('There is not enough room in the new place.' in o.to.inner_text() and o.question.count() == 0, 'a disk that is too small is refused before the question')
    check(not any(lab.disks.path('small').iterdir()), 'nothing was written')


def disk_fills_up(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    """Another program takes the room while the restore runs."""
    small = lab.disks.path('small')
    o.look('lab', 'drive', 'Room')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab-small')
    o.yes()
    half_way(o)
    filler = small / 'taken by another.bin'
    subprocess.run(['fsutil', 'file', 'createnew', str(filler), str(shutil.disk_usage(small).free - (2 << 20))], check=True, capture_output=True)
    o.page.wait_for_timeout(4000)
    tell(o, 'a disk that filled up')
    o.shot('disk-full')
    o.ends('Nothing came back')
    check('not enough room' in o.run.inner_text(), 'the page says that there was not enough room')
    check(not (small / 'Room').exists(), 'nothing stands under the name')
    filler.unlink()
    for name in staging(small):
        shutil.rmtree(small / name)
    if o.run.get_by_role('button', name='Close this restore').count():
        o.run.get_by_role('button', name='Close this restore').click()
        expect(o.run.get_by_role('button', name='Close this restore')).to_have_count(0)
    o.look('lab', 'drive', 'Room')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab-small')
    o.yes()
    o.ends('Everything is back')
    check(contents(small / 'Room') == held, 'with room made, asking again brings back every byte')


def disk_read_only(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    second = lab.disks.path('second')
    before = [p.name for p in second.iterdir()]
    lab.disks.ask('readonly-second')
    try:
        o.look('lab', 'drive', 'Album')
        o.finds('Everything can come back')
        o.asks('Bring it all back…', 'lab-second')
        expect(o.to.get_by_role('list', name='Why it cannot go there')).to_contain_text('on one that is read-only', timeout=30000)
        o.shot('disk-read-only')
        check(o.question.count() == 0 and [p.name for p in second.iterdir()] == before, 'a read-only disk is refused before the question')
    finally:
        lab.disks.ask('writable-second')
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab-second')
    o.yes()
    half_way(o)
    lab.disks.ask('readonly-second')
    try:
        said = o.ends('Nothing came back')
        tell(o, 'a disk that became read-only half-way')
        o.shot('disk-read-only-half-way')
        check('the new place could not be written to' in said, 'the page says why')
        check(not (second / 'Many').exists(), 'nothing stands under the name')
    finally:
        lab.disks.ask('writable-second')


def archive_disk_goes(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    o.look('lab-away', 'Many far')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab', 'gone')
    o.yes()
    half_way(o)
    lab.disks.ask('remove-away')
    o.page.wait_for_timeout(8000)
    tell(o, 'the disk of the archive went away')
    o.shot('archive-disk-gone')
    try:
        said = o.ends('Nothing came back')
        check('Look whether both drives are still connected' in said, 'the page says where to look')
        check(not (lab.root / 'gone/Many far').exists(), 'nothing stands under the name')
    finally:
        lab.disks.ask('attach-away')
    check(contents(archive) == held, 'the archive is as it was when its disk is back')


def still_good_and_archive_disk_goes(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    (archive / '00/0000.bin').unlink()
    o.look('lab-away', 'Many far')
    o.finds('1 file cannot come back')
    o.asks(f'Bring back {MANY - 1:,} files…', 'lab', 'gone')
    o.yes()
    half_way(o)
    lab.disks.ask('remove-away')
    try:
        said = o.ends('What was still good is back', timeout=300000)
        tell(o, 'still good, and the disk of the archive went away')
        o.shot('archive-disk-gone-still-good')
        back = contents(lab.root / 'gone/Many far (incomplete)')
        files = {n: b for n, b in back.items() if b is not None}
        check(0 < len(files) < MANY - 1 and all(held[n] == b for n, b in files.items()), f'{len(files)} files that were read in time are back, each as recorded')
        check(f'{MANY - len(files):,} entries stayed out' in said, 'every other one is counted as staying out')
    finally:
        lab.disks.ask('attach-away')


def new_disk_goes(o: Owner, lab: Lab, archive: Path, held: dict) -> None:
    second = lab.disks.path('second')
    before = contents(archive)
    o.look('lab', 'drive', 'Many')
    o.finds('Everything can come back')
    o.asks('Bring it all back…', 'lab-second')
    o.yes()
    half_way(o)
    lab.disks.ask('remove-second')
    o.page.wait_for_timeout(12000)
    tell(o, 'the new disk went away')
    o.shot('new-disk-gone')
    lab.disks.ask('attach-second')
    o.page.wait_for_timeout(4000)
    tell(o, 'the new disk is back')
    for again in ('Look again', 'Close this restore'):
        if o.run.get_by_role('button', name=again).count():
            o.run.get_by_role('button', name=again).click()
            o.page.wait_for_timeout(4000)
            tell(o, f'after "{again}"')
    check(not (second / 'Many').exists(), 'nothing stands under the name')
    check(contents(archive) == before, 'the archive is as it was')


CASES = {
    'whole': (whole, 'Album', SMALL),
    'weaker_record': (weaker_record, 'Album', SMALL),
    'damaged': (damaged, 'Damaged', SMALL),
    'no_record': (no_record, None, None),
    'changed_after_check': (changed_after_check, 'Changed', SMALL),
    'changed_after_question': (changed_after_question, 'Rotten', SMALL),
    'no_right_to_write': (no_right_to_write, 'Album', SMALL),
    'changed_half_way': (changed_half_way, 'Many changing', None),
    'cancelled': (cancelled, 'Many', None),
    'reloaded': (reloaded, 'Many', None),
    'killed': (killed, 'Many', None),
}
BULK = {f'{n:02}.bin': os.urandom(4 << 20) for n in range(50)}  # more than the small disk has above the 1 GiB that stays free
ROOM = {f'{n % 9}/{n:04}.bin': os.urandom(20 << 10) for n in range(1200)}
DISK_CASES = {
    'from_another_disk': (from_another_disk, 'Far', SMALL),
    'disk_too_small': (disk_too_small, 'Bulk', BULK),
    'disk_fills_up': (disk_fills_up, 'Room', ROOM),
    'disk_read_only': (disk_read_only, 'Album', SMALL),
    'archive_disk_goes': (archive_disk_goes, 'Many far', None),
    'still_good_and_archive_disk_goes': (still_good_and_archive_disk_goes, 'Many far', None),
    'new_disk_goes': (new_disk_goes, 'Many', None),
}


def run(browser: Browser, only: list[str], shots: Path | None, keep_going: bool) -> int:
    bins = Path(os.environ.get('CARGO_TARGET_DIR') or ROOT / 'target') / 'debug'
    roots = ROOT / 'target/test-roots'
    roots.mkdir(parents=True, exist_ok=True)
    disks = Disks()
    every = {**CASES, **(DISK_CASES if disks.folder else {})}
    if not disks.folder:
        print('UNVERIFIED restore live with other disks: LOOMWARD_RESTORE_DISKS names none')
    cases = {n: c for n, c in every.items() if not only or n in only}
    failed = []
    with tempfile.TemporaryDirectory(prefix='restore-live-', dir=roots, ignore_cleanup_errors=True) as temporary:
        lab = Lab(Path(temporary), bins, disks)
        lab.register(*(disks.path(name) for name in ('small', 'second', 'away') if disks.folder))
        many = {f'{n % 30:02}/{n:04}.bin': bytes([n % 251]) * (3000 + n) for n in range(MANY)}
        made = {}
        for _, name, files in cases.values():
            if name and name not in made:
                made[name] = lab.archive(name, files or many, disks.path('away') if name in ('Far', 'Many far') else None)
        fill(lab.root / 'unrecorded/Loose', SMALL)
        for name in ('nothing', 'weaker', 'closed', 'stopped', 'killed', 'reloaded', 'gone', 'changing'):
            (lab.root / name).mkdir()
        try:
            page = browser.new_context(viewport={'width': 1280, 'height': 900}).new_page()
            page.set_default_timeout(15000)
            errors: list[str] = []
            page.on('pageerror', lambda e: errors.append(str(e)))
            page.goto(lab.serve())
            expect(page.get_by_role('status', name='Session status')).to_contain_text('Files shown: invented')
            o = Owner(page, shots)
            o.scan()
            for name, (case, archive, _) in cases.items():
                began = time.monotonic()
                try:
                    o.open()
                    case(o, lab, *made.get(archive, (None, None)))
                    print(f'===== {name} ok, {time.monotonic() - began:.0f} s', flush=True)
                except Exception as e:
                    if not keep_going:
                        raise
                    failed.append(name)
                    print(f'===== {name} FAILED', ''.join(traceback.format_exception(e))[-1800:], flush=True)
                    print('the page:', page.locator('main').inner_text()[-1500:].replace('\n', ' | '), flush=True)
                    o.shot(f'failed-{name}')
                    if lab.proc.poll() is not None:
                        page.goto(lab.serve())
                    page.reload()  # a page that is not in the middle of anything
            check(not errors, f'no script error in the page {errors or ""}')
            page.context.close()
        finally:
            lab.kill()
            sys.stdout.write((lab.base / 'serve.log').read_text(errors='replace')[-3000:])
    print('failed:' if failed else 'ALL PASS (restore live)', *failed)
    return bool(failed)


def possible() -> bool:
    if sys.platform == 'win32' and not ctypes.windll.shell32.IsUserAnAdmin():
        return True
    print('UNVERIFIED restore live: needs Windows, NTFS and a standard user')
    return False


def live_restore(browser: Browser) -> None:
    """A leg of `test_app.py --live-serve`, with the programs of this checkout."""
    if not possible():
        return
    subprocess.run(['cargo', 'build', '-q', '-p', 'loomward-http', '-p', 'loomward-cli', '--bins'], cwd=ROOT, check=True)
    subprocess.run(['cargo', 'build', '-q', '-p', 'loomward-service', '--example', 'lab_roots'], cwd=ROOT, check=True)
    run(browser, [], None, False)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('--browser')
    ap.add_argument('--only', action='append', default=[], choices=[*CASES, *DISK_CASES])
    ap.add_argument('--shots', type=Path)
    ap.add_argument('--keep-going', action='store_true', help='run the other cases after one failed')
    a = ap.parse_args()
    if not possible():
        return 0
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=a.browser, headless=True, args=['--no-sandbox'])
        try:
            return run(browser, a.only, a.shots, a.keep_going)
        finally:
            browser.close()


if __name__ == '__main__':
    sys.exit(main())
