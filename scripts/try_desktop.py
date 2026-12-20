"""Hands-free tries of the real desktop window, for an agent or a person, without touching the owner's state.

  py -3 scripts/try_desktop.py start [--exe PATH] [--grant FOLDER] [--dataset personal|synthetic]
      Launches loomward-desktop with a scratch state directory and a WebView2 DevTools port, and leaves it
      running. --grant drives the real native folder picker and its confirmation with Win32 messages (the
      helper native/tests/webview2_probe.py uses), so a personal-session grant needs no hands. The folder
      must be one you made for the try (under .loomward/ keeps it out of Git); never an owner folder.
  py -3 scripts/try_desktop.py run SNIPPET.py
      Runs a Playwright snippet against the running window with `page`, `call(command, payload)` and
      `shot(name)` (a screenshot under .loomward/try-desktop/) in scope. Works while the window is
      minimised or covered.
  py -3 scripts/try_desktop.py stop
      Closes the window. The scratch state and profile stay under .loomward/try-desktop/ until removed.

Everything it writes is under the gitignored .loomward/try-desktop/. It never grants a folder it was not
given, and the app it starts is the same build the owner runs, so every product rule still applies.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOME = ROOT / '.loomward/try-desktop'
SESSION = HOME / 'session.json'


def probe():
    """native/tests/webview2_probe.py as a module: its DevTools connection, IPC call and picker driver."""
    spec = importlib.util.spec_from_file_location('webview2_probe', ROOT / 'native/tests/webview2_probe.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def attach(pw, p):
    """The running window's page and an IPC caller, over the session's DevTools port."""
    session = json.loads(SESSION.read_text(encoding='utf-8'))
    browser = p.connect_webview(pw, Path(session['profile']))
    page = next(pg for c in browser.contexts for pg in c.pages)
    page.wait_for_load_state('load')
    return browser, page, (lambda command, payload: page.evaluate(p.CALL, [command, payload]))


def start(a) -> int:
    if SESSION.exists():
        print(f'a try is already recorded in {SESSION}; run stop first', file=sys.stderr)
        return 2
    p = probe()
    exe = a.exe or p.cargo_target_dir() / 'debug/loomward-desktop.exe'
    if not exe.exists():
        print(f'no build at {exe}: build native/ first (AGENTS.md, Tauri shell row)', file=sys.stderr)
        return 2
    HOME.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime('%Y%m%d-%H%M%S')
    profile, state = HOME / f'profile-{stamp}', HOME / f'state-{stamp}'
    profile.mkdir()
    state.mkdir()
    env = dict(os.environ, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS='--remote-debugging-port=0',
               WEBVIEW2_USER_DATA_FOLDER=str(profile.resolve()))
    args = [str(exe), '--state-dir', str(state)] + (['--dataset', 'synthetic'] if a.dataset == 'synthetic' else [])
    log = open(HOME / f'shell-{stamp}.log', 'w', encoding='utf-8')
    flags = getattr(subprocess, 'DETACHED_PROCESS', 0) | getattr(subprocess, 'CREATE_NEW_PROCESS_GROUP', 0)
    shell = subprocess.Popen(args, env=env, stdout=log, stderr=subprocess.STDOUT, creationflags=flags)
    SESSION.write_text(json.dumps({'pid': shell.pid, 'profile': str(profile), 'state': str(state),
                                   'exe': str(exe), 'dataset': a.dataset}, indent=1), encoding='utf-8')
    from playwright.sync_api import sync_playwright
    with sync_playwright() as pw:
        browser, page, call = attach(pw, p)
        page.wait_for_timeout(1500)
        hello = call('session.hello', {})['result']
        print(f"started pid {shell.pid}: {hello['engine_version']}, {hello['dataset_class']} dataset, state {state}")
        if a.grant:
            folder = Path(a.grant).resolve()
            done: list = []
            stop = threading.Event()
            driver = threading.Thread(target=p.drive_picker, args=(folder, done, True, stop))
            driver.start()
            granted = call('roots.request_grant', {'purpose': 'metadata_scan'})
            stop.set()
            driver.join(timeout=40)
            outcome = granted.get('result') or {}
            print(f"grant of {folder}: {outcome.get('outcome')} {outcome.get('refusal') or ''} ({'; '.join(done)})")
            if outcome.get('outcome') != 'granted':
                return 1
        browser.close()  # disconnects; the window keeps running
    return 0


def run(a) -> int:
    p = probe()
    from playwright.sync_api import sync_playwright
    with sync_playwright() as pw:
        browser, page, call = attach(pw, p)

        def shot(name: str) -> Path:
            path = HOME / f'{name}.png'
            page.screenshot(path=str(path), full_page=True)
            print(f'screenshot: {path}')
            return path

        code = Path(a.snippet).read_text(encoding='utf-8')
        exec(compile(code, a.snippet, 'exec'), {'page': page, 'call': call, 'shot': shot, 'print': print})
        browser.close()
    return 0


def stop(_a) -> int:
    if not SESSION.exists():
        print('no try is running')
        return 0
    session = json.loads(SESSION.read_text(encoding='utf-8'))
    pid = session['pid']
    # Only the window this try started: the PID may since belong to another program.
    probe = subprocess.run(['powershell', '-NoProfile', '-Command', f'(Get-Process -Id {pid} -ErrorAction SilentlyContinue).Path'],
                           capture_output=True, text=True)
    running = probe.stdout.strip()
    if not running:
        SESSION.unlink()
        print(f'pid {pid} is no longer running; the try is cleared')
        return 0
    if Path(running).resolve() != Path(session['exe']).resolve():
        print(f'pid {pid} is now {running}, not the try window: left alone; remove {SESSION} by hand', file=sys.stderr)
        return 1
    # Close the window as a person would and wait; only a window that will not close is ended by force,
    # with its WebView2 children.
    closed = subprocess.run(['powershell', '-NoProfile', '-Command',
                             f'$p = Get-Process -Id {pid}; [void]$p.CloseMainWindow(); $p.WaitForExit(15000)'],
                            capture_output=True, text=True)
    if closed.stdout.strip() != 'True':
        forced = subprocess.run(['taskkill', '/PID', str(pid), '/T', '/F'], capture_output=True, text=True)
        if forced.returncode != 0:
            print(f'could not close pid {pid}: {forced.stderr.strip()}', file=sys.stderr)
            return 1
    SESSION.unlink()
    print(f'closed pid {pid}')
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    sub = ap.add_subparsers(dest='cmd', required=True)
    s = sub.add_parser('start')
    s.add_argument('--exe', type=Path)
    s.add_argument('--grant')
    s.add_argument('--dataset', choices=['personal', 'synthetic'], default='personal')
    r = sub.add_parser('run')
    r.add_argument('snippet')
    sub.add_parser('stop')
    a = ap.parse_args()
    return {'start': start, 'run': run, 'stop': stop}[a.cmd](a)


if __name__ == '__main__':
    sys.exit(main())
