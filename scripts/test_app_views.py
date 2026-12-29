"""Browser checks for the product views of app/ (lane L13): Explorer, Tiers, Companion, Grants & health, Backups.

Called from scripts/test_app.py (`run_views`). Mock-transport scenarios run against the page that
test_app.py already serves; the Explorer's stale-response and invalidation scenarios need an engine
that can be slow or fail on demand, so this module starts its own tiny loopback fake engine.
Serves the development build that test_app.py makes in .loomward/app-e2e, never app/dist (which can be stale).
"""
from __future__ import annotations

import json
import queue
import re
import threading
import time
from collections.abc import Callable
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import Page, expect
from test_app_nav import open_view
from test_app_server import ThreadingHTTPServer, route_call, unroute_call

ROOT = Path(__file__).resolve().parents[1]
# The same directory test_app.py builds (.loomward/app-e2e). test_app.py also assigns this before running any leg,
# so the fake engine's page is the build under test, not a stale app/dist.
DIST = ROOT / '.loomward' / 'app-e2e'
TOKEN = '0f1e2d3c4b5a69788796a5b4c3d2e1f0'
EPOCH = 'e_fake_epoch'
MIME = {'.html': 'text/html; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.css': 'text/css; charset=utf-8', '.svg': 'image/svg+xml'}
VIEWPORTS = {'1440': (1440, 900), '390': (390, 844)}

_HIDDEN = [(0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x2069), (0xFEFF, 0xFEFF)]  # zero-width and bidi controls
CONTROL_CHARS = re.compile('[' + ''.join(f'{chr(a)}-{chr(b)}' for a, b in _HIDDEN) + ']')
FORBIDDEN_BUTTONS = re.compile(r'kill|suspend|trim|terminate|end task|priority|execute|apply|\bmove\b|\brun\b|delete', re.I)



def wait_until(page, expression: str | Callable[[], bool], arg=None, timeout_ms: int = 9000) -> None:
    # page.wait_for_function polls through page-side eval, which the app's CSP (no
    # 'unsafe-eval') blocks whenever the predicate is not already true; page.evaluate is not.
    deadline = time.monotonic() + timeout_ms / 1000
    while not (expression() if callable(expression) else page.evaluate(expression, arg)):
        if time.monotonic() > deadline:
            raise AssertionError(f'timed out waiting for: {expression}')
        # Python predicates still need to dispatch intercepted browser requests.
        page.wait_for_timeout(50)

def advance(page: Page, until, seconds: int = 20) -> None:
    """Advance the page's fake clock a second at a time until `until()` holds; the caller's `expect` reports a miss.
    One long jump can end between two polls, and a slow machine then waits for the next one in real time (#1231)."""
    for _ in range(seconds):
        if until():
            return
        page.clock.run_for(1000)
        page.wait_for_timeout(50)  # let the replies arrive


def ok(cond: bool, msg: str) -> None:
    if not cond:
        raise AssertionError(msg)
    print('PASS', msg)


def rows(page: Page):
    return page.locator('main table.tbl tbody tr')


# --- a fake engine that can be slow or fail on demand -------------------------------------------------

class FakeEngine:
    """Answers the few commands the Explorer needs. Flags are flipped by the test."""

    def __init__(self) -> None:
        self.fail_children = False
        self.left_out_coverage = 'excluded'
        self.left_out_asked: list = []
        self.left_out = False  # the first listed entry is an excluded folder, which carries 0 for "nothing counted"
        self.stale_once = False
        self.nested = False  # tree.children lists one sub-folder (nd_dir_N+1, down to nd_dir_3) beside a file
        self.node_prefix = ''  # a rebuild reissues IDs without changing folder names
        self.nested_depth = 3
        self.children_gate: tuple[str, threading.Event, threading.Event] | None = None
        self.gone: set[str] = set()  # node ids the engine no longer knows: tree.children answers not_found
        self.broken: dict[str, str] = {}  # node id -> error code tree.children answers instead of rows (e.g. an ancestor that fails)
        self.fail_proposals = False
        self.saved_scenarios = False
        self.served: dict[str, int] = {}  # command -> times answered, so a test can wait for a reload to be served
        self.candidate_gate = None  # one (arrived, release) event pair
        self.tier_volumes: list[dict] | None = None
        self.candidate_sources: list[str] = []
        self.placement_groups: dict[str, list[dict]] = {}
        self.legacy_placement_candidates = False
        self.saved_source = 'vo_x'
        self.simulate_overrides: list = []
        self.plan_mode = 'executable'  # 'executable', 'malformed', or a 'safe' nonexecutable reply
        self.slice_queue: list[tuple[float, str]] = []  # (delay, root name) per tree.slice call, then the default
        self.subscribers: set[queue.Queue[dict]] = set()
        self.events_lock = threading.Lock()
        self.seq = 0
        self.server: ThreadingHTTPServer | None = None
        self.process_error: str | None = None
        self.telemetry_calls: list[dict] = []
        self.explain_partial_once = False
        self.explain_calls: list[str] = []
        self.process_observed_at: str | None = None
        self.backups: list[dict] | None = None  # set: hello says a personal desktop session, and backups.* answer
        self.backup_answers: list[dict | tuple[str, str]] = []  # backups.import outcomes, in order
        self.backup_calls: list[dict] = []
        self.backup_forget_calls: list[dict] = []
        self.backup_volumes: list[dict] = []
        self.backup_adapter = 'tauri'
        self.backup_class = 'personal'
        self.backup_gate: tuple[threading.Event, threading.Event] | None = None
        self.grant_picker = False  # session.hello features.grant_picker
        self.diagnostics_answers: list[dict] | None = None  # set: hello offers diagnostics_save, diagnostics.save pops these
        self.diagnostics_calls: list[dict] = []
        self.roots: list[dict] = []  # roots.list
        self.grant_mode = 'granted'  # deadline lands before the reply; deadline_late is delivered explicitly by the test
        self.grant_delay = 0.0
        self.grant_calls: list[dict] = []
        self.scan_calls: list[dict] = []  # scan.start payloads
        self.jobs: list[dict] = []  # jobs.list: every scan that was started
        self.trend_mode: str | None = None
        self.found: dict[str, int] | None = None  # set: tree.slice answers these folders and sizes, live while a scan runs
        self.slow: dict[str, float] = {}  # command -> seconds before each answer
        self.held: threading.Event | None = None  # while set, sums of a running reading are answered only once it is
        self.drives: list[dict[str, Any]] | None = None  # answers volumes.list when set
        self.too_slow: dict[str, int] = {}  # command -> how many of its next answers miss the deadline

    @property
    def base(self) -> str:
        assert self.server
        return f'http://127.0.0.1:{self.server.server_port}'

    def invalidate(self) -> None:
        self.seq += 1
        self.publish({'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': self.seq, 'event': 'tree.invalidated', 'at': '2026-10-01T00:00:00Z', 'catalog_rev': str(self.seq + 1), 'state_rev': None, 'data': {'root_id': None, 'generation': None, 'scope': 'all', 'node_ids': []}})

    def publish(self, event: dict) -> None:
        # Navigation can leave an old SSE connection alive; it must not steal the new page's events.
        with self.events_lock:
            for subscriber in self.subscribers:
                subscriber.put(event)

    def fake_root(self, name: str) -> dict:
        return {'root_id': f'rt_picked_{len(self.roots) + 1}', 'display_path': {'text': name, 'truncated': False}, 'origin': 'owner_granted', 'dataset_class': 'personal', 'volume_id': None,
                'granted_at': '2026-10-01T00:00:00Z', 'granted_via': 'desktop_picker', 'grant_state': 'active',
                'scan': {'state': 'never_scanned', 'last_job_id': None, 'generation': None, 'finished_at': None, 'coverage': 'unscanned'}, 'totals': None}

    def land(self, name: str) -> None:
        self.roots.append(self.fake_root(name))
        self.seq += 1
        self.publish({'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': self.seq, 'event': 'roots.changed', 'at': '2026-10-01T00:00:00Z', 'catalog_rev': str(self.seq + 1), 'state_rev': None, 'data': {'roots': self.roots[:]}})

    def result(self, req: dict):
        cmd, p = req['command'], req.get('payload') or {}
        self.served[cmd] = self.served.get(cmd, 0) + 1
        time.sleep(self.slow.get(cmd, 0))
        if self.held and p.get('while_reading'):
            self.served['held'] = self.served.get('held', 0) + 1
            self.held.wait(10)
        if self.too_slow.get(cmd) and not p.get('while_reading'):
            self.too_slow[cmd] -= 1
            return ('deadline_exceeded', 'fake engine: too busy to answer in time')
        row = lambda name, i: {'node_id': f'nd_{name}', 'kind': 'file', 'name': name, 'extension': 'txt', 'ext_family': 'document', 'logical_bytes': str(1000 + i), 'allocated_bytes': '4096', 'files': None, 'dirs': None, 'modified_at': '2026-01-01T00:00:00Z', 'attributes': [], 'flags': [], 'coverage': 'complete', 'location_hint': None}
        if cmd == 'session.hello':
            effects = {k: False for k in 'file_move file_delete file_rename file_write content_read process_kill process_suspend process_priority memory_trim uninstall elevation'.split()}
            desktop = self.backups is not None
            return {
                'protocol': 'loomward/3', 'engine_version': 'view-fake', 'adapter': self.backup_adapter if desktop else 'http',
                'dataset_class': self.backup_class if desktop else 'synthetic', 'session_started_at': '2026-10-01T00:00:00Z',
                'enumeration_strategy': 'std_read_dir', 'capabilities': {'observation': {'duplicate_content_read': True, 'process_observation': self.process_error is not None}, 'effects': effects},
                'features': {**{k: k == 'grant_picker' and self.grant_picker for k in ('grant_picker', 'disclosure_dialog', 'teacher_available', 'telemetry_available', 'gpu_available')},
                             'diagnostics_save': self.diagnostics_answers is not None},
                'limits': {'max_request_bytes': 65536, 'max_slice_nodes': 6000, 'max_page_items': 200},
            }
        if self.backups is not None:
            if cmd == 'backups.list':
                return {'evidence': self.backups}
            if cmd == 'volumes.list':
                return {'volumes': self.backup_volumes}
            if cmd == 'backups.import':
                self.backup_calls.append(req)
                records = self.backups
                answer = self.backup_answers.pop(0)
                if self.backup_gate:
                    arrived, release = self.backup_gate
                    arrived.set()
                    if not release.wait(8):
                        return ('internal_error', 'backup fixture gate timed out')
                if isinstance(answer, dict) and answer['outcome'] == 'imported':
                    records[:] = [e for e in records if e['repository_label'] != answer['evidence']['repository_label']]
                    records.append(answer['evidence'])
                return answer
            if cmd == 'backups.forget':
                self.backup_forget_calls.append(req)
                self.backups[:] = [e for e in self.backups if e['evidence_id'] != p['evidence_id']]
                return {'evidence_id': p['evidence_id'], 'forgotten_at': '2026-10-01T00:00:00Z'}
        if cmd == 'diagnostics.preview':
            return json.loads((ROOT / 'contracts/v3/examples/commands/diagnostics.preview.result.json').read_text(encoding='utf-8'))
        if cmd == 'diagnostics.save' and self.diagnostics_answers is not None:
            self.diagnostics_calls.append(req)
            answer = self.diagnostics_answers.pop(0)
            if isinstance(answer, dict) and answer.get('delay'):
                time.sleep(answer.pop('delay'))
            return answer
        if cmd == 'volumes.list' and self.drives is not None:
            return {'volumes': self.drives}
        if cmd == 'roots.list':
            return {'roots': self.roots}
        if cmd == 'grants.list':
            return {'grants': []}
        if cmd == 'jobs.list':
            return {'jobs': self.jobs}
        if cmd == 'jobs.get':
            # The app asks for a job it knows when a listing raced its start and left it out.
            job = next((j for j in self.jobs if j['job_id'] == p.get('job_id')), None)
            return {'job': job} if job else ('not_found', 'fake engine: no such job')
        if cmd == 'scan.start':
            self.scan_calls.append(p)
            job = json.loads((ROOT / 'contracts/v3/examples/commands/scan.start.result.json').read_text())['job']
            self.jobs.append({**job, 'job_id': f'jb_picked_{len(self.jobs) + 1}', 'root_id': p['root_id']})
            return {'job': self.jobs[-1]}
        if cmd == 'health.get':
            return json.loads((ROOT / 'contracts/v3/examples/commands/health.get.result.json').read_text())
        if cmd == 'roots.request_grant':
            self.grant_calls.append(req)
            time.sleep(self.grant_delay)
            if self.grant_mode == 'cancelled':
                return {'outcome': 'cancelled_by_user', 'root': None, 'refusal': None}
            if self.grant_mode == 'refused':
                return {'outcome': 'refused', 'root': None, 'refusal': 'identity_unavailable'}
            if self.grant_mode == 'busy':
                return ('busy', 'a native dialog is already open')
            if self.grant_mode == 'deadline':
                self.land('E:\\Picked At The Deadline')
                return ('deadline_exceeded', 'the dialog outlived the deadline')
            if self.grant_mode == 'deadline_late':
                return ('deadline_exceeded', 'the dialog outlived the deadline')
            self.land('E:\\Picked Folder')
            return {'outcome': 'granted', 'root': self.roots[-1], 'refusal': None}
        if self.process_error is not None:
            if cmd == 'processes.explain':
                self.explain_calls.append(p['process_ref'])
                if self.explain_partial_once:
                    self.explain_partial_once = False
                    return ('partial_coverage', 'synthetic process sample not ready')
                result = json.loads((ROOT / 'contracts/v3/examples/commands/processes.explain.result.json').read_text())
                result['process_ref'] = p['process_ref']
                return result
            if cmd in ('telemetry.subscribe', 'telemetry.unsubscribe'):
                self.telemetry_calls.append(req)
                if cmd == 'telemetry.unsubscribe':
                    return {'subscription_id': p['subscription_id'], 'stopped': True}
                result = json.loads((ROOT / 'contracts/v3/examples/commands/telemetry.subscribe.result.json').read_text())
                result['subscription_id'] = f'sub_fake_{len(self.telemetry_calls)}'
                return result
            if cmd in ('telemetry.snapshot', 'processes.list', 'tree.slice', 'budgets.get'):
                if cmd == 'processes.list' and self.process_error:
                    return (self.process_error, 'synthetic process observation failure')
                result = json.loads((ROOT / f'contracts/v3/examples/commands/{cmd}.result.json').read_text())
                if cmd == 'processes.list' and self.trend_mode:
                    result['rows'][0]['process_ref'] = 'pc_4242_116444736000000001'
                if cmd == 'telemetry.snapshot' and self.trend_mode:
                    if self.trend_mode == 'refused':
                        return ('partial_coverage', 'synthetic telemetry gap')
                    if self.trend_mode == 'missing':
                        result['trends'] = {'series': [], 'candidates': [], 'candidates_truncated': False, 'unknowns': ['Missing samples and denied handles: coverage unknown.']}
                    else:
                        result['trends']['series'].append({
                            'key': 'system', 'metric': 'cpu_busy_fraction', 'unit': 'fraction', 'max_gap_ms': 2000,
                            'points': [{'offset_ms': t, 'observed_at': f'2026-10-09T12:00:{i:02}Z', 'value': v} for i, (t, v) in enumerate(zip((0, 1000, 2000, 9000, 10000), (0, 0.4, None, 0.8, 1)))],
                            'unknowns': ['Missing samples and sampling gaps remain gaps, not zero.'],
                        })
                if cmd == 'processes.list' and self.process_observed_at:
                    result['observed_at'] = self.process_observed_at
                    for row in result['rows']:
                        row['observed_at'] = self.process_observed_at
                return result
        if cmd == 'tree.slice' and self.found is not None:
            live = any(j['state'] == 'running' for j in self.jobs)
            if live and not p.get('while_reading'):
                return ('partial_coverage', 'fake engine: the sums still grow')
            rows = [('Picked Folder', None, sum(self.found.values()))] + [(n, 0, b) for n, b in self.found.items()]
            return {'anchor_node_id': 'nd_0', 'basis': 'allocated', 'root_generations': [], 'complete': not live, 'live': live, 'aggregate_state': 'provisional_live' if live else 'consistent',
                    'ordering': 'approximate_live' if live else 'exact', 'truncated': False,
                    'nodes': [{'node_id': f'nd_{i}', 'parent': at, 'kind': 'root' if at is None else 'dir', 'name': n, 'depth': 0 if at is None else 1, 'size_bytes': str(b), 'size_unknown_files': 0, 'logical_bytes': str(b),
                               'allocated_bytes': str(b), 'files': b // 1000, 'dirs': len(self.found) if at is None else 0, 'child_count': None, 'folded_count': None, 'coverage': 'partial' if live else 'complete', 'live': live,
                               'ext_family': None, 'modified_at': None} for i, (n, at, b) in enumerate(rows)]}
        if cmd == 'tree.slice':
            delay, root = self.slice_queue.pop(0) if self.slice_queue else (0.0, 'Fake Root')
            time.sleep(delay)
            return {'anchor_node_id': 'nd_atlas', 'basis': 'logical', 'root_generations': [], 'complete': True, 'live': False, 'ordering': 'exact', 'truncated': False,
                    'nodes': [{'node_id': 'nd_atlas', 'kind': 'atlas', 'parent': None, 'name': 'Atlas'}, {'node_id': 'nd_volume', 'kind': 'volume', 'parent': 0, 'name': root},
                              {'node_id': 'nd_' + self.node_prefix + root.replace(' ', '_'), 'kind': 'root', 'parent': 1, 'name': root}][:1 + p['depth']]}  # one level per depth, as the engine answers
        if cmd == 'node.inspect' and self.left_out and p['node_id'] == 'nd_item-000.txt':
            self.left_out_asked.append(req.get('expected_generation'))
            result = json.loads((ROOT / 'contracts/v3/examples/commands/node.inspect.result.json').read_text(encoding='utf-8'))
            result['row'].update({'node_id': p['node_id'], 'coverage': self.left_out_coverage})
            return result
        if cmd == 'tree.children' and self.left_out and p['node_id'] == 'nd_item-000.txt' and not self.children_gate and not self.broken:
            return {'anchor': p['node_id'], 'generation': '7', 'items': [], 'next_cursor': None, 'total': 0, 'budget_hit': False}
        if cmd == 'tree.children':
            if p['node_id'] in self.gone:
                return ('not_found', 'fake engine: no such node')
            if p['node_id'] in self.broken:
                return (self.broken[p['node_id']], 'fake engine: ancestor failed')
            if self.children_gate and p['node_id'] == self.children_gate[0]:
                _, arrived, release = self.children_gate
                self.children_gate = None
                arrived.set()
                if not release.wait(9):
                    return ('deadline_exceeded', 'synthetic children gate expired')
                if self.left_out:
                    return {'anchor': p['node_id'], 'generation': '7', 'items': [], 'next_cursor': None, 'total': 0, 'budget_hit': False}
            if self.nested:
                prefix = f'nd_{self.node_prefix}dir_'
                depth = int(p['node_id'].removeprefix(prefix)) if p['node_id'].startswith(prefix) else 0
                sub = [{**row(f'dir-{depth + 1}', 0), 'node_id': f'{prefix}{depth + 1}', 'kind': 'dir', 'extension': None, 'ext_family': None}] if depth < self.nested_depth else []
                return {'anchor': p['node_id'], 'generation': '7', 'items': sub + [row('leaf.txt', 1)], 'next_cursor': None, 'total': len(sub) + 1, 'budget_hit': False}
            if self.fail_children:
                return ('internal_error', 'fake engine: refresh failed')
            start = int(p['cursor'][2:]) if p.get('cursor') else 0
            if p.get('cursor') and self.stale_once:
                self.stale_once = False
                return ('stale_generation', 'fake engine: the folder changed under the cursor')
            end = min(start + p['limit'], 120)
            items = [row(f'item-{i:03d}.txt', i) for i in range(start, end)]
            if self.left_out and start == 0:
                items[0].update({'kind': 'dir', 'name': 'left-out', 'extension': None, 'ext_family': None, 'logical_bytes': '0', 'allocated_bytes': '0', 'files': 0, 'dirs': 0, 'coverage': 'excluded'})
            return {'anchor': p['node_id'], 'generation': '7', 'items': items, 'next_cursor': f'c_{end}' if end < 120 else None, 'total': 120, 'budget_hit': False}
        if cmd == 'tiers.model':
            tier = {'tier': 1, 'basis': 'device_hint', 'declared_tier': None, 'hint_tier': 1, 'note': 'hint'}
            return {'volumes': self.tier_volumes if self.tier_volumes is not None else [{'volume_id': 'vo_x', 'display_name': 'X:', 'tier': tier, 'online': True, 'writable': True, 'capacity_bytes': '1000000000000', 'free_bytes': '90000000000', 'reserve_bytes': '1', 'free_fraction': 0.09, 'pressure': 'pressure', 'source_eligible': True}],
                    'policy': {'watch_free_fraction': 0.2, 'pressure_free_fraction': 0.1, 'reserve_note': 'r', 'note': 'n'}}
        if cmd == 'placement.candidates':
            self.candidate_sources.append(p['source_volume_id'])
            g = {'group_id': 'cg_a', 'node_id': 'nd_a', 'root_id': 'rt_a', 'name': 'group-a', 'source_bytes': '5000', 'destination_bytes': '5000', 'transfer_bytes': '5000', 'estimate_basis': 'allocated_entries',
                 'estimated_relief_bytes': '5000', 'relief_basis': 'verified_unique_allocation', 'relief_observed_at': None, 'heat': None, 'heat_basis': 'unknown', 'newest_modified_at': None, 'pinned': False, 'active': False, 'protected': False, 'days_since_move': 30, 'coverage': 'complete'}
            groups = self.placement_groups.get(p['source_volume_id'], [g])
            gate, self.candidate_gate = self.candidate_gate, None
            if gate:
                gate[0].set()
                if not gate[1].wait(60):  # every user releases in finally; slow CI runners need the headroom
                    return ('deadline_exceeded', 'synthetic candidate gate expired')
            result = {'source_volume_id': p['source_volume_id'], 'root_generations': [], 'groups': groups, 'excluded_volumes': [], 'note': 'n'}
            if self.legacy_placement_candidates:
                del result['excluded_volumes']
            return result
        if cmd == 'volumes.declare_tier':
            return {'volume': json.loads((ROOT / 'contracts/v3/examples/commands/volumes.declare_tier.result.json').read_text())['volume'], 'preference_recorded_at': '2026-10-01T00:00:00Z'}
        if cmd == 'proposals.get':
            detail = json.loads((ROOT / 'contracts/v3/examples/commands/proposals.get.result.json').read_text())
            detail['summary']['source_volume_id'] = self.saved_source
            return detail
        if cmd == 'proposals.list':
            if self.fail_proposals:
                return ('internal_error', 'synthetic saved scenarios failure')
            return {'proposals': [self.result({'command': 'proposals.get'})['summary']] if self.saved_scenarios else []}
        if cmd == 'placement.simulate':
            self.simulate_overrides.append(p.get('overrides'))
            plan = {'mode': 'simulation', 'algorithm': 'bounded_portfolio_search_v2', 'optimality_claim': False, 'optimality_scope': 's', 'shortfall_optimal': True,
                    'search': {'complete': True, 'nodes_visited': 1, 'node_budget': 10, 'reason': 'exhausted', 'eligible_groups': 1, 'eligible_targets': 1, 'lower_bound_shortfall_bytes': '0'},
                    'proposals': [{'group_id': 'cg_a', 'source_id': 'vo_x', 'target_id': 'vo_y', 'source_bytes_relieved': '5000', 'destination_bytes_required': '5000', 'transfer_bytes': '5000', 'reason': 'bounded_capacity_budget_allocation', 'requires_consent': True, 'executable': True}],
                    'rejected': [], 'pre_rejected': [], 'excluded_volumes': [], 'relief_policy': 'verified_only', 'projected_free_bytes': {}, 'target_free_bytes': '1', 'shortfall_bytes': '0', 'satisfied': True,
                    'transfer_bytes': '5000', 'filesystem_changed': False, 'baseline_shortfall_bytes': '777', 'shortfall_improvement_bytes': '777', 'assumption': 'a', 'heat_policy': p['heat_policy'],
                    'assumptions': [], 'root_generations': [], 'proposal_id': None}
            if self.plan_mode == 'malformed':
                plan['proposals'] = 'none'
            elif self.plan_mode == 'safe':
                allowed = {g['group_id'] for g in self.result({'command': 'placement.candidates', 'payload': p})['groups']}
                if any(o['group_id'] not in allowed for o in p.get('overrides', [])):
                    return ('invalid_request', 'duplicate_or_unknown_group_override')
                plan['proposals'][0]['group_id'] = next(iter(allowed))
                plan['proposals'][0]['executable'] = False
            return plan
        if cmd == 'search.query':
            text = p.get('text', '')
            if text == 'slow':
                time.sleep(1.5)
            name = 'SLOW-RESULT.txt' if text == 'slow' else 'FAST-RESULT.txt'
            generation, cursor, budget = '7', None, False
            if text == 'paged':  # the root's generation moves between the two pages (a watcher run)
                second = p.get('cursor') == 'c_page2'
                name, generation, cursor = ('PAGED-TWO.txt', '8', None) if second else ('PAGED-ONE.txt', '7', 'c_page2')
            hit = {'row': {**row(name, 2 if name == 'PAGED-TWO.txt' else 1), 'location_hint': {'text': 'Fake Root', 'truncated': False}}, 'root_id': 'rt_fake', 'path': {'text': name, 'truncated': False},
                   'match_kind': 'substring', 'highlights': [[0, 4]]}
            hits = [hit]
            if text == 'cut':  # the page ran out of budget before any match
                hits, cursor, budget = [], 'c_cut', True
            return {'generation': generation, 'hits': hits, 'next_cursor': cursor, 'budget_hit': budget, 'index_state': 'building', 'partial': True, 'substring_searched': True,
                    'roots': [{'root_id': 'rt_fake', 'scan_state': 'scanning', 'coverage': 'partial'}]}
        return ('capability_unavailable', f'fake engine: {cmd} not implemented')

    def start(self) -> None:
        engine = self
        # Give each server its own stop signal, including when this fixture is reused.
        stopped = self._stopped = threading.Event()

        class Handler(BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.0'

            def log_message(self, *a):
                pass

            def _send(self, status: int, body: bytes, ctype: str) -> None:
                try:
                    self.send_response(status)
                    self.send_header('Content-Type', ctype)
                    self.send_header('Content-Length', str(len(body)))
                    self.send_header('Cache-Control', 'no-store')
                    self.end_headers()
                    self.wfile.write(body)
                except OSError:
                    pass  # the page aborted this request (a superseded search): nobody is listening

            def do_GET(self) -> None:
                path = urlsplit(self.path).path
                if path == '/api/v3/events':
                    if self.headers.get('X-Loomward-Token') != TOKEN:
                        return self._send(403, b'{}', 'application/json')
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.send_header('Cache-Control', 'no-store')
                    self.end_headers()
                    events: queue.Queue[dict] = queue.Queue()
                    with engine.events_lock:
                        engine.subscribers.add(events)
                        seq = engine.seq
                    try:
                        hello = {'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': seq, 'event': 'stream.hello', 'at': '2026-10-01T00:00:00Z', 'catalog_rev': None, 'state_rev': None,
                                 'data': {'session_started_at': '2026-10-01T00:00:00Z', 'epoch': EPOCH, 'last_seq': seq, 'oldest_replayable_seq': 1, 'dataset_class': 'synthetic'}}
                        self.wfile.write(f'id: {EPOCH}.{seq}\nevent: stream.hello\ndata: '.encode() + json.dumps(hello).encode() + b'\n\n')
                        self.wfile.flush()
                        while not stopped.is_set():
                            try:
                                ev = events.get(timeout=0.1)
                                self.wfile.write(f"id: {ev['epoch']}.{ev['seq']}\nevent: {ev['event']}\ndata: {json.dumps(ev)}\n\n".encode())
                            except queue.Empty:
                                self.wfile.write(b': heartbeat\n\n')
                            self.wfile.flush()
                    except OSError:
                        pass
                    finally:
                        with engine.events_lock:
                            engine.subscribers.discard(events)
                    return
                file = (DIST / ('index.html' if path in ('/', '') else path.lstrip('/'))).resolve()
                try:
                    if DIST.resolve() not in file.parents and file != DIST.resolve() / 'index.html':
                        raise FileNotFoundError
                    self._send(200, file.read_bytes(), MIME.get(file.suffix, 'application/octet-stream'))
                except OSError:
                    self._send(404, b'not found', 'text/plain')

            def do_POST(self) -> None:
                if urlsplit(self.path).path != '/api/v3/call' or self.headers.get('X-Loomward-Token') != TOKEN:
                    return self._send(403, b'{}', 'application/json')
                req = json.loads(self.rfile.read(int(self.headers.get('Content-Length', '0'))))
                res = engine.result(req)
                base = {'protocol': 'loomward/3', 'request_id': req['request_id']}
                if isinstance(res, tuple):
                    out = {**base, 'ok': False, 'error': {'code': res[0], 'message': res[1], 'retryable': res[0] == 'stale_generation', 'detail': {'reason': res[2]} if len(res) > 2 else None}}
                else:
                    out = {**base, 'ok': True, 'result': res, 'meta': {'served_at': '2026-10-01T00:00:00Z', 'elapsed_ms': 0, 'dataset_class': 'synthetic', 'budget_hit': False, 'catalog_rev': '1', 'state_rev': None}}
                self._send(200, json.dumps(out).encode(), 'application/json')

        self.server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.server.daemon_threads = True
        # The accept loop polls for shutdown, not for HTTP/SSE events. Don't pay the
        # stdlib's half-second teardown on every short-lived browser scenario.
        threading.Thread(target=self.server.serve_forever, kwargs={'poll_interval': 0.05}, daemon=True).start()

    def stop(self, page: Page | None = None) -> None:
        """Stop serving. `page`: one that stays open and still shows this engine. It leaves first, or its
        next request is refused, and the browser logs that as an error the whole run is judged by."""
        if page:
            page.goto('about:blank')
        if self.server:
            self._stopped.set()  # stop even streams whose browser page is still connected
            self.server.shutdown()
            self.server.server_close()


# --- Explorer ---------------------------------------------------------------------------------------

def check_explorer_mock(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/explorer')
    page.reload()  # a hash-only navigation retains the roots revoked by the collections check
    expect(page.get_by_role('heading', name='Explorer', level=1)).to_be_visible()
    expect(rows(page).first).to_be_visible()
    main = page.locator('main')

    # hidden and bidi characters are shown as badges and never reach the DOM as themselves
    expect(main.get_by_text('U+202E RLO', exact=True).first).to_be_visible()  # the corpus also has an RLO folder (L10)
    expect(main.get_by_text('U+200B ZWSP', exact=True)).to_be_visible()
    expect(main.get_by_text('U+200D ZWJ', exact=True)).to_be_visible()
    ok(CONTROL_CHARS.search(main.inner_text()) is None, 'no bidi or zero-width character is left in the rendered text, only badges')
    ok(page.get_by_text('hidden characters', exact=True).count() >= 2, 'rows with hidden characters are tagged')
    shoot('explorer')

    # sort
    first = lambda: rows(page).first.locator('th').first.inner_text().strip()  # the copy checkbox precedes the name
    by_size = first()
    page.get_by_label('Sort').select_option('name_asc')
    expect(rows(page).first.locator('th').first).not_to_have_text(by_size)
    ok(first().startswith('"><svg/onload=alert(1)>'), 'name sort puts the quote-leading name first')
    page.get_by_label('Sort').select_option('size_desc')
    expect(rows(page).first.locator('th').first).to_have_text(by_size)
    print('PASS sort by name and back to size')

    # basis
    page.get_by_role('button', name='Allocated', exact=True).click()
    expect(page.get_by_role('button', name='Allocated', exact=True)).to_have_attribute('aria-pressed', 'true')
    expect(page.locator('th.basis')).to_have_text('Allocated')
    page.get_by_role('button', name='Logical', exact=True).click()
    expect(page.locator('th.basis')).to_have_text('Logical')
    print('PASS size basis toggles and marks its column')

    # search filters
    page.get_by_placeholder('Search names').fill('delta')
    page.get_by_label('Kind').select_option('dir')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_text('Search results for')).to_be_visible()
    expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    kinds = rows(page).locator('td:nth-child(2)').all_inner_texts()
    ok(len(kinds) > 0 and set(kinds) == {'dir'}, 'kind filter keeps folders only')
    # tiers, highlights and the keyboard: Down from the box walks the Inspect buttons, Escape returns
    marks = rows(page).locator('th mark').all_inner_texts()
    ok(len(marks) > 0 and all(m.lower() == 'delta' for m in marks), 'search highlights mark the matched text')
    ok(rows(page).first.locator('td').nth(5).inner_text().startswith('prefix'), 'each hit names its match tier')
    box = page.get_by_placeholder('Search names')
    box.focus()
    box.press('ArrowDown')
    first = rows(page).nth(0).get_by_role('button', name='Inspect')
    expect(first).to_be_focused()
    first.press('ArrowDown')
    expect(rows(page).nth(1).get_by_role('button', name='Inspect')).to_be_focused()
    page.keyboard.press('Escape')
    expect(box).to_be_focused()
    page.get_by_placeholder('Search names').fill('d')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_role('list', name='Search coverage')).to_contain_text('one character searches whole names (or the name before a dot); two also search name and word starts.')
    print('PASS search tiers, highlights, short-text notice and keyboard walk')
    page.get_by_label('Kind').select_option('any')
    page.get_by_placeholder('Search names').fill('')
    page.get_by_label('Extension').fill('pdf')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    names = rows(page).locator('th:first-child').all_inner_texts()
    ok(len(names) > 0 and all(n.split('\n')[0].endswith('.pdf') for n in names), 'extension filter alone searches and matches only that extension')
    page.get_by_label('Extension').fill('')
    page.get_by_role('button', name='Clear search').click()
    expect(page.locator('main nav[aria-label="Location"]')).to_be_visible()


def check_explorer_context(browser, shots: Path | None = None) -> None:
    """Returning to Explorer restores controls, never cached rows or stale scope authority."""
    class ContextEngine(FakeEngine):
        def __init__(self):
            super().__init__()
            self.calls: list[dict] = []
            self.revision = 1
            self.held = None

        def result(self, req):
            command, payload = req['command'], req.get('payload') or {}
            self.calls.append({'command': command, 'payload': dict(payload)})
            revision = self.revision
            held = None
            if command == 'search.query' and payload.get('text') == 'held' and self.held:
                held, self.held = self.held, None
                held[0].set()
                if not held[1].wait(9):
                    return ('deadline_exceeded', 'context fixture search gate expired')
            if command == 'node.inspect' and payload.get('node_id') == 'nd_linked_context':
                result = json.loads((ROOT / 'contracts/v3/examples/commands/node.inspect.result.json').read_text(encoding='utf-8'))
                result['row']['node_id'] = 'nd_linked_context'
                result['row']['name'] = 'Linked context target'
                return result
            result = super().result(req)
            if command == 'search.query' and isinstance(result, dict):
                for hit in result['hits']:
                    hit['root_id'] = payload.get('root_id') or 'rt_fake'
                    hit['row']['name'] = f"{payload['text'].upper()}-{hit['row']['name']}-v{revision}"
            if held:
                held[2].set()
            return result

    engine = ContextEngine()
    engine.roots.append(engine.fake_root('Synthetic A'))
    engine.roots.append(engine.fake_root('Synthetic B'))
    root_a, root_b = [root['root_id'] for root in engine.roots]
    engine.start()
    context = browser.new_context(viewport={'width': 1360, 'height': 900})
    context.set_default_timeout(8000)
    if shots:
        context.tracing.start(screenshots=True, snapshots=True)
    page = context.new_page()
    searches = lambda: [call['payload'] for call in engine.calls if call['command'] == 'search.query']
    release = None

    def away():
        open_view(page, 'Grants & health')
        expect(page.locator('main h1')).not_to_have_text('Explorer')

    def back():
        open_view(page, 'Explorer')
        expect(page.locator('main h1')).to_have_text('Explorer')
        expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')

    try:
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/explorer'")
        expect(rows(page)).to_have_count(50)
        box = page.get_by_placeholder('Search names')
        scope = page.get_by_label('Search scope', exact=True)
        kind = page.get_by_role('combobox', name=re.compile(r'^Kind\b'))
        size = page.get_by_role('combobox', name=re.compile(r'^Size\b'))
        sort = page.get_by_role('combobox', name=re.compile(r'^Sort\b'))
        scope.select_option(root_a)
        box.fill('paged ext:txt modified:<1d')
        page.get_by_role('button', name='Search', exact=True).click()
        expect(page.get_by_text('PAGED-PAGED-ONE.txt-v1', exact=True)).to_be_visible()
        submitted = searches()[-1].copy()
        ok(submitted['root_id'] == root_a and submitted['modified_after'] is not None,
           'M75 control: a real browser submitted a scoped search with frozen time bounds')
        page.get_by_role('button', name='Load more', exact=True).click()
        expect(rows(page)).to_have_count(2)
        rows(page).first.get_by_role('checkbox').check()
        box.fill('unsubmitted ext:pdf')
        scope.select_option(root_b)
        kind.select_option('dir')
        page.get_by_label('Extension', exact=True).fill('png')
        size.select_option('1073741824')
        away()
        engine.revision = 2
        before = len(searches())
        back()
        ok(box.input_value() == 'unsubmitted ext:pdf', 'M75 navigation retains the unapplied draft')
        expect(scope).to_have_value(root_b)
        expect(kind).to_have_value('dir')
        expect(page.get_by_label('Extension', exact=True)).to_have_value('png')
        expect(size).to_have_value('1073741824')
        expect(page.get_by_label('Applied search scope')).to_contain_text('Synthetic A')
        expect(page.get_by_role('list', name='Filters applied to these results')).to_contain_text('Extension: .txt')
        expect(page.get_by_text('PAGED-PAGED-ONE.txt-v2', exact=True)).to_be_visible()
        expect(rows(page)).to_have_count(1)
        expect(rows(page).first.get_by_role('checkbox')).not_to_be_checked()
        ok(searches()[before:] == [submitted], 'M75 return refetches the submitted first page, not the draft or cursor')
        if shots:
            page.screenshot(path=str(shots / 'explorer-context-search-1360.png'), full_page=True)

        # Browsing retains location/basis; a folder removed while away uses the existing ancestor fallback.
        engine.nested = True
        page.get_by_role('button', name='Clear search', exact=True).click()
        crumbs = page.locator('main nav[aria-label="Location"]')
        for depth in (1, 2):
            page.locator('main table.tbl').get_by_role('button', name=f'dir-{depth}', exact=True).click()
            expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
        page.get_by_role('button', name='Allocated', exact=True).click()
        sort.select_option('name_asc')
        expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
        away()
        back()
        expect(crumbs.get_by_role('button', name='dir-2', exact=True)).to_have_attribute('aria-current', 'location')
        expect(page.get_by_role('button', name='Allocated', exact=True)).to_have_attribute('aria-pressed', 'true')
        expect(sort).to_have_value('name_asc')
        away()
        engine.gone.add('nd_dir_2')
        back()
        expect(page.locator('#explorer-notice')).to_contain_text('dir-2 is no longer in the catalogue')
        expect(crumbs.get_by_role('button', name='dir-1', exact=True)).to_have_attribute('aria-current', 'location')
        engine.gone.clear()

        scope.select_option(root_a)
        box.fill('fast')
        page.get_by_role('button', name='Search', exact=True).click()
        expect(page.get_by_text('FAST-FAST-RESULT.txt-v2', exact=True)).to_be_visible()
        away()
        engine.roots = [root for root in engine.roots if root['root_id'] != root_a]
        before = len(searches())
        back()
        expect(page.get_by_label('Applied search scope')).to_contain_text('Search paused')
        expect(rows(page).get_by_role('checkbox')).to_have_count(0)
        ok(len(searches()) == before, 'M75 revoked scope is blocked without a wider search')

        # A real SSE identity change while another view is open must invalidate cached identifiers.
        scope.select_option(root_b)
        box.fill('fast')
        page.get_by_role('button', name='Search', exact=True).click()
        expect(page.get_by_text('FAST-FAST-RESULT.txt-v2', exact=True)).to_be_visible()
        away()
        wait_until(page, lambda: bool(engine.subscribers))
        engine.roots[0]['display_path']['text'] = 'Synthetic B after reconnect'
        engine.seq += 1
        engine.publish({'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': engine.seq, 'event': 'stream.lagged',
                        'at': '2026-10-31T12:00:00Z', 'catalog_rev': None, 'state_rev': None,
                        'data': {'reason': 'epoch_changed', 'dropped': None, 'resync': ['roots']}})
        expect(page.locator('main').get_by_text('Synthetic B after reconnect', exact=True).first).to_be_visible()
        before = len(searches())
        back()
        expect(page.get_by_label('Applied search scope')).to_contain_text('Search paused')
        expect(scope.locator('option:checked')).to_have_text('Choose a search scope')
        ok(len(searches()) == before, 'M75 reconnect while away requires a new explicit scope')

        scope.select_option(root_b)
        box.fill('fast')
        page.get_by_role('button', name='Search', exact=True).click()
        expect(page.get_by_text('FAST-FAST-RESULT.txt-v2', exact=True)).to_be_visible()
        away()
        page.evaluate("location.hash = '#/explorer?q=paged'")
        expect(page.get_by_text('PAGED-PAGED-ONE.txt-v2', exact=True)).to_be_visible()
        ok(searches()[-1]['root_id'] is None and box.input_value() == 'paged', 'M75 an explicit query link overrides remembered context')
        away()
        before = len(searches())
        page.evaluate("location.hash = '#/explorer?node=nd_linked_context'")
        expect(page.get_by_role('heading', name='Linked context target', exact=True)).to_be_visible()
        ok(len(searches()) == before, 'M75 an explicit node link does not restore an old search')

        # The old component's delayed answer cannot replace a fresh return or mutate its saved controls.
        scope.select_option(root_b)
        arrived, release, finished = threading.Event(), threading.Event(), threading.Event()
        engine.held = (arrived, release, finished)
        box.fill('held')
        page.get_by_role('button', name='Search', exact=True).click()
        wait_until(page, arrived.is_set)
        away()
        engine.revision = 3
        back()
        expect(page.get_by_text('HELD-FAST-RESULT.txt-v3', exact=True)).to_be_visible()
        release.set()
        wait_until(page, finished.is_set)
        page.wait_for_timeout(150)
        expect(page.get_by_text('HELD-FAST-RESULT.txt-v2', exact=True)).to_have_count(0)
        expect(page.get_by_text('HELD-FAST-RESULT.txt-v3', exact=True)).to_be_visible()
        expect(box).to_have_value('held')
        print('PASS Explorer context: draft/submitted, fresh rows, nested basis, revocation, reconnect, links and late replies')
    finally:
        if release:
            release.set()
        if engine.held:
            engine.held[1].set()
        if shots:
            context.tracing.stop(path=str(shots / 'explorer-context-trace.zip'))
        context.close()
        engine.stop()


def open_fresh_explorer(page: Page, engine: FakeEngine) -> None:
    """Start Explorer in a new document. A goto that changes only the fragment keeps the page, and Explorer
    restores its remembered context on every remount in the same connection, so a check that needs a
    fresh view cannot rely on it."""
    page.goto('about:blank')
    page.goto(f'{engine.base}/#token={TOKEN}')
    page.evaluate("location.hash = '#/explorer'")


def check_explorer_engine(page: Page, engine: FakeEngine) -> None:
    open_fresh_explorer(page, engine)
    expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
    expect(rows(page)).to_have_count(50)

    # a slow answer for an old search never overwrites a newer one
    box = page.get_by_placeholder('Search names')
    box.fill('slow')
    page.get_by_role('button', name='Search', exact=True).click()
    box.fill('fast')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_text('FAST-RESULT.txt')).to_be_visible()
    coverage = page.get_by_role('list', name='Search coverage')
    expect(coverage).to_contain_text('still being scanned')
    expect(coverage).to_contain_text('not proof of absence')
    page.wait_for_timeout(2000)
    ok(page.get_by_text('SLOW-RESULT.txt').count() == 0 and page.get_by_text('FAST-RESULT.txt').count() == 1, 'a slow reply for an older search is dropped')
    # a root generation that moves between pages (every watcher run) does not restart a search
    box.fill('paged')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.get_by_text('PAGED-ONE.txt')).to_be_visible()
    page.get_by_role('button', name='Load more').click()
    expect(page.get_by_text('PAGED-TWO.txt')).to_be_visible()
    ok(page.get_by_text('PAGED-ONE.txt').count() == 1 and page.get_by_text('starts again from the top').count() == 0,
       'search paging continues across a root generation change')
    box.fill('cut')
    page.get_by_role('button', name='Search', exact=True).click()
    expect(page.locator('main table tbody')).to_contain_text('Nothing found yet')
    print('PASS an empty budget-cut search page reads as unfinished, not as no matches')
    page.get_by_role('button', name='Clear search').click()
    expect(rows(page)).to_have_count(50)

    # a cursor that went stale restarts the listing from the top, with a notice
    notice_h = page.locator('#explorer-notice').element_handle()  # 4.1.3: a persistent region, empty until it speaks
    ok(notice_h.text_content() == '' and notice_h.get_attribute('role') == 'status', 'the Explorer notice region is in the page, empty, before it has anything to say')
    engine.stale_once = True
    page.get_by_role('button', name='Load more').click()
    expect(page.get_by_text('starts again from the top')).to_be_visible()
    ok(notice_h.evaluate('e => e.isConnected && e.textContent.includes("starts again")'), 'the restart notice is spoken by the region that was already there')
    expect(rows(page)).to_have_count(50)
    page.get_by_role('button', name='Load more').click()
    expect(rows(page)).to_have_count(100)
    print('PASS a stale cursor restarts from the first page, then paging continues')

    # tree.invalidated followed by a failed refresh: the error shows and no stale row stays
    engine.fail_children = True
    engine.invalidate()
    expect(page.get_by_role('alert').filter(has_text='refresh failed')).to_be_visible()
    ok(page.get_by_text('item-000.txt').count() == 0, 'after tree.invalidated and a failed refresh no stale row remains')
    ok('Showing 0 of unknown' in page.locator('main').inner_text(), 'the count falls back to 0 of unknown, not the old total')
    engine.fail_children = False
    engine.invalidate()
    expect(page.get_by_text('item-000.txt')).to_be_visible()
    expect(page.get_by_role('alert').filter(has_text='refresh failed')).to_have_count(0)
    print('PASS the next successful refresh brings the rows back and clears the error')

    # an excluded folder was not counted, which is not the same as empty (invariant 4)
    engine.left_out = True
    engine.invalidate()
    left_out = rows(page).filter(has_text='left-out')
    expect(left_out).to_contain_text('excluded')
    ok(left_out.locator('td.num').all_inner_texts() == ['not counted'] * 3, f"an excluded folder's sizes and file count read not counted, never 0: {left_out.locator('td.num').all_inner_texts()}")
    # opened, it lists nothing, and that does not show it to be empty either; a folder that was fully read says no more than that
    row_button = left_out.get_by_role('button', name='left-out', exact=True)
    row_button.focus()
    engine.invalidate()
    page.wait_for_timeout(500)
    expect(row_button).to_be_focused()  # a refresh of the same list leaves the focus alone
    # a refresh that arrives while the folder opens must not lose the keyboard's place either
    arrived, release = threading.Event(), threading.Event()
    engine.children_gate = ('nd_item-000.txt', arrived, release)
    page.keyboard.press('Enter')
    wait_until(page, arrived.is_set)
    again = threading.Event()
    engine.children_gate = ('nd_item-000.txt', again, release)
    engine.invalidate()
    wait_until(page, again.is_set)  # the refresh has asked anew, and the first answer no longer counts
    release.set()
    here = page.locator('button.crumb[aria-current="location"]')
    expect(here).to_have_text('left-out')
    expect(here).to_be_focused()
    expect(page.locator('#explorer-notice')).to_have_text('The coverage of this folder is excluded, so it may not be empty.')  # the region that is read out
    expect(page.locator('main table tbody')).to_have_text('Nothing to show.')
    ok(engine.left_out_asked == ['7'], f'the coverage is asked for once, of the generation that was listed: {engine.left_out_asked}')
    engine.left_out_asked.clear()
    engine.left_out_coverage = 'complete'
    engine.invalidate()
    wait_until(page, lambda: len(engine.left_out_asked) == 1)
    page.wait_for_timeout(300)
    expect(page.locator('#explorer-notice')).to_have_text('')
    print('PASS an opened folder that was not fully read says so instead of looking empty')
    # a folder that is gone when it is pressed: the error shows, and the keyboard goes on from the path above the list
    page.locator('nav.crumbs button.crumb, button.crumb').filter(has_text='Fake Root').first.click()
    expect(rows(page)).to_have_count(50)
    engine.broken['nd_item-000.txt'] = 'internal_error'
    row_button.focus()
    page.keyboard.press('Enter')
    expect(page.get_by_role('alert').filter(has_text='ancestor failed')).to_be_visible()
    expect(here).to_be_focused()
    engine.broken.clear()
    page.locator('button.crumb').filter(has_text='Fake Root').first.click()
    expect(rows(page)).to_have_count(50)
    # a reader who left the row while the list was refreshed is not called back when the row goes away
    arrived, release = threading.Event(), threading.Event()
    row_button.focus()
    engine.left_out = False
    engine.children_gate = ('nd_Fake_Root', arrived, release)
    engine.invalidate()
    wait_until(page, arrived.is_set)
    page.evaluate('document.activeElement.blur()')
    release.set()
    expect(left_out).to_have_count(0)
    page.wait_for_timeout(200)
    ok(page.evaluate('document.activeElement === document.body'), 'a refresh does not take the focus from a reader who left the row')
    expect(rows(page)).to_have_count(50)


def check_explorer_fallback(page: Page, engine: FakeEngine) -> None:
    # #198: a saved breadcrumb whose node vanished keeps the reader at the deepest ancestor that still lists
    crumbs = page.locator('main nav[aria-label="Location"]')
    notice = page.locator('#explorer-notice')
    engine.nested = True
    open_fresh_explorer(page, engine)
    expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
    for n in (1, 2, 3):
        page.locator('main table.tbl').get_by_role('button', name=f'dir-{n}', exact=True).click()
        expect(crumbs).to_contain_text(f'dir-{n}')
        expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')  # listed, so it is a saved breadcrumb
    engine.gone = {'nd_dir_2', 'nd_dir_3'}
    current = crumbs.get_by_role('button', name='dir-3', exact=True)
    current.focus()
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Tab')
    expect(current).to_be_focused()
    engine.invalidate()
    expect(notice).to_contain_text('dir-3 is no longer in the catalogue')
    ok(crumbs.inner_text().split() == ['Fake', 'Root', '›', 'dir-1'], f'the view climbed to the deepest folder that still lists, not the top level: {crumbs.inner_text()!r}')
    ok('moved up to dir-1' in notice.text_content() and notice.get_attribute('role') == 'status', 'the notice names the lost folder and the folder shown, in the existing status region')
    expect(rows(page)).to_have_count(2)
    expect(crumbs.get_by_role('button', name='dir-1', exact=True)).to_be_focused()
    page.keyboard.press('Tab')
    expect(page.get_by_role('checkbox', name='Select dir-2', exact=True)).to_be_focused()
    # the next action the reader takes clears the notice
    engine.gone = set()
    page.locator('main table.tbl').get_by_role('button', name='dir-2', exact=True).click()
    expect(notice).to_have_text('')
    expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    # The focused row can vanish with its containing folder before it is activated.
    folder = page.locator('main table.tbl').get_by_role('button', name='dir-3', exact=True)
    folder.focus()
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Tab')
    expect(folder).to_be_focused()
    engine.gone = {'nd_dir_2', 'nd_dir_3'}
    engine.invalidate()
    expect(notice).to_contain_text('dir-2 is no longer in the catalogue')
    expect(crumbs.get_by_role('button', name='dir-1', exact=True)).to_be_focused()
    page.keyboard.press('Tab')
    expect(page.get_by_role('checkbox', name='Select dir-2', exact=True)).to_be_focused()
    engine.gone = set()
    page.locator('main table.tbl').get_by_role('button', name='dir-2', exact=True).click()
    page.locator('main table.tbl').get_by_role('button', name='dir-3', exact=True).click()
    expect(crumbs).to_contain_text('dir-3')
    expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    # the ancestor it climbs to fails too: the error shows, with no rows and no claim that the view moved
    engine.gone = {'nd_dir_3'}
    engine.broken = {'nd_dir_2': 'internal_error'}
    engine.invalidate()
    expect(page.get_by_role('alert').filter(has_text='ancestor failed')).to_be_visible()
    ok(notice.text_content() == '', f'a failed ancestor listing publishes no "moved up" notice: {notice.text_content()!r}')
    ok(page.get_by_text('leaf.txt').count() == 0, 'a failed ancestor listing leaves no rows on screen')
    engine.gone = set()
    engine.broken = {}
    engine.invalidate()
    expect(rows(page)).to_have_count(2)
    page.locator('main table.tbl').get_by_role('button', name='dir-3', exact=True).click()
    expect(crumbs).to_contain_text('dir-3')
    expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    # no ancestor lists any more (an engine restart): the view returns to the starting points, and says so
    engine.gone = {'nd_Fake_Root', 'nd_dir_1', 'nd_dir_2', 'nd_dir_3'}
    # The epoch refresh and breadcrumb recovery both read the replacement starting points.
    engine.slice_queue = [(0.0, 'New Root'), (0.0, 'New Root')]
    current.focus()
    page.keyboard.press('Shift+Tab')
    page.keyboard.press('Tab')
    engine.invalidate()
    expect(notice).to_contain_text('dir-3 is no longer in the catalogue')
    expect(notice).to_contain_text('went back to the top level')
    ok(crumbs.inner_text().split() == ['New', 'Root'], f'with the whole saved chain gone the view shows the new starting point: {crumbs.inner_text()!r}')
    expect(crumbs.get_by_role('button', name='New Root')).to_be_focused()
    page.keyboard.press('Tab')
    expect(page.get_by_role('checkbox', name='Select dir-1', exact=True)).to_be_focused()
    engine.gone = set()
    engine.nested = False
    print('PASS a vanished folder keeps the reader at the nearest folder that still exists, and says so')


def check_explorer_reissued_ids(page: Page, engine: FakeEngine) -> None:
    crumbs = page.locator('main nav[aria-label="Location"]')
    notice = page.locator('#explorer-notice')
    engine.nested = True
    open_fresh_explorer(page, engine)
    for n in (1, 2, 3):
        folder = page.locator('main table.tbl').get_by_role('button', name=f'dir-{n}', exact=True)
        folder.focus()
        folder.press('Enter')
        expect(crumbs).to_contain_text(f'dir-{n}')
        expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    engine.gone = {'nd_Fake_Root', 'nd_dir_1', 'nd_dir_2', 'nd_dir_3'}
    engine.node_prefix = 'new_'
    engine.nested_depth = 1
    crumbs.get_by_role('button', name='dir-3', exact=True).focus()
    engine.invalidate()
    expect(notice).to_contain_text('dir-3 is no longer in the catalogue')
    expect(notice).to_contain_text('moved up to dir-1')
    expect(crumbs.get_by_role('button')).to_have_count(2)
    expect(crumbs.get_by_role('button', name='dir-1', exact=True)).to_be_focused()
    print('PASS reissued node IDs resolve the old path to its deepest surviving ancestor')

    # A second rebuild keeps the whole path. Moving focus during recovery must be respected.
    engine.nested_depth = 3
    engine.invalidate()
    for n in (2, 3):
        page.locator('main table.tbl').get_by_role('button', name=f'dir-{n}', exact=True).click()
        expect(crumbs).to_contain_text(f'dir-{n}')
        expect(page.locator('main .tbl-wrap')).to_have_attribute('aria-busy', 'false')
    for prefix in ('again_', 'later_'):
        engine.gone.update({f'nd_{engine.node_prefix}Fake_Root', *(f'nd_{engine.node_prefix}dir_{n}' for n in (1, 2, 3))})
        engine.node_prefix = prefix
        arrived, release = threading.Event(), threading.Event()
        engine.children_gate = (f'nd_{prefix}Fake_Root', arrived, release)
        crumbs.get_by_role('button', name='dir-3', exact=True).focus()
        engine.invalidate()
        try:
            wait_until(page, arrived.is_set)
            search = page.get_by_role('searchbox', name='Search names')
            search.focus()
            if prefix == 'later_':
                search.fill('fast')
                search.press('Enter')
                expect(page.get_by_text('FAST-RESULT.txt', exact=True)).to_be_visible()
        finally:
            release.set()
        if prefix == 'again_':
            expect(notice).to_contain_text('this folder is still available')
            expect(crumbs.get_by_role('button')).to_have_count(4)
            expect(crumbs.get_by_role('button', name='dir-3', exact=True)).to_have_attribute('aria-current', 'location')
        else:
            page.wait_for_timeout(200)
            expect(page.get_by_text('FAST-RESULT.txt', exact=True)).to_be_visible()
            expect(notice).to_have_text('')
            expect(crumbs).to_have_count(0)
        expect(search).to_be_focused()
    engine.node_prefix = ''
    engine.nested = False
    engine.gone = set()
    print('PASS restored paths stay honest; recovery respects moved focus and cannot replace a newer search')


def check_explorer_starts(page: Page, engine: FakeEngine) -> None:
    # the first tree.slice is slow and a tree.invalidated starts a second, fast one: the old answer must not win
    engine.slice_queue = [(1.5, 'Old Root'), (0.0, 'Fake Root')]
    open_fresh_explorer(page, engine)
    expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
    page.wait_for_timeout(300)
    engine.invalidate()
    expect(page.locator('main nav[aria-label="Location"]')).to_contain_text('Fake Root')
    page.wait_for_timeout(2000)
    ok(page.locator('main nav[aria-label="Location"]').inner_text().strip() == 'Fake Root' and page.get_by_text('Old Root').count() == 0, 'a slow starting-point reply for an older session state is dropped')


def check_tiers_refused(page: Page, engine: FakeEngine) -> None:
    # every reply is unsound: the page must refuse them whole, show no figure from them, and not crash
    for mode, note in (('executable', 'an executable proposal'), ('malformed', 'a malformed plan')):
        engine.plan_mode = mode
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/tiers'")
        expect(page.get_by_role('heading', name='Tiers', level=1)).to_be_visible()
        expect(rows(page).first).to_be_visible()
        page.get_by_role('button', name='Simulate', exact=True).click()
        expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
        expect(page.get_by_text('No trustworthy plan: nothing to compare').first).to_be_visible()
        text = page.locator('main').inner_text()
        ok('777' not in text and 'Already met' not in text and 'Not met' not in text, f'{note} is refused: no baseline or result figure is shown from it')
        page.get_by_role('row', name=re.compile('^Do nothing')).get_by_role('button', name='Show').click()
        expect(page.get_by_role('heading', name='Do nothing', level=2)).to_be_visible()
        expect(page.get_by_text('No trustworthy plan: nothing to compare').first).to_be_visible()
        ok('short of the target' not in page.locator('main').inner_text(), f'{note}: the do-nothing section makes no claim about the target')


def check_tiers_loading_followups(page: Page, engine: FakeEngine) -> None:
    engine.fail_proposals = True
    page.goto(f'{engine.base}/#token={TOKEN}')
    page.evaluate("location.hash = '#/tiers'")
    panel = page.locator('section[aria-labelledby="h-vol"]')
    saved = page.locator('section[aria-labelledby="h-saved"]')
    expect(saved.get_by_role('alert')).to_contain_text('synthetic saved scenarios failure')
    expect(panel.get_by_role('heading', name='X:', exact=True)).to_be_visible()
    expect(panel).to_have_attribute('aria-busy', 'false')
    ok(True, 'Tiers keeps volumes and scopes proposals.list errors to saved scenarios')

    engine.fail_proposals = False
    engine.saved_scenarios = True
    page.reload()
    button = saved.get_by_role('button', name=re.compile('Show saved scenario'))
    expect(button).to_be_visible()
    expect(panel).to_have_attribute('aria-busy', 'false')
    arrived, release = threading.Event(), threading.Event()
    engine.candidate_gate = (arrived, release)
    try:
        panel.get_by_label('Declared tier for X:').select_option('2')
        wait_until(page, arrived.is_set)
        expect(panel).to_have_attribute('aria-busy', 'true')
        button.click()
        expect(page.get_by_role('heading', name='Placement plan', level=2)).to_be_visible()  # durable: the live-region sentence can be replaced
    finally:
        release.set()
    expect(panel).to_have_attribute('aria-busy', 'false')
    expect(panel.get_by_role('heading', name='X:', exact=True)).to_be_visible()
    ok(True, 'concurrent saved scenario loading cannot strand the model loading flag')
    engine.saved_scenarios = False


# --- Tiers ------------------------------------------------------------------------------------------

def declare_tier(page: Page, engine: FakeEngine, panel, tier: str) -> None:
    """Declares a tier and returns only once the reload it triggers has been served and applied.

    `aria-busy` covers the reload but not the declare round trip before it, so on its own it reads
    'false' straight after the change and a later step can race the reload (which discards a
    scenario that is loading, `loadModel` bumps its ticket)."""
    expect(panel).to_have_attribute('aria-busy', 'false')
    before = {c: engine.served.get(c, 0) for c in ('volumes.declare_tier', 'proposals.list')}
    panel.get_by_label('Declared tier for X:').select_option(tier)
    wait_until(page, lambda: all(engine.served.get(c, 0) > n for c, n in before.items()))
    expect(panel).to_have_attribute('aria-busy', 'false')


def check_tiers_source_eligibility(page: Page, engine: FakeEngine) -> None:
    template = engine.result({'command': 'tiers.model'})['volumes'][0]
    engine.tier_volumes = [
        {**template, 'volume_id': 'vo_blocked', 'display_name': 'Blocked', 'source_eligible': False},
        {**template, 'pressure': 'ok'},
        {**template, 'volume_id': 'vo_other', 'display_name': 'Other', 'pressure': 'ok'},
    ]
    engine.candidate_sources.clear()
    page.goto(f'{engine.base}/#token={TOKEN}')
    page.evaluate("location.hash = '#/tiers'")
    panel = page.locator('section[aria-labelledby="h-vol"]')
    selected = panel.get_by_role('button', name=re.compile('^Source volume'))
    expect(selected).to_contain_text('X:')
    expect(panel.get_by_role('button', name=re.compile(r'^Use as source\s*:\s*Blocked$'))).to_be_disabled()
    panel.get_by_role('button', name=re.compile(r'^Use as source\s*:\s*Other$')).click()
    expect(selected).to_contain_text('Other')
    declare_tier(page, engine, panel, '2')
    expect(selected).to_contain_text('Other')
    engine.tier_volumes[2]['source_eligible'] = False
    declare_tier(page, engine, panel, '3')
    expect(selected).to_contain_text('X:')
    expect(panel.get_by_role('button', name=re.compile(r'^Use as source\s*:\s*Other$'))).to_be_disabled()
    engine.tier_volumes[1]['source_eligible'] = False
    engine.saved_scenarios = True
    declare_tier(page, engine, panel, '4')
    expect(selected).to_have_count(0)
    count = len(engine.candidate_sources)
    page.get_by_role('button', name=re.compile('Show saved scenario')).click()
    expect(page.get_by_role('heading', name='Placement plan', level=2)).to_be_visible()  # durable: the live-region sentence can be replaced
    expect(selected).to_have_count(0)
    ok(len(engine.candidate_sources) == count and 'vo_blocked' not in engine.candidate_sources,
       'Tiers defaults, preserves, enables and restores only eligible sources; ineligible saved sources stay historical')
    # Codex P2 on #340: a refresh that replaces an ineligible source clears that source's assumptions.
    engine.saved_scenarios = False
    engine.tier_volumes = [{**template, 'pressure': 'ok'}, {**template, 'volume_id': 'vo_other', 'display_name': 'Other', 'pressure': 'ok'}]
    page.goto(f'{engine.base}/#token={TOKEN}')
    page.evaluate("location.hash = '#/tiers'")
    expect(selected).to_contain_text('X:')
    page.get_by_label('Assumed heat for group-a').select_option('0.9')
    engine.tier_volumes[0]['source_eligible'] = False
    declare_tier(page, engine, panel, '5')
    expect(selected).to_contain_text('Other')
    expect(panel).to_have_attribute('aria-busy', 'false')
    engine.simulate_overrides.clear()
    page.get_by_role('button', name='Simulate', exact=True).click()
    expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
    ok(engine.simulate_overrides and engine.simulate_overrides[-1] == [],
       f'a source replaced on refresh sends no stale group overrides ({engine.simulate_overrides[-1:] if engine.simulate_overrides else None})')
    engine.tier_volumes = None


def check_tiers_assumption_refresh(page: Page, engine: FakeEngine) -> None:
    template = engine.result({'command': 'tiers.model'})['volumes'][0]
    a = engine.result({'command': 'placement.candidates', 'payload': {'source_volume_id': 'vo_x'}})['groups'][0]
    b = {**a, 'group_id': 'cg_b', 'node_id': 'nd_b', 'name': 'group-b'}
    engine.tier_volumes = [template, {**template, 'volume_id': 'vo_other', 'display_name': 'Other'}]
    engine.placement_groups = {'vo_x': [a, b], 'vo_other': [a]}
    engine.saved_scenarios = True
    engine.plan_mode = 'safe'
    page.goto(f'{engine.base}/#token={TOKEN}')
    page.evaluate("location.hash = '#/tiers'")
    panel = page.locator('section[aria-labelledby="h-vol"]')

    def simulate(expected):
        engine.simulate_overrides.clear()
        page.get_by_role('button', name='Simulate', exact=True).click()
        expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
        expect(page.get_by_role('heading', name='Placement plan', level=2)).to_be_visible()
        ok(len(engine.simulate_overrides) == 3 and all(o == expected for o in engine.simulate_overrides),
           f'Tiers sends only current assumptions and all simulations succeed: {expected}')

    gate = None
    try:
        page.get_by_label('Assumed heat for group-a').select_option('0.9')
        page.get_by_label('Assumed heat for group-b').select_option('0.1')
        engine.placement_groups['vo_x'] = [b]
        declare_tier(page, engine, panel, '2')
        expect(page.get_by_label('Assumed heat for group-a')).to_have_count(0)
        expect(page.get_by_label('Assumed heat for group-b')).to_have_value('0.1')
        simulate([{'group_id': 'cg_b', 'heat': 0.1}])
        # A vanished group's assumption must not return if its ID reappears later.
        engine.placement_groups['vo_x'] = [a, b]
        declare_tier(page, engine, panel, '3')
        expect(page.get_by_label('Assumed heat for group-a')).to_have_value('')
        page.get_by_label('Assumed heat for group-a').select_option('0.9')
        engine.saved_source = 'vo_other'
        page.get_by_role('button', name=re.compile('Show saved scenario')).click()
        expect(panel.get_by_role('button', name=re.compile('^Source volume'))).to_contain_text('Other')
        expect(page.get_by_label('Assumed heat for group-a')).to_have_value('')
        simulate([])  # Even an ID shared across sources must lose the old assumption.

        # Chromium can report ERR_ABORTED after a streamed fetch body was fully decoded (#644).
        # Hold the complete old reply at fetch delivery, rather than waiting for requestfinished.
        gate = page.evaluate_handle("""() => {
            const fetch = window.fetch;
            let arrive, release;
            const arrived = new Promise(resolve => arrive = resolve);
            const released = new Promise(resolve => release = resolve);
            const restore = () => { window.fetch = fetch; };
            window.fetch = async (...args) => {
                const req = JSON.parse(args[1]?.body ?? '{}');
                if (req.command !== 'placement.candidates' || req.payload.source_volume_id !== 'vo_x')
                    return fetch(...args);
                restore();
                const response = await fetch(...args);
                const body = await response.text();
                arrive(JSON.parse(body));
                await released;
                return new Response(body, response);
            };
            return { arrived, release, restore };
        }""")
        page.get_by_role('button', name=re.compile(r'^Use as source\s*:\s*X:$')).click()
        stale = gate.evaluate('g => g.arrived')
        assert stale['ok'] and stale['result']['source_volume_id'] == 'vo_x'
        assert [g['group_id'] for g in stale['result']['groups']] == ['cg_a', 'cg_b']
        page.get_by_role('button', name=re.compile(r'^Use as source\s*:\s*Other$')).click()
        expect(page.get_by_label('Assumed heat for group-a')).to_be_visible()
        page.get_by_label('Assumed heat for group-a').select_option('0.5')
        gate.evaluate('g => g.release()')
        page.evaluate('() => new Promise(requestAnimationFrame)')
        expect(page.get_by_label('Assumed heat for group-b')).to_have_count(0)
        expect(page.get_by_label('Assumed heat for group-a')).to_have_value('0.5')
        simulate([{'group_id': 'cg_a', 'heat': 0.5}])
    finally:
        if gate:
            gate.evaluate('g => { g.restore(); g.release(); }')
            gate.dispose()
        engine.placement_groups = {}
        engine.tier_volumes = None
        engine.saved_source = 'vo_x'
        engine.saved_scenarios = False
        engine.plan_mode = 'executable'


def check_tiers_legacy_candidates(page: Page, engine: FakeEngine) -> None:
    engine.legacy_placement_candidates = True
    try:
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/tiers'")
        expect(page.get_by_role('heading', name='Tiers', level=1)).to_be_visible()
        expect(rows(page).first).to_be_visible()
        expect(page.get_by_role('button', name='Simulate', exact=True)).to_be_enabled()
        expect(page.get_by_role('list', name='Excluded placement volumes')).to_have_count(0)
        print('PASS Tiers: older candidates without excluded_volumes remain readable')
    finally:
        engine.legacy_placement_candidates = False


def check_tiers(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/tiers')
    expect(page.get_by_role('heading', name='Tiers', level=1)).to_be_visible()
    for v in ('C:', 'G:', 'E:', 'F:'):
        expect(page.get_by_role('heading', name=v, level=3)).to_be_visible()
    main = page.locator('main')
    expect(main.get_by_text('Tier 1 · hinted')).to_be_visible()
    expect(main.locator('article').filter(has=page.get_by_role('heading', name='G:', exact=True)).get_by_text('Tier 2 · declared')).to_be_visible()
    expect(main.get_by_text('Tier unknown').first).to_be_visible()
    expect(main.get_by_text('Under pressure')).to_be_visible()
    expect(page.get_by_role('button', name='Source volume')).to_have_count(1)
    ok(page.get_by_role('button', name='Use as source').and_(page.locator('[disabled]')).count() == 5, 'all excluded volumes cannot be chosen as a source')
    excluded = page.get_by_role('list', name='Excluded placement volumes')
    for reason in ('Tier unknown', 'Offline', 'Capacity unknown', 'No active grant', 'Observed volume physics is unusable'):
        expect(excluded).to_contain_text(reason)
    expect(rows(page).first).to_be_visible()
    ok(page.get_by_text('synthetic-model-store').count() >= 1, 'candidate groups are listed for the source volume')
    ok(page.get_by_text('unknown', exact=True).count() >= 3, 'unknown relief and heat stay unknown')
    shoot('tiers')

    page.get_by_role('button', name='Simulate', exact=True).click()
    expect(page.get_by_text('Simulation · executable: false · filesystem_changed: false')).to_be_visible()
    expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
    expect(page.get_by_role('rowheader', name=re.compile('^Do nothing'))).to_be_visible()
    expect(page.get_by_text('No group qualified under this policy')).to_be_visible()
    expect(page.get_by_text('Heat is unknown').first).to_be_visible()
    expect(page.get_by_text('Shares file objects with another group')).to_be_visible()
    expect(page.get_by_text('Tier unknown').last).to_be_visible()  # F: left out of the plan
    ok(main.get_by_role('button', name=FORBIDDEN_BUTTONS).count() == 0, 'no button anywhere on Tiers can move, apply or run anything')

    # an owner what-if produces a proposal that is consent-gated and not executable
    model_row = rows(page).filter(has_text='synthetic-model-store').first
    model_row.get_by_role('combobox').select_option('0.1')
    model_row.get_by_role('checkbox', name=re.compile('^Assume not pinned')).check()
    # 19% of the generic 2 TiB source (389 GiB) is within 184 GiB free plus 212 GiB relief: the target-met path
    page.get_by_label('Free space wanted on the source').fill('19')
    page.get_by_role('button', name='Simulate', exact=True).click()
    expect(page.get_by_text('Target met in the simulation')).to_be_visible()
    expect(main.get_by_text('consent required').first).to_be_visible()
    expect(main.get_by_text('not executable').first).to_be_visible()
    expect(main.get_by_text('assumed 0.1').first).to_be_visible()
    shoot('tiers-simulation')

    # do nothing is a first-class alternative
    page.get_by_role('row', name=re.compile('^Do nothing')).get_by_role('button', name='Show').click()
    expect(page.get_by_role('heading', name='Do nothing', level=2)).to_be_visible()
    print('PASS Tiers: simulation label, alternatives with do nothing, what-if assumptions, no effect controls')


# --- Backups ----------------------------------------------------------------------------------------

def check_backups(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/backups')
    expect(page.get_by_role('heading', name='Backups', level=1)).to_be_visible()
    main = page.locator('main')
    expect(main.get_by_text('A green backup job is not verified recovery.', exact=True)).to_be_visible()
    for repo in ('synthetic-nas', 'synthetic-usb'):
        expect(page.get_by_role('heading', name=repo, level=2)).to_be_visible()
    nas = main.locator('section').filter(has=page.get_by_role('heading', name='synthetic-nas'))
    # three separate observations, each with its own refusals in plain words
    table = nas.get_by_role('table', name='Recovery evidence for synthetic-nas')
    ok(table.locator('tbody th').all_inner_texts() == ['Snapshot taken', 'Integrity checked', 'Restore drill'], 'snapshot, integrity and restore drill are separate rows')
    expect(table.get_by_role('row', name=re.compile('^Integrity checked'))).to_contain_text('Structure only, or full data read not shown')
    expect(table.get_by_role('row', name=re.compile('^Integrity checked'))).to_contain_text('No clean integrity check that read all the data.')
    expect(table.get_by_role('row', name=re.compile('^Restore drill'))).to_contain_text('No restore drill has been observed.')
    expect(nas.get_by_text('Recovery not shown', exact=True)).to_be_visible()
    expect(nas.get_by_text('0 of 2 needed versions covered by a restore')).to_be_visible()
    expect(nas.get_by_text('cannot yet tell whether they share a physical disk')).to_be_visible()
    expect(main.locator('section').filter(has=page.get_by_role('heading', name='synthetic-usb')).get_by_text('An observation is older than the freshness window.')).to_be_visible()
    # the proposed drill is data: escaped names, no control to run it
    nas.locator('details.drill summary').click()
    expect(nas.get_by_text('U+202E RLO', exact=True)).to_be_visible()
    ok(CONTROL_CHARS.search(main.inner_text()) is None, 'backups: a bidi control in a needed file name is shown as a badge, never raw')
    expect(nas.get_by_text('Loomward does not run this drill.')).to_be_visible()
    labels = [b.inner_text() for b in main.get_by_role('button').all()]
    ok(not any(FORBIDDEN_BUTTONS.search(t) for t in labels), f'backups: no effect control among {labels}')
    expect(main.get_by_text('Importing needs the desktop app in a personal session')).to_be_visible()
    shoot('backups')
    page.get_by_role('button', name='Forget the evidence for synthetic-usb').click()
    expect(page.get_by_role('status', name='Backup result')).to_have_text('Forgot the evidence for synthetic-usb. No backup or file was changed.')
    expect(page.get_by_role('heading', name='synthetic-usb')).to_have_count(0)
    expect(page.get_by_role('heading', name='Backups', level=1)).to_be_focused()
    print('PASS Backups: separate observations with plain refusals, honest coverage and topology, drill as data, forget')


def check_alerts(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/alerts')
    expect(page.get_by_role('heading', name='Alerts', level=1)).to_be_visible()
    main = page.locator('main')
    expect(main.get_by_text('Unknown is not zero:')).to_be_visible()
    expect(page.get_by_role('heading', name='Active alerts (1)', level=2)).to_be_visible()
    table = main.get_by_role('table', name='Low-space and growth checks with their coverage')
    ok(table.locator('tbody th').count() == 3, 'one row per check, the unobserved volume and the partial root included')
    # an unobserved volume is listed as such: no zero free, no alert
    unseen = table.get_by_role('row', name=re.compile('^Synthetic volume B'))
    expect(unseen).to_contain_text('Not observed')
    expect(unseen).to_contain_text('unknown')
    # a partial scan qualifies the growth check instead of reading as a number
    partial = table.get_by_role('row', name=re.compile('^Synthetic root 1'))
    expect(partial).to_contain_text('Partial coverage')
    ok('+' not in partial.inner_text(), 'a partial-coverage check shows no growth figure')
    ok(not any(FORBIDDEN_BUTTONS.search(b.inner_text()) for b in main.get_by_role('button').all()), 'alerts: no effect control')
    notify = main.get_by_label('Notify me when notifications arrive (stored now; no notification is sent yet)')
    expect(notify).not_to_be_checked()
    # Refresh the report, not the unsaved threshold/notification draft.
    draft = {'Low space: percent of capacity': '17', 'Low space: at least this many GiB free': '2.5',
             'Growth: window in days': '14', 'Growth: GiB added within the window': '20'}
    for name, value in draft.items():
        main.get_by_label(name, exact=True).fill(value)
    notify.check()
    old_checks = table.inner_text()
    refresh = page.get_by_role('button', name='Refresh checks', exact=True)
    result = page.get_by_role('status', name='Alert refresh result')
    region = result.element_handle()
    region.evaluate("""el => {
      el.refreshMessages = [];
      el.refreshObserver = new MutationObserver(() => el.refreshMessages.push(el.textContent));
      el.refreshObserver.observe(el, {childList: true, characterData: true, subtree: true});
    }""")
    try:
        for count in (1, 2):
            refresh.focus()
            refresh.press('Enter')
            expect(result).to_contain_text('Checks refreshed from recorded observations.')
            wait_until(page, lambda: region.evaluate("el => el.refreshMessages.filter(t => t.includes('Checks refreshed from recorded observations.')).length") >= count)
            expect(refresh).to_be_focused()
            for name, value in draft.items():
                expect(main.get_by_label(name, exact=True)).to_have_value(value)
            expect(notify).to_be_checked()
            ok(table.inner_text() == old_checks, 'refresh keeps persisted report thresholds separate from the draft')
            expect(page.get_by_role('status', name='Alert settings result')).to_be_empty()
        ok(region.evaluate('el => el.isConnected'), 'refresh announcements use the same persistent live region')
    finally:
        region.evaluate('el => el.refreshObserver.disconnect()')
    print('PASS Alerts refresh: keyboard read, full draft preserved, stable focus and repeated success announcement')
    # Leave the existing save/default checks with their original starting draft.
    page.get_by_role('button', name='Fill in defaults').click()
    shoot('alerts')
    # a bad threshold is named on its field and nothing is saved
    main.get_by_label('Low space: percent of capacity').fill('0')
    page.get_by_role('button', name='Save thresholds').click()
    expect(page.get_by_role('alert').filter(has_text='whole percentage')).to_be_visible()
    expect(main.get_by_label('Low space: percent of capacity')).to_have_attribute('aria-invalid', 'true')
    main.get_by_label('Low space: percent of capacity').fill('15')
    notify.check()
    page.get_by_role('button', name='Save thresholds').click()
    expect(page.get_by_role('status', name='Alert settings result')).to_contain_text('Thresholds saved.')
    expect(main.get_by_label('Low space: percent of capacity')).to_have_value('15')
    expect(main.get_by_text('Notifications are enabled, but no operating-system notification channel is wired yet')).to_be_visible()
    page.get_by_role('button', name='Fill in defaults').click()
    expect(main.get_by_label('Low space: percent of capacity')).to_have_value('10')
    expect(notify).not_to_be_checked()
    print('PASS Alerts: unknown and partial coverage are listed, never zero; thresholds validated and saved; notifications off by default')


class ExactAlertEngine(FakeEngine):
    """Synthetic threshold round-trip witness; no measured drive, grants or stored preferences."""

    def __init__(self) -> None:
        super().__init__()
        self.fixture = json.loads((ROOT / 'contracts/v3/examples/commands/alerts.list.result.json').read_text(encoding='utf-8'))
        self.settings = {**self.fixture['settings'], 'low_space_free_bytes': '1048576', 'growth_bytes': '987654321'}
        self.configured: list[dict] = []

    def result(self, req: dict):
        cmd = req['command']
        if cmd not in ('alerts.list', 'alerts.configure'):
            return super().result(req)
        if cmd == 'alerts.configure':
            self.settings = dict(req['payload'])
            self.configured.append(self.settings.copy())
        growth = 987700000  # difference between two invented complete scan observations
        active = growth >= int(self.settings['growth_bytes'])
        item = {**self.fixture['items'][2], 'coverage': 'complete', 'measured_bytes': str(growth),
                'threshold_bytes': self.settings['growth_bytes'], 'status': 'alert' if active else 'ok',
                'note': 'Synthetic complete scans.'}
        return {**self.fixture, 'settings': self.settings.copy(), 'items': [item], 'active_count': int(active)}


def check_alert_threshold_roundtrip(page: Page) -> None:
    engine = ExactAlertEngine()
    engine.start()
    try:
        page.goto('about:blank')
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/alerts'")
        expect(page.get_by_role('heading', name='Alerts', level=1)).to_be_visible()
        main = page.locator('main')
        expect(main.get_by_role('heading', name='Active alerts (1)', level=2)).to_be_visible()
        expect(main.get_by_label('Low space: at least this many GiB free', exact=True)).to_have_value('0')
        expect(main.get_by_label('Growth: GiB added within the window', exact=True)).to_have_value('0.92')
        notify = main.get_by_label('Notify me when notifications arrive (stored now; no notification is sent yet)')
        original = engine.settings.copy()
        notify.check()
        save = main.get_by_role('button', name='Save thresholds', exact=True)
        save.click()
        expect(main.get_by_role('status', name='Alert settings result')).to_contain_text('Thresholds saved.')
        ok(engine.configured == [{**original, 'notifications_enabled': True}], 'notification-only save retains both exact wire byte values')
        expect(main.get_by_role('heading', name='Active alerts (1)', level=2)).to_be_visible()
        main.get_by_role('button', name='Use percentage only', exact=True).click()
        save.click()
        wait_until(page, lambda: len(engine.configured) == 2)
        expect(main.get_by_role('status', name='Alert settings result')).to_contain_text('Thresholds saved.')
        ok(engine.configured[-1] == {**original, 'notifications_enabled': True, 'low_space_free_bytes': '0'},
           'deliberate percentage-only choice persists true zero while retaining growth bytes')
        expect(main.get_by_role('heading', name='Active alerts (1)', level=2)).to_be_visible()
        print('PASS Alerts exact threshold and deliberate-zero round trip on synthetic loopback engine')
    finally:
        engine.stop(page)


def check_backups_import(page: Page, engine: FakeEngine) -> None:
    fixture = json.loads((ROOT / 'contracts/v3/examples/commands/backups.import.result.json').read_text(encoding='utf-8'))
    imported = {**fixture, 'evidence': {**fixture['evidence'], 'evidence_id': 'be_9', 'repository_label': 'synthetic-new'}}
    engine.backups = []
    engine.backup_answers = [
        {'outcome': 'cancelled_by_user', 'evidence': None, 'refusal': None},
        {'outcome': 'refused', 'evidence': None, 'refusal': 'too_large'},
        imported,
    ]
    try:
        page.goto('about:blank')  # a new document, so session.hello runs again against the desktop-like engine
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/backups'")
        expect(page.get_by_role('heading', name='Backups', level=1)).to_be_visible()
        expect(page.get_by_text('No backup evidence imported yet.')).to_be_visible()
        choose = page.get_by_role('button', name='Choose receipt file')
        page.get_by_label('Repository label').fill('s3:https://bucket')
        choose.click()
        expect(page.get_by_role('alert')).to_have_text('Use a label of 1–64 letters, digits, dots, dashes or underscores.')
        # 3.3.1: the field in error is marked invalid and described by the message, by id
        label_field = page.get_by_label('Repository label')
        expect(label_field).to_have_attribute('aria-invalid', 'true')
        expect(label_field).to_have_attribute('aria-describedby', 'backup-error')
        expect(page.locator('#backup-error')).to_have_text('Use a label of 1–64 letters, digits, dots, dashes or underscores.')
        ok(engine.backup_calls == [], 'an invalid label never reaches the engine')
        label_field.fill('synthetic-new')
        page.get_by_label('Snapshot ID').fill('1' * 64)
        receipt_field = page.get_by_label('Files you need back')
        receipt_field.fill('not a receipt line')
        choose.click()
        expect(page.get_by_role('alert')).to_contain_text('Line 1: expected a relative name')
        expect(receipt_field).to_have_attribute('aria-invalid', 'true')
        expect(receipt_field).to_have_attribute('aria-describedby', 'backup-error')
        expect(label_field).not_to_have_attribute('aria-invalid', 'true')
        ok(engine.backup_calls == [], 'a malformed receipt line never reaches the engine')
        receipt_field.fill('fixture/ledger.ods ' + 'A' * 64)
        choose.click()
        expect(page.get_by_role('status', name='Backup result')).to_have_text('Import cancelled. Nothing was stored.')
        expect(receipt_field).not_to_have_attribute('aria-invalid', 'true')
        choose.click()
        expect(page.get_by_role('alert')).to_contain_text('larger than 256 KiB')
        choose.click()
        expect(page.get_by_role('status', name='Backup result')).to_contain_text('Evidence imported.')
        expect(page.get_by_role('heading', name='synthetic-new', level=2)).to_be_visible()
        call = engine.backup_calls[0]
        ok(call['deadline_ms'] == 60000, 'the import waits up to 60 s for the owner at the native dialog')
        ok(call['payload'] == {'repository_label': 'synthetic-new', 'snapshot_id': '1' * 64, 'source_volume_id': None, 'target_volume_id': None,
                               'required': [{'relative_name': 'fixture/ledger.ods', 'version': 'sha256:' + 'a' * 64}], 'integrity_check': True},
           f'the request carries the form and no path: {call["payload"]}')
        print('PASS Backups import: form validation, cancel, named refusal and import through the engine; no path leaves the page')
    finally:
        engine.backups = None


def check_backups_update(page: Page, engine: FakeEngine, *, baseline: bool = False, transport_fault: bool = False) -> None:
    """Use stored fictional evidence across documents; no real native picker or repository."""
    records = json.loads((ROOT / 'contracts/v3/examples/commands/backups.list.result.json').read_text(encoding='utf-8'))['evidence']
    first, other = records
    first['required_versions'] = [{'relative_name': 'photos/夏 résumé.txt', 'version': 'sha256:' + 'ab' * 32}]
    first['proposed_drill']['files'] = first['required_versions']
    original = json.loads(json.dumps(records))
    engine.backups = records
    engine.backup_calls = []; engine.backup_forget_calls = []
    engine.backup_volumes = json.loads((ROOT / 'contracts/v3/examples/commands/volumes.list.result.json').read_text(encoding='utf-8'))['volumes']
    label = first['repository_label']

    def reopen() -> None:
        page.goto('about:blank')
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/backups'")
        expect(page.get_by_role('heading', name=label, exact=True)).to_be_visible()
        expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')

    def unchanged(message: str) -> None:
        ok(engine.backups == original, message)
        expect(page.get_by_role('heading', name=other['repository_label'], exact=True)).to_be_visible()

    try:
        reopen()
        update = page.get_by_role('button', name=f'Update receipt for {label}', exact=True)
        choose = page.get_by_role('button', name='Choose receipt file', exact=True)
        expect(choose).to_be_enabled()  # positive control: the real import form is available
        if baseline:
            expect(page.get_by_label('Repository label', exact=True)).to_have_value('')
            expect(page.get_by_label('Snapshot ID', exact=True)).to_have_value('')
            expect(page.get_by_label('Files you need back', exact=False)).to_have_value('')
            ok(update.count() == 0, 'EXPECTED_BASELINE_MISSING_UPDATE: stored record and working blank import form have no Update receipt action')
            unchanged('baseline control retains both stored records')
            return

        expect(update).to_be_enabled()
        source = page.get_by_role('combobox', name=re.compile(r'^Source volume'))
        target = page.get_by_role('combobox', name=re.compile(r'^Backup volume'))
        source.select_option(engine.backup_volumes[0]['volume_id'])
        target.select_option(engine.backup_volumes[-1]['volume_id'])
        update.focus(); update.press('Enter')
        expect(page.get_by_role('heading', name='Update receipt', exact=True)).to_be_focused()
        label_input = page.get_by_label('Repository label', exact=True)
        snapshot = page.get_by_label('Snapshot ID', exact=True)
        wanted = page.get_by_label('Files you need back', exact=False)
        expect(label_input).to_have_value(label)
        expect(label_input).not_to_be_editable()
        expect(snapshot).to_have_value(first['snapshot_id'])
        expect(wanted).to_have_value('photos/夏 résumé.txt sha256:' + 'ab' * 32)
        expect(source).to_have_value(''); expect(target).to_have_value('')
        expect(source).to_have_attribute('aria-describedby', 'backup-pairing')
        expect(page.locator('#backup-replacement')).to_contain_text('replaces the stored evidence')
        unchanged('Update receipt entry changes no evidence or timestamps')
        ok(not engine.backup_calls and not engine.backup_forget_calls, 'Update receipt entry opens no picker and sends no mutation')

        # Ordinary catalogue refreshes must not erase an edited draft.
        snapshot.fill('3' * 64)
        reads = engine.served.get('backups.list', 0)
        engine.invalidate()
        wait_until(page, lambda: engine.served.get('backups.list', 0) > reads)
        expect(choose).to_be_enabled()
        expect(snapshot).to_have_value('3' * 64)

        engine.backup_answers = [
            {'outcome': 'cancelled_by_user', 'evidence': None, 'refusal': None},
            {'outcome': 'refused', 'evidence': None, 'refusal': 'too_large'},
            ('internal_error', 'synthetic receipt unavailable'),
        ]
        choose.click()
        expect(page.get_by_role('status', name='Backup result')).to_contain_text('Nothing was stored')
        unchanged('cancel keeps the original evidence')
        choose.click()
        expect(page.get_by_role('alert')).to_contain_text('larger than 256 KiB')
        unchanged('refusal keeps the original evidence')
        choose.click()
        expect(page.get_by_role('alert')).to_contain_text('synthetic receipt unavailable')
        unchanged('service error keeps the original evidence')

        # The dedicated fault proof asserts the exact console error; the broad page keeps its zero-error guard.
        if transport_fault:
            def fail_import(route) -> None:
                if route.request.post_data_json['command'] == 'backups.import':
                    route.abort('failed')
                else:
                    route.continue_()
            route_call(page, fail_import)
            try:
                choose.click()
                expect(page.get_by_role('status', name='Session status')).to_contain_text('No answer')
                ok(engine.backups == original, 'pre-dispatch transport error keeps stored evidence')
            finally:
                unroute_call(page, fail_import)
        reopen(); update.click()

        snapshot.fill('3' * 64)
        wanted.fill('photos/夏 revised.txt sha256:' + 'cd' * 32)
        replacement = {**first, 'snapshot_id': '3' * 64,
                       'required_versions': [{'relative_name': 'photos/夏 revised.txt', 'version': 'sha256:' + 'cd' * 32}]}
        replacement['proposed_drill'] = {**first['proposed_drill'], 'files': replacement['required_versions']}
        engine.backup_answers = [{'outcome': 'imported', 'evidence': replacement, 'refusal': None}]
        arrived, release = threading.Event(), threading.Event()
        engine.backup_gate = (arrived, release)
        choose.click()
        wait_until(page, arrived.is_set)
        try:
            expect(snapshot).to_be_disabled(); expect(wanted).to_be_disabled()
            for button in [update, page.get_by_role('button', name='Import a new receipt', exact=True),
                           page.get_by_role('button', name=f"Forget the evidence for {other['repository_label']}", exact=True)]:
                expect(button).to_have_attribute('aria-disabled', 'true')
                button.focus(); button.press('Enter')
            ok(len(engine.backup_calls) == 4 and not engine.backup_forget_calls, 'pending import excludes update, new and forget actions')
        finally:
            release.set(); engine.backup_gate = None
        expect(page.get_by_role('status', name='Backup result')).to_contain_text('Evidence imported')
        expect(choose).to_be_enabled()
        expected_payload = {'repository_label': label, 'snapshot_id': '3' * 64, 'source_volume_id': None, 'target_volume_id': None,
                            'required': replacement['required_versions'], 'integrity_check': True}
        ok(engine.backup_calls[-1]['payload'] == expected_payload and engine.backup_calls[-1]['deadline_ms'] == 60000,
           'replacement request keeps the fixed label, exact versions, unknown volumes and picker deadline, with no path')
        ok(engine.backups == [other, replacement], 'one successful replacement leaves the unrelated record unchanged')
        ok(replacement['snapshot_observed_at'] == first['snapshot_observed_at'], 'UI does not refresh an old observation timestamp')

        reopen(); update.click()
        expect(snapshot).to_have_value(replacement['snapshot_id'])
        expect(wanted).to_have_value('photos/夏 revised.txt sha256:' + 'cd' * 32)
        page.set_viewport_size({'width': 390, 'height': 844})
        ok(page.evaluate('document.documentElement.scrollWidth <= innerWidth + 1'), 'Update receipt fits a narrow viewport')
        page.get_by_role('button', name='Import a new receipt', exact=True).click()
        expect(label_input).to_be_editable()
        for field in [label_input, snapshot, wanted]:
            expect(field).to_have_value('')
        expect(source).to_have_value(''); expect(target).to_have_value('')
        expect(page.get_by_role('heading', name='Import a receipt', exact=True)).to_be_focused()
        page.set_viewport_size({'width': 1360, 'height': 900})

        # A changed engine epoch clears the form, and a late old import cannot refill it.
        update.click()
        engine.backup_answers = [{'outcome': 'imported', 'evidence': replacement, 'refusal': None}]
        arrived, release = threading.Event(), threading.Event()
        engine.backup_gate = (arrived, release)
        choose.click(); wait_until(page, arrived.is_set)
        try:
            engine.backups = [other]
            engine.seq += 1
            epoch = 'e_backup_reconnected'
            engine.publish({'protocol': 'loomward/3', 'epoch': epoch, 'seq': engine.seq, 'event': 'stream.hello',
                            'at': '2026-10-31T00:00:00Z', 'catalog_rev': None, 'state_rev': None,
                            'data': {'session_started_at': '2026-10-31T00:00:00Z', 'epoch': epoch,
                                     'last_seq': engine.seq, 'oldest_replayable_seq': 1, 'dataset_class': 'personal'}})
            expect(label_input).to_have_value('')
            expect(page.get_by_role('heading', name=label, exact=True)).to_have_count(0)
            with page.expect_response(lambda response: response.request.method == 'POST' and response.request.post_data_json['command'] == 'backups.import'):
                release.set()
            page.wait_for_timeout(50)
            expect(page.get_by_role('status', name='Backup result')).to_have_text('')
            expect(label_input).to_have_value('')
            ok(engine.backups == [other], 'late reply from the old session does not alter new-session records')
        finally:
            release.set(); engine.backup_gate = None

        engine.backups = original
        for adapter, dataset in [('http', 'personal'), ('tauri', 'synthetic')]:
            engine.backup_adapter = adapter; engine.backup_class = dataset
            reopen()
            expect(update).to_have_count(0)
            expect(choose).to_have_count(0)
            expect(page.get_by_text('Importing needs the desktop app in a personal session', exact=False)).to_be_visible()
        print('PASS Backups Update receipt: exact prefill, explicit replacement, cancel/refusal/error, pending and epoch fences, persisted reload, accessible narrow form and session restrictions')
    finally:
        if engine.backup_gate:
            engine.backup_gate[1].set()
        engine.backup_gate = None; engine.backups = None; engine.backup_volumes = []
        engine.backup_adapter = 'tauri'; engine.backup_class = 'personal'
        page.set_viewport_size({'width': 1360, 'height': 900})


def check_diagnostics_save(page: Page, engine: FakeEngine) -> None:
    """The desktop-like engine offers the save: only the digest of what is shown leaves the page."""
    fixture = json.loads((ROOT / 'contracts/v3/examples/commands/diagnostics.preview.result.json').read_text(encoding='utf-8'))
    engine.diagnostics_answers = [
        {'outcome': 'cancelled_by_user', 'bytes_written': None, 'refusal': None},
        {'outcome': 'refused', 'bytes_written': None, 'refusal': 'preview_changed'},
        {'outcome': 'saved', 'bytes_written': fixture['bytes'], 'refusal': None, 'delay': 1.5},
        ('deadline_exceeded', 'the dialog outlived the deadline'),
        {'outcome': 'saved', 'bytes_written': fixture['bytes'], 'refusal': None},
    ]
    try:
        page.goto('about:blank')
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/health'")
        panel = page.locator('section[aria-labelledby="h-diag"]')
        expect(panel.get_by_text('Nothing is uploaded. Saving writes exactly what is shown to a file you choose.')).to_be_visible()
        expect(panel.get_by_text('the text below is exactly these bytes')).to_be_visible()
        expect(panel.get_by_role('region', name='Diagnostic bundle preview')).to_contain_text('"recent_errors"')
        save = panel.get_by_role('button', name='Save…')
        save.click()
        result = panel.get_by_role('status', name='Diagnostic bundle result')
        expect(result).to_have_text('Save cancelled. No file was written.')
        save.click()
        expect(panel.get_by_role('alert')).to_contain_text('The bundle changed since this preview')
        previews = engine.served.get('diagnostics.preview', 0)
        save.click()
        panel.get_by_role('button', name='Preview again').click(force=True)  # asked while the dialog is open
        page.wait_for_timeout(500)
        ok(engine.served.get('diagnostics.preview', 0) == previews, 'no new preview replaces the text while it is being saved')
        expect(result).to_contain_text(f"Saved {int(fixture['bytes']):,} bytes with digest {fixture['digest'][:19]}…, exactly the text shown.")
        wait_until(page, lambda: engine.served.get('diagnostics.preview', 0) == previews + 1, timeout_ms=5000)
        ok(True, 'the deferred preview runs once the save has answered')
        save.click()
        expect(panel.get_by_role('alert')).to_contain_text('The save is still pending in the dialog')
        save.click()  # asks for that same save again, never a second one
        expect(result).to_contain_text('Saved')
        ids = [c['request_id'] for c in engine.diagnostics_calls]
        ok(ids[3] == ids[4] and len(set(ids[:4])) == 4, f'the retried save reuses its request id: {ids}')
        for call in engine.diagnostics_calls:
            ok(call['payload'] == {'digest': fixture['digest']}, f'only the shown digest leaves the page: {call["payload"]}')
            ok(call['deadline_ms'] == 60000, 'the save waits up to 60 s for the owner at the native dialog')
        ok(len(engine.diagnostics_calls) == 5, 'one call per click')
        print('PASS diagnostic bundle save: cancel, named refusal, save and an outlived dialog kept pending and retried under the same request id; only the digest leaves the page')
    finally:
        engine.diagnostics_answers = None


# --- Companion --------------------------------------------------------------------------------------

def check_wait_until_dispatches_routes(browser) -> None:
    """Python predicates must pump Playwright so routed requests can complete."""
    engine = FakeEngine()
    engine.start()
    page = browser.new_page()
    seen = []
    try:
        page.goto(engine.base)
        def reply(route):
            seen.append(True)
            route.fulfill(status=200, content_type='text/plain', body='ok')
        url = engine.base + '/poll-probe'
        page.route(url, reply)
        page.evaluate("url => { setTimeout(() => { void fetch(url); }, 100); }", url)
        wait_until(page, lambda: bool(seen), timeout_ms=1500)
        ok(len(seen) == 1, 'Python predicate polling dispatches routed requests')
    finally:
        page.close()
        engine.stop()


def check_unroute_waits_for_inflight_handler(browser) -> None:
    """A handler still awaiting upstream work when its route is removed must finish cleanly (run 43362934378)."""
    engine = FakeEngine()
    engine.start()
    page = browser.new_page()
    entered = []
    try:
        page.goto(engine.base)
        def slow(route):
            entered.append(True)
            page.wait_for_timeout(400)  # yields to the dispatcher, as route.fetch() does
            route.fulfill(status=200, content_type='text/plain', body='late')
        url = engine.base + '/slow-probe'
        route_call(page, slow, url)
        try:
            route_call(page, slow, url)
            raise AssertionError('route_call must refuse a second routed handler')
        except AssertionError as e:
            ok('still routed' in str(e), 'route_call refuses a second handler, so the waiting removal cannot drop another')
        page.evaluate("url => { window.slowProbe = fetch(url).then(r => r.text(), e => 'error: ' + e); }", url)
        wait_until(page, lambda: bool(entered), timeout_ms=1500)
        unroute_call(page, slow)
        page.wait_for_timeout(600)  # a late 'Route is already handled!' would surface on this call
        ok(page.evaluate('window.slowProbe') == 'late', 'removing a route waits for its in-flight handler to fulfil')
    finally:
        page.close()
        engine.stop()


def check_resource_trends(browser) -> None:
    check_wait_until_dispatches_routes(browser)
    check_unroute_waits_for_inflight_handler(browser)
    engine = FakeEngine()
    engine.process_error = ''
    engine.trend_mode = 'gap'
    engine.start()
    page = browser.new_page()
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    try:
        page.goto(f'{engine.base}/?transport=http#token={TOKEN}&/observatory')
        page.evaluate("location.hash = '#/observatory'")
        panel = page.get_by_role('region', name='Recent trends')
        expect(panel).to_be_visible()
        expect(panel.get_by_text('growth candidate', exact=True)).to_be_visible()
        expect(panel.locator('.explanations')).to_contain_text('synthetic-app.exe')
        expect(panel.get_by_text(re.compile('slope 69905.066667 bytes/s'))).to_be_visible()
        expect(panel.get_by_text('Private commit grew by 3145728 bytes over 45 s with three increases and no decreases.')).to_be_visible()
        expect(panel.get_by_text(re.compile('exact creation time separates PID reuse'))).to_be_visible()
        expect(panel.locator('svg path')).to_have_count(2)
        expect(panel.get_by_role('img')).to_have_attribute('aria-label', re.compile('fraction over 10 s; 5 samples'))
        expect(panel.get_by_text('Missing samples and sampling gaps remain gaps, not zero.')).to_be_visible()
        panel.get_by_text('Sample facts', exact=True).click()
        expect(panel.locator('.samples')).to_contain_text('unknown')
        expect(panel.locator('.samples')).to_contain_text('0.0%')
        panel.get_by_label('Trend metric').select_option('private_commit_bytes')
        expect(panel.get_by_role('img')).to_have_attribute('aria-label', re.compile('bytes over 45 s; 4 samples'))
        expect(panel.locator('.samples')).to_contain_text('3.00 MiB')
        page.get_by_role('button', name='Pause updates').click()
        expect(panel.get_by_text('Paused; retained observation window.', exact=False)).to_be_visible()
        for theme in ('Cool', 'Warm'):
            page.get_by_role('group', name='Colours').get_by_role('button', name=theme).click()
            expect(panel.locator('svg path')).to_have_count(1)
        page.set_viewport_size({'width': 320, 'height': 844})
        ok(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), 'resource trends: fits 320 px')
        engine.trend_mode = 'missing'
        page.get_by_role('button', name='Resume updates').click()
        expect(panel.get_by_text('Trend history unavailable or awaiting leased samples.')).to_be_visible()
        expect(panel.get_by_text('Missing samples and denied handles: coverage unknown.')).to_be_visible()
        expect(panel.locator('svg')).to_have_count(0)
        engine.trend_mode = 'refused'
        expect(page.get_by_text('Telemetry unavailable, retrying')).to_be_visible(timeout=10000)
        expect(panel.get_by_text('growth candidate', exact=True)).to_have_count(0)
        ok(not errors, f'resource trends: no page errors {errors}')
        ok(panel.get_by_role('button', name=FORBIDDEN_BUTTONS).count() == 0, 'resource trends: no effect controls')
        print('PASS LW-051: windows, units, fact citations, gaps, pause, themes and missing/refused samples')
    finally:
        page.close()
        engine.stop()


def check_process_strip_failures(browser) -> None:
    engine = FakeEngine()
    engine.process_error = ''
    engine.start()
    page = browser.new_page()
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    start = datetime(2026, 10, 10, 12, tzinfo=timezone.utc)
    page.clock.install(time=start)
    try:
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.evaluate("location.hash = '#/observatory'")
        strip = page.get_by_role('region', name='Processes', exact=True)
        expect(strip.get_by_role('link')).to_have_count(1, timeout=15000)  # the first draw, in real time
        # Mark the resumed read: subscribe arrival alone does not mean its async poll settled.
        # This remains an old observation by the later Companion deep-link check.
        engine.process_observed_at = start.isoformat().replace('+00:00', 'Z')
        engine.invalidate()
        resumed = strip.locator(f'time[datetime="{engine.process_observed_at}"]')
        advance(page, lambda: len(engine.telemetry_calls) >= 3 and resumed.count(), seconds=10)  # before the 15 s cadence could hide a missed epoch
        # The release is issued before the new subscribe, but both are separate requests, so their
        # arrival order at the engine is not guaranteed: check the set, not the order.
        first = engine.telemetry_calls[:3]
        ok(first and first[0]['command'] == 'telemetry.subscribe'
           and sorted(r['command'] for r in first) == ['telemetry.subscribe', 'telemetry.subscribe', 'telemetry.unsubscribe'],
           'process strip: session epoch change releases the old lease and subscribes once again')
        ok([r['payload']['subscription_id'] for r in first if r['command'] == 'telemetry.unsubscribe'] == ['sub_fake_1'],
           'process strip: epoch change releases the correct subscription')
        expect(strip.locator('time')).to_have_attribute('datetime', engine.process_observed_at)
        page.evaluate("""() => {
          window.__stripStatus = document.querySelector('#strip-status');
          window.__stripAnnouncements = [];
          new MutationObserver(() => window.__stripAnnouncements.push({
            text: window.__stripStatus.textContent, focus: document.activeElement.id
          })).observe(window.__stripStatus, {childList: true, characterData: true, subtree: true});
        }""")
        # Advance elapsed time AND scheduled callbacks until the 15 s process cadence is due.
        # set_system_time only changes Date.now(); fixed offsets also lose time spent on reads.
        # Each following DOM assertion waits for the real request to settle before the next phase.
        for code in ('partial_coverage', 'capability_unavailable'):
            strip.get_by_role('link').first.focus()
            engine.process_error = code
            refused = 'not sampled' if code == 'partial_coverage' else 'unavailable'
            advance(page, strip.get_by_role('status').filter(has_text=refused).count)
            expect(strip.get_by_role('status')).to_contain_text(refused)
            expect(strip.get_by_text('synthetic process observation failure', exact=True)).to_be_visible()
            expect(strip.get_by_role('link')).to_have_count(0)
            expect(strip.get_by_role('heading', name='Processes', exact=True)).to_be_focused()
            ok(True, f'process strip: {code} stays visible and moves row focus to the stable heading')
            ok(page.evaluate("""text => {
              const status = window.__stripStatus;
              return status === document.querySelector('#strip-status') && status.isConnected
                && status.getAttribute('role') === 'status' && status.getAttribute('aria-live') === 'polite'
                && status.getAttribute('aria-atomic') === 'true'
                && window.__stripAnnouncements.some(a => a.text.includes(text) && a.focus === 'strip-h');
            }""", refused), f'process strip: {code} updates the persistent live region after the focus move')
            engine.process_error = ''
            advance(page, strip.get_by_role('link').count)
            expect(strip.get_by_role('link')).to_have_count(1)
        engine.process_error = 'partial_coverage'
        engine.explain_partial_once = True
        strip.get_by_role('link').first.click()
        expect(page.get_by_role('heading', name='Companion', level=1)).to_be_visible()
        expect(page.get_by_role('status').filter(has_text='Waiting for a fresh process sample.')).to_be_visible()
        ok(len(engine.explain_calls) == 1 and page.locator('main [role=alert]').filter(has_text='synthetic process sample not ready').count() == 0,
           'Companion deep link: partial coverage waits honestly without a stale explanation alert')
        engine.process_error = ''
        advance(page, page.locator('table.procs tbody tr').count)
        expect(page.locator('table.procs tbody tr')).to_have_count(1)
        page.clock.run_for(16000)  # a retry on a timer would show in this window
        expect(page.get_by_role('status').filter(has_text='Waiting for a fresh process sample.')).to_be_visible()
        ok(len(engine.explain_calls) == 1, 'Companion deep link: retained observations do not trigger a retry')
        # This observation is newer than the deep-link request, without predicting a future sample.
        observed_at = datetime.fromtimestamp(page.evaluate('Date.now()') / 1000, tz=timezone.utc)
        engine.process_observed_at = observed_at.isoformat().replace('+00:00', 'Z')
        advance(page, page.get_by_role('region', name='Explanation').count)
        expect(page.get_by_role('region', name='Explanation')).to_be_visible(timeout=10000)
        expect(page.get_by_role('heading', name='About this process')).to_be_focused()
        ok(len(engine.explain_calls) == 2 and engine.explain_calls[0] == engine.explain_calls[1],
           'Companion deep link: its first process sample retries the same opaque reference once')
        ok(not errors, f'process strip failures: no page errors {errors}')
    finally:
        page.close()
        engine.stop()


def check_process_strip(browser, base: str, shots: Path | None) -> None:
    page = browser.new_page(viewport={'width': 1440, 'height': 1000})
    errors = []
    page.on('pageerror', lambda e: errors.append(str(e)))
    start = datetime.now(timezone.utc)
    page.clock.install(time=start)
    page.goto(f'{base}/?transport=mock#/observatory')
    strip = page.get_by_role('region', name='Processes', exact=True)
    expect(strip.locator('li')).to_have_count(5)
    expect(strip.get_by_role('status')).to_contain_text('Synthetic process observations')
    expect(strip.get_by_role('status')).to_contain_text('could not be read (unknown, not zero)')
    expect(strip.locator('.process-metric').first).to_contain_text('unknown')
    ok('0.0%' not in strip.inner_text(), 'process strip: initial CPU rates are unknown, never zero')
    retained_at = strip.locator('time').first.get_attribute('datetime')

    page.clock.set_system_time(start + timedelta(seconds=12))
    wait_until(page, '() => document.querySelector(".process-strip time").textContent.includes("12 s ago")')
    ok(strip.locator('time').first.get_attribute('datetime') == retained_at, 'process strip: newer gauge samples do not refresh row observation time')
    page.clock.set_system_time(start + timedelta(seconds=16))
    wait_until(page, '() => document.querySelector(".process-strip .process-metric").textContent.includes("%")')
    expect(strip.locator('time').first).not_to_contain_text('age unknown')
    cpu = [float(t.split('%')[0]) for t in strip.locator('.process-metric').all_inner_texts()]
    ok(cpu == sorted(cpu, reverse=True), f'process strip: descending machine-normalised CPU {cpu}')

    page.get_by_label('Process lens').select_option('private_desc')
    expect(strip.locator('.process-name').first).to_have_text('vm-host.exe')
    expect(strip.locator('.process-metric').first).to_contain_text('6.80 GiB')
    ok(strip.get_by_role('button', name=FORBIDDEN_BUTTONS).count() == 0, 'process strip has no process effect controls')

    # An update cannot reorder a row while its explanation link has focus.
    strip.get_by_role('link').first.focus()
    held_at = strip.locator('time').first.get_attribute('datetime')
    held_order = strip.locator('.process-name').all_inner_texts()
    page.clock.set_system_time(start + timedelta(seconds=32))
    expect(strip.get_by_role('status')).to_contain_text('A newer observation is waiting')
    ok(strip.locator('.process-name').all_inner_texts() == held_order and strip.locator('time').first.get_attribute('datetime') == held_at,
       'process strip: row order and observations hold under keyboard focus')
    page.get_by_label('Process lens').focus()
    expect(strip.get_by_role('status')).not_to_contain_text('A newer observation is waiting')
    ok(strip.locator('time').first.get_attribute('datetime') != held_at, 'process strip: focus leaving releases the queued observation')

    page.get_by_role('button', name='Pause updates').click()
    expect(strip.get_by_role('status')).to_contain_text('Paused; showing retained observations')
    paused_at = strip.locator('time').first.get_attribute('datetime')
    page.clock.set_system_time(start + timedelta(seconds=44))
    wait_until(page, '() => document.querySelector(".process-strip time").textContent.includes("12 s ago")')
    ok(strip.locator('time').first.get_attribute('datetime') == paused_at, 'process strip: paused retained rows still show their own age')
    page.get_by_role('button', name='Resume updates').click()
    expect(page.get_by_label('Process lens')).to_be_enabled()

    if shots:
        for theme, label in (('woven-atlas', 'Warm'), ('observatory', 'Cool')):
            page.get_by_role('group', name='Colours').get_by_role('button', name=label).click()
            strip.screenshot(path=str(shots / f'process-strip-{theme}.png'))
        page.set_viewport_size({'width': 320, 'height': 844})
        strip.screenshot(path=str(shots / 'process-strip-320.png'))
    page.set_viewport_size({'width': 320, 'height': 844})
    ok(page.evaluate('document.documentElement.scrollWidth <= innerWidth'), 'process strip: no horizontal page scroll at 320 px')
    ok(strip.locator('time').first.is_visible(), 'process strip: row ages stay visible at 320 px')

    strip.get_by_role('link').first.focus()
    page.keyboard.press('Enter')
    expect(page.get_by_role('heading', name='Companion', level=1)).to_be_visible()
    explanation = page.get_by_role('region', name='Explanation')
    expect(explanation).to_contain_text('vm-host.exe')
    expect(explanation.get_by_role('heading')).to_be_focused()
    ok(explanation.get_by_role('button').count() == 0, 'process strip: Enter opens the row explanation in Companion, read-only')
    page.goto(f'{base}/?transport=mock#/companion?process=pc_missing')
    expect(page.locator('main [role=alert]').filter(has_text='no such process')).to_be_visible()
    ok(page.get_by_role('region', name='Explanation').count() == 0, 'an expired or missing process reference is not explained as a different process')
    ok(not errors, f'process strip: no page errors {errors}')
    page.close()


def check_companion(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/companion')
    expect(page.get_by_role('heading', name='Companion', level=1)).to_be_visible()
    main = page.locator('main')
    expect(main.get_by_text('Observation only')).to_be_visible()
    expect(rows(page).first).to_be_visible()
    observed = page.locator('table.procs tbody tr').first.locator('time[datetime]')
    expect(observed).to_be_visible()
    expect(observed).to_have_text(observed.get_attribute('datetime'))
    ok(bool(re.fullmatch(r'\d{4}-\d{2}-\d{2}T.*Z', observed.get_attribute('datetime') or '')), 'each process row exposes its own observation time')
    ok(main.get_by_role('button', name=FORBIDDEN_BUTTONS).count() == 0, 'no control to end, pause, re-prioritise or trim anything')
    # shared form patterns must not restyle this view's own toolbar (Codex on #345)
    ok(main.locator('.ctl').first.evaluate('e => getComputedStyle(e).flexDirection') == 'row', 'the Companion toolbar stays a wrapping row')

    plist = lambda: page.locator('table.procs tbody tr')
    expect(plist()).to_have_count(20)
    expect(main.get_by_text(re.compile(r'Showing 20 of \d+ observed'))).to_be_visible()
    ok(plist().first.inner_text().startswith('vm-host.exe'), 'processes are sorted by private commit, largest first')

    page.get_by_label('Show').select_option('100')
    expect(plist().nth(30)).to_be_visible()
    denied = plist().filter(has_text='protected-service.exe')
    expect(denied).to_have_count(1)
    expect(denied).to_contain_text('access denied')
    expect(denied.locator('.unknown').first).to_be_visible()
    ok(denied.get_by_text('0 B').count() == 0, 'an unreadable process shows unknown, never zero')
    expect(plist().filter(has_text='svchost').get_by_text('U+200B ZWSP')).to_be_visible()
    expect(plist().filter(has_text='Loomward').first).to_be_visible()

    # memory ledger: the three splits the engine does not report are unknown; commit is separate
    ledger = main.locator('table.ledger')
    for cat in ('Modified', 'Standby', 'Free'):
        expect(ledger.get_by_role('row', name=re.compile(f'^{cat}')).get_by_text('unknown').first).to_be_visible()
    expect(ledger.get_by_role('row', name=re.compile('^In use'))).to_contain_text('derived')
    expect(main.get_by_role('heading', name=re.compile('^Commit charge'))).to_be_visible()

    # explanations are rule-based text with no action
    plist().filter(has_text='vm-host.exe').first.get_by_role('button').click()
    region = page.get_by_role('region', name='Explanation')
    expect(region).to_contain_text('Loomward offers no action')
    expect(region.get_by_role('button')).to_have_count(0)

    # own budgets are shown and read-only
    expect(main.get_by_role('heading', name='Worker budgets')).to_be_visible()
    expect(main.get_by_role('row', name=re.compile('^scan enumerate'))).to_be_visible()
    ok(page.locator('section[aria-labelledby="h-own"] input, section[aria-labelledby="h-own"] button').count() == 0, 'Loomward budgets have no controls')

    # the view keeps sampling
    seq = lambda: int(re.search(r'Sample ([\d,]+) at', main.inner_text()).group(1).replace(',', ''))
    before = seq()
    wait_until(page, '(b) => { const m = /Sample ([\\d,]+) at/.exec(document.querySelector("main").innerText); return m && Number(m[1].replace(/,/g, "")) > b; }', before, 9000)
    print('PASS Companion: bounded list with coverage, unknowns with reasons, split ledger, explanation, read-only budgets, live sampling')
    shoot('companion')


# --- Grants & health --------------------------------------------------------------------------------

def check_health_forget_unused(browser) -> None:
    """Unused confirmations belong to the current view and service identity."""
    for signal in ('navigation', 'stream.hello', 'stream.lagged'):
        engine = FakeEngine()
        root = engine.fake_root('Synthetic unused confirmation')
        root['grant_state'] = 'revoked'
        engine.roots = [root]
        engine.start()
        page = browser.new_page(viewport={'width': 1360, 'height': 900})
        try:
            page.goto(f'{engine.base}/?transport=http#token={TOKEN}')
            page.evaluate("location.hash = '#/health'")
            heading = page.get_by_role('heading', name='Grants & health', level=1)
            expect(heading).to_be_visible()
            heading.evaluate("el => el.dataset.unusedFixture = 'mounted'")
            wait_until(page, lambda: bool(engine.subscribers))
            page.locator('main section[aria-labelledby="h-roots"]').get_by_role('button', name=re.compile('^Forget…')).click()
            dialog = page.get_by_role('group', name=re.compile('^Forget '))
            expect(dialog.get_by_role('button', name='Forget', exact=True)).to_be_enabled()
            if signal == 'navigation':
                page.evaluate("location.hash = '#/explorer'")
                expect(heading).to_have_count(0)
                page.evaluate("location.hash = '#/health'")
                expect(heading).to_be_visible()
            else:
                engine.seq += 1
                epoch = 'e_unused_after' if signal == 'stream.hello' else EPOCH
                data = {'epoch': epoch, 'session_started_at': '2026-10-01T00:00:00Z', 'last_seq': engine.seq,
                        'oldest_replayable_seq': 1, 'dataset_class': 'synthetic'} if signal == 'stream.hello' else {
                            'reason': 'epoch_changed', 'dropped': None, 'resync': ['roots']}
                engine.publish({'protocol': 'loomward/3', 'epoch': epoch, 'seq': engine.seq, 'event': signal,
                                'at': '2026-10-19T00:00:00Z', 'catalog_rev': None, 'state_rev': None, 'data': data})
                expect(heading).to_have_attribute('data-unused-fixture', 'mounted')
            expect(dialog).to_have_count(0)
            ok(engine.served.get('roots.forget', 0) == 0, f'{signal} discards the unused prompt without submitting a forget')
        finally:
            page.close()
            engine.stop()
    print('PASS Grants & health: unused forget prompts leave with their view or service identity')


def check_health_forget_identity(browser) -> None:
    """A live SSE generation change must unlock status actions before the old HTTP call returns."""
    for signal, status_error in [('stream.hello', False), ('stream.lagged', False),
                                 ('stream.hello', True), ('stream.lagged', True)]:
        class ForgetEngine(FakeEngine):
            def __init__(self):
                super().__init__()
                self.release = threading.Event()
                self.first_returned = threading.Event()
                self.forgets: list[dict] = []
                self.fail_status_read = False
                root = self.fake_root('Synthetic forgotten folder')
                root['grant_state'] = 'revoked'
                self.roots = [root]

            def result(self, req):
                if req['command'] == 'grants.list' and self.forgets:
                    self.served['grants.list'] = self.served.get('grants.list', 0) + 1
                    if self.fail_status_read:
                        self.fail_status_read = False
                        return ('internal_error', 'synthetic status failure')
                    return {'grants': [{'kind': 'metadata_root', 'grant_id': 'gr_forget',
                                        'root_id': self.forgets[0]['payload']['root_id'],
                                        'granted_at': '2026-10-18T00:00:00Z', 'granted_via': 'desktop_picker',
                                        'revoked_at': '2026-10-18T00:00:00Z',
                                        'forgotten_at': '2026-10-19T00:00:00Z'}]}
                if req['command'] != 'roots.forget':
                    return super().result(req)
                self.forgets.append(req)
                self.roots = []  # Commit before holding the reply, so the state read can recover it.
                if len(self.forgets) == 1:
                    self.release.wait(timeout=20)
                    self.first_returned.set()
                return {'root_id': req['payload']['root_id'], 'forgotten_at': '2026-10-19T00:00:00Z'}

        engine = ForgetEngine()
        engine.start()
        page = browser.new_page(viewport={'width': 1360, 'height': 900})
        try:
            page.goto(f'{engine.base}/?transport=http#token={TOKEN}')
            page.evaluate("location.hash = '#/health'")
            heading = page.get_by_role('heading', name='Grants & health', level=1)
            expect(heading).to_be_visible()
            heading.evaluate("el => el.dataset.identityFixture = 'mounted'")
            wait_until(page, lambda: bool(engine.subscribers))
            page.locator('main section[aria-labelledby="h-roots"]').get_by_role('button', name=re.compile('^Forget…')).click()
            dialog = page.get_by_role('group', name=re.compile('^Forget '))
            dialog.get_by_role('button', name='Forget', exact=True).click()
            wait_until(page, lambda: len(engine.forgets) == 1)
            expect(dialog.get_by_role('button', name='Forgetting', exact=True)).to_be_disabled()

            reads = engine.served.get('roots.list', 0)
            engine.invalidate()
            wait_until(page, lambda: engine.served.get('roots.list', 0) > reads)
            expect(dialog.get_by_role('button', name='Forgetting', exact=True)).to_be_disabled()
            ok(not engine.first_returned.is_set(), 'same-engine roots refresh keeps the original forget in flight')

            engine.seq += 1
            epoch = 'e_after_forget' if signal == 'stream.hello' else EPOCH
            data = {'epoch': epoch, 'session_started_at': '2026-10-01T00:00:00Z', 'last_seq': engine.seq,
                    'oldest_replayable_seq': 1, 'dataset_class': 'synthetic'} if signal == 'stream.hello' else {
                        'reason': 'epoch_changed', 'dropped': None, 'resync': ['roots']}
            reads = engine.served.get('grants.list', 0)
            engine.publish({'protocol': 'loomward/3', 'epoch': epoch, 'seq': engine.seq, 'event': signal,
                            'at': '2026-10-19T00:00:00Z', 'catalog_rev': None, 'state_rev': None, 'data': data})
            expect(dialog.get_by_role('button', name='Check status', exact=True)).to_be_enabled(timeout=3000)
            expect(dialog.get_by_role('button', name='Stop waiting', exact=True)).to_be_enabled()
            expect(page.get_by_role('status').filter(has_text='Forget outcome pending')).to_be_visible()
            expect(heading).to_have_attribute('data-identity-fixture', 'mounted')
            wait_until(page, lambda: engine.served.get('grants.list', 0) > reads)
            ok(not engine.first_returned.is_set(), f'{signal} exposes the uncertain outcome while the old reply is still held')
            reads = engine.served.get('grants.list', 0)
            engine.fail_status_read = status_error
            dialog.get_by_role('button', name='Check status', exact=True).click()
            if status_error:
                wait_until(page, lambda: not engine.fail_status_read)
                expect(dialog.get_by_role('button', name='Check status', exact=True)).to_be_enabled()
                expect(page.get_by_role('status').filter(has_text='Forget outcome pending')).to_be_visible()
                ok(engine.served.get('grants.list', 0) > reads, f'{signal} reads state before retrying')
                dialog.get_by_role('button', name='Check status', exact=True).click()
            expect(page.get_by_role('status').filter(has_text='Forgotten at')).to_be_visible()
            expect(page.get_by_role('status').filter(has_text='Backup cleanup is unverified')).to_be_visible()
            ok(engine.served.get('grants.list', 0) > reads and len(engine.forgets) == 1,
               f'{signal} recovers from current state without repeating the mutation')
        finally:
            engine.release.set()
            page.close()
            engine.stop()
    print('PASS Grants & health: mounted generation changes expose unknown forgets and recover through a prior state read')


def check_health(page: Page, base: str, shoot) -> None:
    page.goto(f'{base}/?transport=mock#/health')
    expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()
    main = page.locator('main')
    expect(main.get_by_role('heading', name="Loomward's own health")).to_be_visible()
    expect(main.get_by_text('Private commit')).to_be_visible()
    expect(main.get_by_text('Writer queue')).to_be_visible()
    ok(main.get_by_text('off', exact=True).count() == 10, 'the capability matrix shows all 10 file/process effects off')
    reads = main.locator('.caps li').filter(has_text='Content read: duplicates only, on request')
    expect(reads).to_contain_text('not available')
    ok(main.locator('.caps li').filter(has_text=re.compile(r'\boff\s+content read\b', re.I)).count() == 0,
       'content reads are separate from file/process effects')
    expect(main.get_by_text('The one exception is a diagnostic bundle you save yourself')).to_be_visible()
    ok(main.get_by_text('ON', exact=True).count() == 0, 'no effect is on')
    expect(main.get_by_text('not available').first).to_be_visible()
    diag = main.locator('section[aria-labelledby="h-diag"]')
    expect(diag.get_by_text('the text below is exactly these bytes')).to_be_visible()
    expect(diag.get_by_role('region', name='Diagnostic bundle preview')).to_contain_text('"loomward-diagnostics/1"')
    ok(diag.get_by_role('button', name='Save…').count() == 0, 'the mock (like HTTP) offers no save')
    expect(diag.get_by_text('Saving needs the desktop app')).to_be_visible()
    shoot('health')

    # revoke a root: asked, confirmed, shown; files untouched
    roots_table = main.locator('section[aria-labelledby="h-roots"] table')
    first_root = roots_table.locator('tbody tr').first
    first_root.get_by_role('button', name='Revoke…').click()
    dialog = page.get_by_role('group', name=re.compile('Revoke root access'))
    expect(dialog).to_be_focused()
    expect(dialog).to_contain_text('The files on disk are never touched')
    dialog.get_by_role('button', name='Keep it').click()
    expect(dialog).to_have_count(0)
    first_root.get_by_role('button', name='Revoke…').click()
    dialog.get_by_label(re.compile('Also delete')).check()
    dialog.get_by_role('button', name='Revoke', exact=True).click()
    expect(page.get_by_role('status').filter(has_text='Revoked')).to_contain_text('catalogue rows for it were deleted')
    expect(first_root).to_contain_text('revoked')
    expect(first_root.get_by_role('button', name='Revoke…')).to_be_disabled()

    # forget the revoked root (owner decision q-9): asked with the folder named, confirmed, then only a dated record remains
    grants = main.locator('section[aria-labelledby="h-grants"]')
    shown = first_root.locator('th').inner_text().splitlines()[0]
    forget = first_root.get_by_role('button', name=re.compile('^Forget…'))
    expect(forget).to_have_count(1)
    forget.click()
    ask = page.get_by_role('group', name=re.compile('^Forget '))
    expect(ask).to_be_focused()
    expect(ask).to_contain_text('removes its name and catalogue from its database and its own backup copies, and discards the start-up backup copies')
    expect(ask).to_contain_text('traces may remain in unused disk space until it is overwritten. Your files are not touched.')
    ask.get_by_role('button', name='Keep it').click()
    expect(ask).to_have_count(0)
    expect(forget).to_be_focused()  # a cancelled question hands focus back to the button that asked it
    forget.click()
    ask.get_by_role('button', name='Forget', exact=True).click()
    expect(page.get_by_role('status').filter(has_text='Forgotten')).to_contain_text('No scanned file was touched')
    ok(shown not in roots_table.inner_text(), 'the forgotten root is gone from the roots table')
    record = grants.locator('li', has_text='name forgotten')
    expect(record).to_have_count(1)
    expect(record).to_contain_text('revoked')
    expect(record).to_contain_text('· forgotten')
    ok(shown not in grants.inner_text(), 'the grants list keeps the record without the name')
    expect(record.get_by_role('button')).to_have_count(0)

    # revoke the teacher disclosure grant
    grants.locator('li', has_text='Teacher disclosure').get_by_role('button', name='Revoke…').click()
    page.get_by_role('group', name=re.compile('Revoke grant')).get_by_role('button', name='Revoke', exact=True).click()
    expect(grants.locator('li', has_text='Teacher disclosure')).to_contain_text('revoked')
    expect(grants.locator('li', has_text='Teacher disclosure').get_by_role('button')).to_have_count(0)
    print('PASS Grants & health: revoke root and grant with confirmation, forget a revoked root, state reflected, all effects off')


ROOTS = 'main section[aria-labelledby="h-roots"]'
SCAN_CLEAN, SCAN_DIRTY = '[mock] lab-complete', '[mock] lab-unreadable-folders'


def check_scan_controls(page: Page, base: str, shots: Path | None) -> None:
    """Scan, Refresh and Cancel on a granted root, on the mock transport: a lab root scans, a fixture root is
    refused with the service's reason, a running scan is indeterminate, a partial scan says partial."""
    page.set_viewport_size({'width': 1440, 'height': 900})
    page.goto(f'{base}/?transport=mock#/health')
    page.reload()  # a same-URL goto is only a hash change: reload for a fresh mock
    expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()
    section = page.locator(ROOTS)
    live = section.locator('p.scanlive')
    cards = section.locator('ul.scans li')
    clean = cards.filter(has_text=SCAN_CLEAN)
    dirty = cards.filter(has_text=SCAN_DIRTY)
    fixture = cards.first
    table_row = lambda root: section.locator('tbody tr', has_text=root)

    def shoot(name: str) -> None:
        if not shots:
            return
        for tag, (w, h) in VIEWPORTS.items():
            page.set_viewport_size({'width': w, 'height': h})
            page.wait_for_timeout(300)
            head, body = section.locator('#h-scans').bounding_box(), section.locator('ul.scans').bounding_box()
            top = page.evaluate('scrollY')
            page.screenshot(path=str(shots / f'{name}-{tag}.png'), full_page=True, clip={
                'x': max(0, head['x'] - 8), 'y': head['y'] + top - 8, 'width': body['width'] + 16, 'height': body['y'] + body['height'] - head['y'] + 16})
        page.set_viewport_size({'width': 1440, 'height': 900})

    def scan_btn(row, root: str):
        return row.get_by_role('button', name=f'Scan {root}', exact=True)

    def cancel_btn(row, root: str):
        return row.get_by_role('button', name=f'Cancel scan of {root}', exact=True)

    # idle: a Scan button on each active root, no Refresh before a first scan, a status region that is already in the page
    expect(live).to_have_attribute('role', 'status')
    ok(live.inner_text() == '', 'the scan status region is in the page and empty before any scan')
    expect(scan_btn(clean, SCAN_CLEAN)).to_be_visible()
    expect(clean.get_by_role('button', name=re.compile('^Refresh'))).to_have_count(0)
    expect(table_row(SCAN_CLEAN)).to_contain_text('never scanned')
    ok(not re.search(r'Scanning|Finished|Cancelled', clean.inner_text()), 'an unscanned root claims no scan result')
    ok(clean.get_by_role('button').count() == 1, 'an unscanned root offers Scan and nothing else')
    shoot('scan-idle')

    # refused: the mock answers a fixture root the way the service answers a non-lab root in a synthetic session
    fixture.get_by_role('button', name=re.compile('^Scan ')).click()
    expect(fixture.locator('.problem')).to_contain_text('registered lab roots only')
    expect(live).to_contain_text('registered lab roots only')
    ok(fixture.locator('.job').count() == 0, 'a refused scan leaves no scan job on the root')
    shoot('scan-refused')

    # running: indeterminate (text and elapsed time, no bar that fills, no percentage), Cancel in the same place
    scan_btn(clean, SCAN_CLEAN).click()
    expect(cancel_btn(clean, SCAN_CLEAN)).to_be_focused()
    expect(clean).to_contain_text('Scanning')
    expect(clean).to_contain_text('No progress is reported until the scan ends')
    expect(clean).to_contain_text(re.compile(r'elapsed [1-9]\d* s'))
    ok(clean.locator('[role=progressbar], [role=meter], progress, meter').count() == 0, 'a running scan has no progress bar or meter')
    ok('%' not in clean.inner_text(), 'a running scan shows no percentage')
    expect(live).to_contain_text('Scanning')
    shoot('scan-running')

    # completed: complete coverage only because the mock root is complete; counts; focus stays on the one button
    expect(clean).to_contain_text('Finished, complete coverage', timeout=9000)
    expect(clean).to_contain_text('1,284 files, 212 folders')
    expect(clean).to_contain_text(re.compile(r'took \d+ s'))
    expect(live).to_contain_text('Finished, complete coverage')
    expect(scan_btn(clean, SCAN_CLEAN)).to_be_focused()
    expect(clean.get_by_role('button', name=f'Refresh scan of {SCAN_CLEAN}', exact=True)).to_be_visible()
    ok('partial' not in clean.locator('.job').inner_text().lower(), 'a complete scan is not called partial')
    expect(table_row(SCAN_CLEAN).locator('td').nth(4)).to_have_text('1,284')

    # refresh then cancel: Refresh goes away, focus follows to Cancel, the root ends cancelled and not complete-covered
    clean.get_by_role('button', name=f'Refresh scan of {SCAN_CLEAN}', exact=True).click()
    expect(cancel_btn(clean, SCAN_CLEAN)).to_be_focused()
    cancel_btn(clean, SCAN_CLEAN).click()
    expect(clean).to_contain_text('Cancelled', timeout=5000)
    expect(clean).to_contain_text('not published as a complete scan')
    expect(live).to_contain_text('Cancelled')

    # partial: the root has unreadable folders, so the finished scan says partial and keeps the gap in view
    scan_btn(dirty, SCAN_DIRTY).click()
    expect(dirty).to_contain_text('Finished, partial coverage', timeout=9000)
    expect(dirty).to_contain_text('4 could not be read')
    expect(dirty).to_contain_text('lower bounds')
    ok('complete coverage' not in dirty.locator('.job').inner_text().lower(), 'a partial scan is never called complete')
    expect(table_row(SCAN_DIRTY).locator('td').nth(3)).to_contain_text('partial')
    shoot('scan-partial')

    # leaving the view mid-scan loses nothing: the Explorer refetches on tree.invalidated, and the result is here on return
    scan_btn(dirty, SCAN_DIRTY).click()
    expect(cancel_btn(dirty, SCAN_DIRTY)).to_be_visible()
    page.evaluate("location.hash = '#/explorer'")
    expect(page.get_by_role('heading', name='Explorer', level=1)).to_be_visible()
    page.wait_for_timeout(5200)
    expect(rows(page).first).to_be_visible()
    page.evaluate("location.hash = '#/health'")
    expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()
    expect(section.locator('ul.scans li', has_text=SCAN_DIRTY)).to_contain_text('Finished, partial coverage')
    ok(section.locator('p.scanlive').inner_text() == '', 'a scan that ended while the view was away is not announced again on return')
    print('PASS scan controls: idle, refused, running indeterminate, complete, refresh and cancel, partial, survives leaving the view')


def check_add_folder(page: Page, engine: FakeEngine) -> None:
    """'Add a folder…' against an engine with a native picker: waiting, granted, cancelled, refused, busy and
    the deadline paths. The page never sends a path, and a deadline never reopens the dialog."""
    engine.grant_picker = True
    page.set_viewport_size({'width': 1360, 'height': 900})

    def fresh() -> None:
        engine.roots, engine.grant_calls, engine.scan_calls, engine.jobs = [], [], [], []
        page.goto(f'{engine.base}/#token={TOKEN}')
        page.reload()
        page.evaluate("location.hash = '#/health'")
        expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
        expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()

        reads = page.locator('.caps li').filter(has_text='Content read: duplicates only, on request')
        expect(reads).to_contain_text('available')
        expect(reads).not_to_contain_text('not available')

    add = page.get_by_role('button', name='Add a folder…', exact=True)
    status = page.locator('main section[aria-labelledby="h-roots"] .add p.live')
    cards = page.locator('main ul.scans li')
    table = page.locator('main table.tbl tbody')
    error = page.locator('main p.bad.live')

    # granted: waiting text while the dialog is open (the button stays, aria-disabled, so focus is not lost), then the root and its Scan button
    engine.grant_mode, engine.grant_delay = 'granted', 1.0
    fresh()
    expect(table).to_contain_text('No roots granted')
    ok(status.get_attribute('role') == 'status' and status.inner_text() == '', 'the add-folder status region is in the page and empty before any click')
    add.click()
    expect(status).to_have_text('Waiting for you to choose a folder in the Windows dialog.')
    expect(add).to_have_attribute('aria-disabled', 'true')
    expect(add).to_be_focused()
    add.click(force=True)  # a second click while the dialog is open sends nothing (force: Playwright waits out aria-disabled otherwise)
    page.evaluate('document.activeElement.blur()')  # the native dialog took the window focus: it must come back to the button
    expect(status).to_contain_text('Added E:\\Picked Folder', timeout=5000)
    ok(len(engine.grant_calls) == 1, 'one dialog, one request, however often the button is pressed while waiting')
    call = engine.grant_calls[0]
    ok(call['payload'] == {'purpose': 'metadata_scan'} and call['deadline_ms'] == 60000, f"the request carries no path and asks for the longest deadline: {call['payload']} {call['deadline_ms']}")
    expect(table).to_contain_text('Picked Folder')
    expect(add).not_to_have_attribute('aria-disabled', 'true')
    expect(add).to_be_focused()
    # choosing the folder is the request to read it: one full metadata scan starts, and the page says what it reads
    expect(status).to_contain_text('Reading its names, sizes and dates now.')
    ok(engine.scan_calls == [{'root_id': 'rt_picked_1', 'mode': 'full'}], f'one scan starts by itself for the added folder: {engine.scan_calls}')
    card = cards.filter(has_text='Picked Folder')
    expect(card.get_by_role('button', name=re.compile('^Cancel scan of '))).to_be_visible()
    expect(card).to_contain_text('just added')
    ok(error.inner_text() == '', 'a granted folder shows no error')
    page.evaluate("location.hash = '#/explorer'")
    expect(page.get_by_role('heading', name='Explorer', level=1)).to_be_visible()
    page.evaluate("location.hash = '#/health'")
    expect(page.get_by_role('heading', name='Grants & health', level=1)).to_be_visible()
    expect(table).to_contain_text('Picked Folder')
    ok(status.inner_text() == '' and cards.filter(has_text='just added').count() == 0, 'leaving Health and coming back does not repeat "Added" or the just-added tag')

    # A reply completed while another view was open is still a new receipt on returning.
    fresh()
    add.click()
    expect(status).to_contain_text('Waiting for you')
    page.evaluate("location.hash = '#/explorer'")
    expect(page.get_by_role('heading', name='Explorer', level=1)).to_be_visible()
    wait_until(page, lambda: len(engine.roots) == 1)
    page.evaluate("location.hash = '#/health'")
    expect(status).to_contain_text('Added E:\\Picked Folder')
    expect(cards.filter(has_text='Picked Folder')).to_contain_text('just added')

    # cancelled: quiet and neutral, no root
    engine.grant_mode, engine.grant_delay = 'cancelled', 0.0
    fresh()
    add.click()
    expect(status).to_have_text('No folder was added.')
    expect(add).to_be_focused()
    ok('Picked' not in table.inner_text() and error.inner_text() == '', 'cancelling adds nothing and raises no error')
    ok(engine.scan_calls == [], 'and nothing is read')

    # refused (the unverified-identity refusal): the reason as plain text
    engine.grant_mode = 'refused'
    fresh()
    add.click()
    expect(status).to_contain_text('could not verify that folder')
    expect(table).to_contain_text('No roots granted')

    # busy: a dialog is still open elsewhere, which is not a failure
    engine.grant_mode = 'busy'
    fresh()
    add.click()
    expect(status).to_have_text('A Windows folder dialog may still be open. Check it, then refresh the folder list.')
    expect(add).to_be_focused()

    # deadline, the grant landed: the roots are read again and the new one is reported; the dialog is not reopened
    engine.grant_mode = 'deadline'
    fresh()
    add.click()
    expect(status).to_contain_text('Added E:\\Picked At The Deadline')
    ok(len(engine.grant_calls) == 1, 'deadline_exceeded never reopens the picker')

    # deadline, nothing yet, the owner picks afterwards: the status says so, and the root appears on roots.changed
    engine.grant_mode = 'deadline_late'
    fresh()
    add.click()
    expect(status).to_contain_text('No folder was added yet')
    expect(table).to_contain_text('No roots granted')
    engine.land('E:\\Picked After The Deadline')
    expect(table).to_contain_text('Picked After The Deadline', timeout=5000)
    expect(status).to_contain_text('Added E:\\Picked After The Deadline')  # the late grant is worded as added, not left at the deadline text
    ok(len(engine.grant_calls) == 1, 'a grant that lands after the deadline shows up from roots.changed without a second request')

    # Today, the first screen: it asks for the folder itself, and reading starts from there too
    engine.grant_mode, engine.grant_delay = 'granted', 0.3
    fresh()
    page.evaluate("location.hash = '#/today'")
    expect(page.get_by_role('heading', name='What fills your disk, and what could move?')).to_be_visible()
    expect(page.locator('main')).to_contain_text('It only reads.')
    choose = page.get_by_role('button', name='Choose a folder…', exact=True)
    box = choose.bounding_box()
    ok(box is not None and box['y'] + box['height'] <= 900, f'the button is on the first screen, without scrolling: {box}')
    choose.click()
    expect(page.get_by_role('heading', name='Make room', level=1)).to_be_visible(timeout=5000)
    expect(page.locator('main h2.say')).to_have_text('Reading your folder.')
    wait_until(page, lambda: len(engine.scan_calls) > 0)
    ok(len(engine.scan_calls) == 1, 'the first folder leads to what it is for, and reading starts once')
    expect(page.get_by_role('heading', name='Make room', level=1)).to_be_focused()

    # while it reads, the folders show with what was counted so far; nothing can be ticked and no plan is offered yet
    engine.jobs[-1].update(state='running', rev=2)
    said = lambda: engine.publish({'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': engine.seq, 'event': 'job.state', 'at': '2026-10-01T00:00:00Z', 'catalog_rev': None, 'state_rev': None, 'data': {'job': engine.jobs[-1]}})

    def told() -> None:  # the folders changed; an event under a number already used is dropped by the page
        engine.seq += 1
        engine.publish({'protocol': 'loomward/3', 'epoch': EPOCH, 'seq': engine.seq, 'event': 'roots.changed', 'at': '2026-10-01T00:00:00Z', 'catalog_rev': None, 'state_rev': None, 'data': {'roots': engine.roots[:]}})

    engine.seq += 1
    said()
    engine.found = {'Small': 5000, 'Large': 90000}
    early = page.get_by_role('region', name='Found so far, the largest first')
    expect(early).to_contain_text('Still reading: 95 files so far.', timeout=8000)
    expect(page.locator('main p[role=status]', has_text='The largest folders found so far are listed now.')).to_have_count(1)
    expect(early.locator('.rows > li .name')).to_have_text(['Large', 'Small'])  # the largest folder found so far stands first
    engine.found = {'Small': 200000, 'Large': 90000}
    expect(early).to_contain_text('290 files so far', timeout=8000)
    ok(page.locator('main .rows input, main .plan').count() == 0, 'nothing to tick and no plan before everything is read')
    expect(page.locator('main h2.say')).to_have_text('Reading your folder.')
    expect(page.locator('main .early [role=status]')).to_have_count(0)  # growing numbers are not read out again and again
    asked = engine.served.get('volumes.list', 0)
    for _ in range(10):
        engine.invalidate()
        page.wait_for_timeout(100)
    ok(engine.served.get('volumes.list', 0) - asked <= 2, f"a scan's events do not read the drives again each time: {engine.served.get('volumes.list', 0) - asked}")
    engine.jobs[-1].update(state='completed', rev=3, coverage='complete', finished_at='2026-10-01T00:01:00Z')
    engine.roots[0].update(scan={**engine.roots[0]['scan'], 'state': 'complete', 'coverage': 'complete', 'finished_at': '2026-10-01T00:01:00Z'},
                           totals={'files': 290, 'dirs': 2, 'logical_bytes': '290000', 'allocated_bytes': '290000', 'skipped': 0, 'failed': 0, 'multi_link_entries': 0})
    engine.too_slow = {'tree.slice': 1000}  # the engine is busy just as the reading ends, for longer than the events that ask
    engine.seq += 1
    said()
    page.wait_for_timeout(2000)
    expect(early).to_be_visible()
    ok(engine.too_slow['tree.slice'] < 1000, 'the plan was asked for and was too slow to make')
    engine.too_slow = {}  # no event follows: only the page asking again brings the plan
    expect(page.get_by_role('region', name='Your plan')).to_be_visible(timeout=12000)
    expect(early).to_have_count(0)
    held = page.locator('main [role=alert]').all_inner_texts()
    engine.too_slow = {'roots.list': 1000}
    told()
    wait_until(page, lambda: engine.too_slow['roots.list'] < 1000)
    page.wait_for_timeout(800)
    expect(page.get_by_role('region', name='Your plan')).to_be_visible()
    ok(page.locator('main [role=alert]').all_inner_texts() == held, 'a slow answer takes nothing away and shows no error')
    engine.too_slow = {}
    # the folder changed and is read again: its sums are refused meanwhile, and the plan stays
    again = engine.roots[0]['totals']
    alerts = page.locator('main [role=alert]').all_inner_texts()  # this engine knows no drives, and the page says so
    engine.roots[0].update(totals=None, scan={**engine.roots[0]['scan'], 'state': 'scanning', 'generation': '7'})
    engine.jobs.append({**engine.jobs[-1], 'job_id': 'jb_again', 'seq': engine.jobs[-1]['seq'] + 1, 'state': 'running', 'rev': 1, 'finished_at': None, 'coverage': None})
    engine.slow = {'volumes.list': 0.3}  # the drives answer after the folders: until then no drive is listed, and that takes no plan away
    engine.seq += 1
    said()
    told()
    expect(page.locator('main')).to_contain_text('It is being read again now.')
    page.wait_for_timeout(600)
    expect(page.get_by_role('region', name='Your plan')).to_be_visible()
    engine.slow = {}
    ok(page.locator('main [role=alert]').all_inner_texts() == alerts, 'a second reading shows no error and takes nothing away')
    engine.found = {'Small': 200000, 'Large': 90000, 'New': 900000}
    engine.roots[0].update(totals=again)
    engine.jobs[-1].update(state='completed', rev=2, coverage='complete', finished_at='2026-10-01T00:03:00Z')
    engine.seq += 1
    said()
    expect(page.locator('main .rows > li').first).to_contain_text('New', timeout=9000)
    # a second folder on the same drive is read for the first time: the list stays, and says what is coming
    engine.roots.append({**engine.roots[0], 'root_id': 'rt_second', 'display_path': {**engine.roots[0]['display_path'], 'text': 'E:\\Second Folder'}, 'totals': None,
                         'scan': {**engine.roots[0]['scan'], 'state': 'scanning', 'generation': None, 'finished_at': None}})
    engine.jobs.append({**engine.jobs[-1], 'job_id': 'jb_second', 'root_id': 'rt_second', 'seq': engine.jobs[-1]['seq'] + 1, 'state': 'running', 'rev': 1, 'finished_at': None, 'coverage': None})
    engine.seq += 1
    said()
    told()
    expect(page.locator('main')).to_contain_text('A folder you added is being read now.')
    page.wait_for_timeout(600)
    expect(page.get_by_role('region', name='Your plan')).to_be_visible()
    expect(page.locator('main')).not_to_contain_text('Not in this list')
    engine.jobs[-1].update(state='cancelled', rev=2, coverage='cancelled', finished_at='2026-10-01T00:04:00Z')
    engine.seq += 1
    said()
    engine.roots.pop()
    told()

    # one folder is read, the other is being read again, and the kinds of file come later than the page looks again
    engine.roots.append({**engine.roots[0], 'root_id': 'rt_again', 'display_path': {**engine.roots[0]['display_path'], 'text': 'E:\\Read Again'}, 'totals': None,
                         'scan': {**engine.roots[0]['scan'], 'state': 'scanning', 'generation': '7'}})
    engine.slow = {'stats.breakdown': 5.0}
    page.evaluate("location.hash = '#/today'")
    page.reload()
    page.evaluate("location.hash = '#/room'")
    expect(page.get_by_role('region', name='Your plan')).to_be_visible(timeout=11000)
    engine.slow = {}
    engine.roots.pop()

    # a first reading is cancelled while its sums so far are on their way: they are not shown afterwards
    kept = engine.roots[0]
    engine.roots[0] = {**kept, 'totals': None, 'scan': {**kept['scan'], 'state': 'scanning', 'generation': None, 'finished_at': None}}
    engine.jobs.append({**engine.jobs[-1], 'job_id': 'jb_late', 'root_id': kept['root_id'], 'seq': engine.jobs[-1]['seq'] + 1, 'state': 'running', 'rev': 1, 'finished_at': None, 'coverage': None})
    engine.held = threading.Event()
    page.reload()
    expect(page.get_by_role('heading', name='Make room', level=1)).to_be_visible()
    page.wait_for_timeout(500)
    engine.seq += 1
    said()
    wait_until(page, lambda: engine.served.get('held', 0) > 0)
    engine.jobs[-1].update(state='cancelled', rev=2, coverage='cancelled', finished_at='2026-10-01T00:05:00Z')
    engine.seq += 1
    said()
    expect(page.locator('main h2.say')).not_to_have_text('Reading your folder.')
    page.wait_for_timeout(500)
    page.evaluate("() => { window.seen = 0; new MutationObserver(() => { if (document.querySelector('main .early')) window.seen++; }).observe(document.body, { childList: true, subtree: true }); }")
    engine.held.set()
    page.wait_for_timeout(1000)
    ok(page.evaluate('window.seen') == 0, 'sums that arrive after a reading was cancelled are never shown')
    engine.held = None
    engine.roots[0] = kept
    engine.found = None

    # the drives were read before the folder's drive was measured: the page reads them again before it shows a list to tick
    lab = json.loads((ROOT / 'contracts/v3/examples/commands/volumes.list.result.json').read_text(encoding='utf-8'))['volumes'][0]
    engine.roots[0]['volume_id'], engine.drives, engine.found = lab['volume_id'], [], {'Small': 200000, 'Large': 90000}
    page.evaluate("location.hash = '#/health'")
    page.reload()
    expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
    page.wait_for_timeout(500)
    page.evaluate("() => { window.said = []; new MutationObserver(() => { const h = document.querySelector('main h2.say'); if (h) window.said.push(h.textContent); }).observe(document.body, { childList: true, subtree: true, characterData: true }); }")
    engine.drives = [lab]
    page.evaluate("location.hash = '#/room'")
    expect(page.locator('main h2.say')).to_contain_text('% full', timeout=2500)
    expect(page.get_by_role('region', name='Your plan')).to_be_visible()
    said_so = page.evaluate('window.said')
    ok(said_so and not any('not known' in s or 'No drive' in s for s in said_so), f'a drive that is measured is never called unknown on the way: {said_so}')
    # a drive that cannot be measured at all: the plan still comes, and the page does not keep asking
    engine.drives = [{**lab, 'capacity_bytes': None, 'free_bytes': None}]
    page.evaluate("location.hash = '#/health'")
    page.reload()
    expect(page.get_by_role('status', name='Session status')).to_contain_text('Ready')
    page.evaluate("location.hash = '#/room'")
    page.wait_for_timeout(1500)
    asked = engine.served.get('volumes.list', 0)
    page.wait_for_timeout(1500)
    ok(engine.served.get('volumes.list', 0) - asked <= 1, f"a drive that cannot be measured is not asked for again and again: {engine.served.get('volumes.list', 0) - asked}")
    expect(page.locator('main h2.say')).to_contain_text('is not known')
    expect(page.get_by_role('region', name='Your plan')).to_be_visible()
    engine.drives = engine.found = None
    engine.roots[0]['volume_id'] = None

    # the only folder is no longer the one that was granted: the first screen comes back, and what happened stays said
    engine.roots[0]['grant_state'] = 'identity_changed'
    page.evaluate("location.hash = '#/today'")
    page.reload()
    expect(page.get_by_role('heading', name='What fills your disk, and what could move?')).to_be_visible()
    expect(page.locator('main')).to_contain_text('now looks like a different folder')

    # no picker: the button is gone and the page says where folders are added
    engine.grant_picker = False
    fresh()
    expect(page.get_by_role('button', name='Add a folder…')).to_have_count(0)
    expect(page.locator('main')).to_contain_text('Folders are added in the desktop app.')
    print('PASS Add a folder: waiting, granted, cancelled, refused, busy, deadline then re-read, no picker')


def check_narrow(page: Page, base: str) -> None:
    page.set_viewport_size({'width': 390, 'height': 844})
    for view in ('explorer', 'tiers', 'companion', 'health'):
        page.goto(f'{base}/?transport=mock#/{view}')
        expect(page.locator('main h1')).to_be_visible()
        page.wait_for_timeout(400)
        ok(page.evaluate('document.documentElement.scrollWidth <= window.innerWidth'), f'no horizontal page scroll at 390 px on {view}')
    page.set_viewport_size({'width': 1360, 'height': 900})


WIDE_FONTS = {'Courier New': '"Courier New", monospace', 'Verdana': 'Verdana, sans-serif'}
FONT_CSS = ':root, :root[data-theme] { --font-ui: %(f)s !important; --font-display: %(f)s !important; --font-mono: %(f)s !important; } * { font-family: %(f)s !important; }'


def check_narrow_wide_fonts(page: Page, base: str) -> None:
    """Hosted CI has none of the Windows fonts, and users have other fonts and text scaling: wide fallback
    faces must never push a view past the viewport. Fonts are forced with a constructed stylesheet (the
    page's CSP forbids inline <style>)."""
    for width in (390, 320):
        page.set_viewport_size({'width': width, 'height': 844})
        for label, family in WIDE_FONTS.items():
            page.goto(f'{base}/?transport=mock#/explorer')
            page.reload()  # a same-URL goto is only a hash change: reload for a fresh mock (earlier checks revoked roots)
            expect(page.locator('main h1')).to_be_visible()
            page.evaluate('(css) => { const s = new CSSStyleSheet(); s.replaceSync(css); document.adoptedStyleSheets = [s]; }', FONT_CSS % {'f': family})
            for view in ('explorer', 'tiers', 'companion', 'health'):
                page.evaluate(f"location.hash = '#/{view}'")
                expect(page.locator('main h1')).to_be_visible()
                page.wait_for_timeout(500)
                if view == 'tiers':
                    page.get_by_role('button', name='Simulate', exact=True).click()
                    expect(page.get_by_role('heading', name='Alternatives')).to_be_visible()
                if view == 'companion':
                    page.locator('table.procs tbody tr').first.get_by_role('button').click()
                    expect(page.get_by_role('region', name='Explanation')).to_be_visible()
                if view == 'health':
                    page.get_by_role('button', name='Revoke…').first.click()
                    expect(page.get_by_role('group', name=re.compile('Revoke root access'))).to_be_visible()
                page.wait_for_timeout(150)
                over = page.evaluate('document.documentElement.scrollWidth - window.innerWidth')
                ok(over <= 0, f'no horizontal page scroll at {width} px in {label} on {view} (over by {over})')
    page.set_viewport_size({'width': 1360, 'height': 900})


def check_covers_result_retry(browser) -> None:
    """Retry only a completed job's retained report; never start another content read."""
    report = json.loads((ROOT / 'contracts/v3/examples/commands/coverage.result.result.json').read_text())
    job = json.loads((ROOT / 'contracts/v3/examples/commands/coverage.start.result.json').read_text())['job']
    job.update(state='completed', rev=2, started_at=job['created_at'], finished_at=report['observed_at'])

    class CoversEngine(FakeEngine):
        def __init__(self):
            super().__init__()
            self.reads = []
            self.starts = []
            self.expired = False
            self.lists = 0
            self.retry_arrived = threading.Event()
            self.retry_release = threading.Event()

        def result(self, req):
            cmd, payload = req['command'], req['payload']
            if cmd == 'jobs.list' and payload.get('kinds') == ['coverage']:
                self.lists += 1
                return {'jobs': [job]}
            if cmd == 'coverage.start':
                self.starts.append(payload)
                return ('permission_denied', 'Synthetic witness forbids a new content read')
            if cmd == 'coverage.result':
                self.reads.append(payload)
                if self.expired:
                    return ('not_found', 'Synthetic retained report expired')
                if len(self.reads) == 1:
                    return ('internal_error', 'Synthetic result read failed')
                self.retry_arrived.set()
                if not self.retry_release.wait(8):
                    return ('internal_error', 'Synthetic retry witness timed out')
                return report
            return super().result(req)

    engine = CoversEngine()
    engine.start()
    page = browser.new_page()
    try:
        page.goto(f'{engine.base}/#token={TOKEN}')
        open_view(page, 'Duplicates')
        retry = page.get_by_role('button', name='Retry result', exact=True)
        expect(retry).to_be_visible()
        expect(page.get_by_role('status').filter(has_text='Synthetic result read failed')).to_be_visible()
        ok(engine.reads == [{'job_id': job['job_id']}], 'coverage: a failed read retains the completed job without retrying automatically')
        lists = engine.lists
        engine.invalidate()
        wait_until(page, lambda: engine.lists > lists)
        expect(retry).to_be_visible()
        retry.focus()
        retry.press('Enter')
        wait_until(page, engine.retry_arrived.is_set)
        expect(retry).to_be_visible()
        expect(retry).to_be_disabled()
        engine.retry_release.set()
        expect(page.locator('main .covers-verdict')).to_contain_text('Partial result:')
        expect(page.get_by_role('heading', name='Coverage result', exact=True)).to_be_focused()
        expect(retry).to_have_count(0)
        ok(engine.reads == [{'job_id': job['job_id']}] * 2 and not engine.starts,
           'coverage: Retry result reads the same retained job and never starts another check')

        engine.expired = True
        engine.reads.clear()
        page.reload()
        expect(page.get_by_role('status').filter(has_text='its report is no longer available')).to_be_visible()
        expect(retry).to_have_count(0)
        expect(page.locator('main .covers-verdict')).to_have_count(0)
        ok(engine.reads == [{'job_id': job['job_id']}] and not engine.starts,
           'coverage: not_found stays expired without a retry control or a new content read')
    finally:
        engine.retry_release.set()
        page.close()
        engine.stop()


def run_views(page: Page, base: str, shots: Path | None) -> None:
    """Runs every L13 scenario. `shots` is the evidence directory, or None to skip screenshots."""
    if shots:
        shots.mkdir(parents=True, exist_ok=True)

    def shoot(name: str) -> None:
        if not shots:
            return
        for tag, (w, h) in VIEWPORTS.items():
            page.set_viewport_size({'width': w, 'height': h})
            page.wait_for_timeout(350)
            page.screenshot(path=str(shots / f'{name}-{tag}.png'), full_page=True)
        page.set_viewport_size({'width': 1360, 'height': 900})

    page.set_viewport_size({'width': 1360, 'height': 900})
    check_covers_result_retry(page.context.browser)
    check_process_strip(page.context.browser, base, shots)
    check_process_strip_failures(page.context.browser)
    check_resource_trends(page.context.browser)
    check_health_forget_unused(page.context.browser)
    check_health_forget_identity(page.context.browser)
    check_explorer_mock(page, base, shoot)
    check_explorer_context(page.context.browser, shots)
    engine = FakeEngine()
    engine.start()
    try:
        check_explorer_engine(page, engine)
        check_explorer_starts(page, engine)
        check_explorer_fallback(page, engine)
        check_explorer_reissued_ids(page, engine)
        check_tiers_loading_followups(page, engine)
        check_tiers_source_eligibility(page, engine)
        check_tiers_assumption_refresh(page, engine)
        check_tiers_refused(page, engine)
        check_tiers_legacy_candidates(page, engine)
        check_backups_import(page, engine)
        check_backups_update(page, engine)
        check_diagnostics_save(page, engine)
        check_add_folder(page, engine)
    finally:
        engine.stop(page)
    check_tiers(page, base, shoot)
    check_companion(page, base, shoot)
    check_health(page, base, shoot)
    check_backups(page, base, shoot)
    check_alerts(page, base, shoot)
    check_alert_threshold_roundtrip(page)
    check_scan_controls(page, base, shots)
    check_narrow(page, base)
    check_narrow_wide_fonts(page, base)
