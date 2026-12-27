"""Nightly watchdog: is the rolling nightly fresh, complete and signed as expected? (HUMAN_TODO q-30, q-31, q-33)

nightly.yml publishes only when a CI run for a push to main succeeds, so a stalled or broken channel
looks exactly like a quiet one. This measures it instead. Runs daily from
.github/workflows/nightly-watchdog.yml, and locally (read-only unless --issue):

  py -3 scripts/nightly_watchdog.py [--repo R] [--signing-secret-set] [--grace-hours 24] [--issue]

Checks, for `nightly` and `nightly-previous`: the release and its tag exist; the nightly is on main and
no commit has waited longer than the grace period since it reached main (merge time, first parent), unless nothing
that ships changed, when no build is due; exactly one installer, listed with the
asset's own digest in SHA256SUMS.txt; and the updater manifest. Signedness is expected when both halves
of the updater key are configured (the repository secret and the public key in native/tauri.conf.json,
which is what the build itself requires); a manifest that exists must be right either way. The manifest
is checked for consistency with its release (.sig, URL, version), not cryptographically verified.

Fail open with an alarm (owner, 2026-12-18): this gates nothing. Exit 0 healthy, 1 alarm, 2 could not
measure, which is an alarm too, never silence. With --issue the result lands in one tracked GitHub
issue: opened or updated while alarming, closed when healthy again.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Any, Callable
from urllib.parse import quote

sys.path.insert(0, str(Path(__file__).resolve().parent))
from release_meta import ships  # noqa: E402 - the rule nightly.yml publishes by

ROOT = Path(__file__).resolve().parents[1]
REPO = "Chris0Jeky/Loomward"
TAGS = ("nightly", "nightly-previous")
# The updater targets release_meta.py writes into latest.json.
TARGETS = ("windows-x86_64-nsis", "windows-x86_64")
ISSUE_TITLE = "Nightly watchdog: the nightly channel needs attention"
SUMS = "SHA256SUMS.txt"


class MeasureError(Exception):
    """A fact could not be measured; reported as an alarm, never as healthy."""


def _parse_time(s: str) -> dt.datetime:
    return dt.datetime.fromisoformat(s.replace("Z", "+00:00"))


class CommitFileDecisions:
    """Per-watchdog invocation cache of complete, SHA-bound shipping decisions.

    Only immutable commit detail can be reused across the alarm recheck. Main,
    refs, release assets, workflow state and comparisons are fresh observations.
    Do not keep an absent, capped, ambiguous or otherwise unproven file list.
    """

    def __init__(self, limit: int = 250):
        if limit < 0:
            raise ValueError("negative arrival decision cache limit")
        self.limit = limit
        self._known: dict[tuple[str, str], bool] = {}

    def shipping(self, repo: str, sha: str, api: Callable[[str], Any]) -> bool:
        key = (repo, sha)
        if key in self._known:
            decision = self._known.pop(key)
            self._known[key] = decision  # bounded LRU; keep decisions, not file bodies
            return decision
        response = api(f"repos/{repo}/commits/{sha}")
        changed = response.get("files") if isinstance(response, dict) else None
        # Partial/misbound responses cannot disprove a shipping change, even
        # on the first measurement (there may never be an alarm recheck).
        if (not isinstance(response, dict) or response.get("sha") != sha
                or response.get("truncated") or response.get("incomplete_results")
                or not isinstance(changed, list) or len(changed) >= 300
                or not all(isinstance(f, dict) and isinstance(f.get("filename"), str) and f["filename"]
                           and (f.get("previous_filename") is None or
                                isinstance(f["previous_filename"], str) and f["previous_filename"])
                           for f in changed)):
            return True
        decision = changed != [] and _ships(changed)
        if self.limit and re.fullmatch(r"[0-9a-f]{40}", sha):
            self._known[key] = decision
            if len(self._known) > self.limit:
                self._known.pop(next(iter(self._known)))
        return decision


def gather(repo: str, api: Callable[[str], Any], download: Callable[[int], str], now: dt.datetime,
           *, commit_files: CommitFileDecisions | None = None) -> dict:
    """Collects the facts `check` reads. `api` returns parsed JSON or None for 404; `download` an asset's text."""
    main = api(f"repos/{repo}/commits/main")
    if not main:
        raise MeasureError("main has no head commit")
    facts: dict[str, Any] = {
        "now": now.isoformat(),
        "main": {"sha": main["sha"], "date": main["commit"]["committer"]["date"]},
        "releases": {},
    }
    runs = api(f"repos/{repo}/actions/workflows/ci.yml/runs?head_sha={main['sha']}&per_page=1") or {}
    first = (runs.get("workflow_runs") or [None])[0]
    facts["main"]["ci"] = (first.get("conclusion") or first.get("status")) if first else None
    for tag in TAGS:
        rel = api(f"repos/{repo}/releases/tags/{tag}")
        ref = api(f"repos/{repo}/git/ref/tags/{tag}")
        if not rel:
            facts["releases"][tag] = None
            continue
        sha = None
        if ref:
            obj = ref["object"]
            if obj["type"] == "tag":  # annotated: dereference to the commit
                obj = api(f"repos/{repo}/git/tags/{obj['sha']}")["object"]
            sha = obj["sha"]
        assets = [{"name": a["name"], "digest": a.get("digest"), "state": a.get("state")} for a in rel.get("assets", [])]
        texts = {}
        for a in rel.get("assets", []):
            if a["name"] == SUMS or a["name"] == "latest.json" or a["name"].endswith(".sig"):
                texts[a["name"]] = download(a["id"])
        facts["releases"][tag] = {"sha": sha, "published_at": rel.get("published_at"), "name": rel.get("name"),
                                  "assets": assets, "texts": texts}
    nightly, previous = facts["releases"]["nightly"], facts["releases"]["nightly-previous"]
    if nightly and nightly["sha"]:
        cmp = api(f"repos/{repo}/compare/{nightly['sha']}...{main['sha']}")
        if not cmp:
            raise MeasureError("cannot compare the nightly with main")
        due = _ships(cmp.get("files"))
        oldest = None
        if due and cmp["status"] == "ahead":
            chain = _arrivals(cmp.get("commits") or [], main["sha"], nightly["sha"], cmp.get("ahead_by"))
            if chain:
                decisions = commit_files if commit_files is not None else CommitFileDecisions(limit=0)
                oldest = _oldest_shipping(chain, lambda sha: decisions.shipping(repo, sha, api))
                due = oldest is not None
        facts["compare"] = {"status": cmp["status"], "ahead_by": cmp.get("ahead_by", 0), "ships": due,
                            "oldest_missing": oldest}
        if previous and previous["sha"]:
            pc = api(f"repos/{repo}/compare/{previous['sha']}...{nightly['sha']}")
            facts["previous_compare"] = pc["status"] if pc else None
    return facts


def _ships(files: list[dict] | None) -> bool:
    """Whether main holds anything the nightly should be rebuilt for. GitHub lists at most 300 files: a full or
    missing list may hide one, so it counts as yes."""
    if not files or len(files) >= 300:
        return True
    return ships([f[k] for f in files for k in ("filename", "previous_filename") if f.get(k)])


def _arrivals(commits: list[dict], head: str, base: str, ahead_by: int | None = None) -> list[dict] | None:
    """Complete first-parent arrivals, oldest first, ending exactly at the published commit.

    Compare lists can include PR-side commits (ahead_by counts those too). A list truncated at 250,
    a broken first-parent edge, or a malformed record is unknown, not a documents-only channel.
    """
    if not isinstance(commits, list) or type(ahead_by) is not int or not 0 < ahead_by == len(commits) <= 250:
        return None
    by_sha = {}
    for commit in commits:
        sha = commit.get("sha") if isinstance(commit, dict) else None
        if not isinstance(sha, str) or not sha or sha == base or sha in by_sha:
            return None
        by_sha[sha] = commit
    sha, chain, visited = head, [], set()
    while sha != base:
        if sha not in by_sha or sha in visited:
            return None
        visited.add(sha)
        record = by_sha[sha]
        parents = record.get("parents")
        if not isinstance(parents, list) or not parents or not isinstance(parents[0], dict):
            return None
        parent = parents[0].get("sha")
        if not isinstance(parent, str) or not parent:
            return None
        try:
            date = _parse_time(record["commit"]["committer"]["date"])
            if date.utcoffset() is None:
                return None
        except (AttributeError, KeyError, TypeError, ValueError, OverflowError):
            return None
        chain.append(record)
        sha = parent
    return chain[::-1] or None


def _oldest_shipping(chain: list[dict], shipping) -> str | None:
    """When the oldest arrival that ships reached main; None when none does (the compare's file list was only
    full). A merge of documents alone was rightly not published, so the wait must not start there. An arrival
    whose files cannot be read counts as shipping; one that changes no file does not."""
    for commit in chain:
        if shipping(commit["sha"]):
            return commit["commit"]["committer"]["date"]
    return None


def _check_release(tag: str, rel: dict, expect_signed: bool, repo: str) -> tuple[list[tuple[str, str]], bool]:
    """Findings for one release, and whether it carries an updater manifest."""
    out: list[tuple[str, str]] = []
    if not rel["sha"]:
        out.append((f"{tag}_tag_missing", f"`{tag}` has a release but no tag"))
    names = [a["name"] for a in rel["assets"]]
    installers = [n for n in names if n.endswith("-setup.exe")]
    if len(installers) != 1:
        out.append((f"{tag}_installer", f"`{tag}` has {len(installers)} installers, expected exactly one"))
    bad_state = [a["name"] for a in rel["assets"] if a.get("state") != "uploaded"]
    if bad_state:
        out.append((f"{tag}_upload_incomplete", f"`{tag}` assets not fully uploaded: {', '.join(bad_state)}"))
    sums = rel["texts"].get(SUMS)
    if sums is None:
        out.append((f"{tag}_checksums_missing", f"`{tag}` has no {SUMS}"))
    elif len(installers) == 1:
        inst = installers[0]
        entries = [(m.group(2), m.group(1).lower()) for m in re.finditer(r"^([0-9a-fA-F]{64})\s+\*?(.+?)\s*$", sums, re.M)]
        listed = dict(entries)
        digest = next(a["digest"] for a in rel["assets"] if a["name"] == inst)
        if [name for name, _ in entries].count(inst) > 1:
            out.append((f"{tag}_checksums_mismatch", f"`{tag}` {SUMS} lists {inst} more than once"))
        elif inst not in listed:
            out.append((f"{tag}_checksums_mismatch", f"`{tag}` {SUMS} does not list {inst}"))
        elif not (digest and digest.startswith("sha256:")):
            out.append((f"{tag}_digest_unknown", f"`{tag}` installer has no sha256 digest from GitHub to check {SUMS} against"))
        elif digest[7:].lower() != listed[inst]:
            out.append((f"{tag}_checksums_mismatch", f"`{tag}` {SUMS} disagrees with the uploaded installer's digest"))
    manifest = rel["texts"].get("latest.json")
    signed = False
    if manifest is None:
        if expect_signed:
            out.append((f"{tag}_unsigned", f"`{tag}` has no updater manifest (latest.json) although the updater key is configured"))
    else:
        problems = _check_manifest(tag, manifest, rel, installers, repo)
        out.extend(problems)
        signed = not problems  # a manifest that does not check out is not a signed release
    return out, signed


def _check_manifest(tag: str, manifest: str, rel: dict, installers: list[str], repo: str) -> list[tuple[str, str]]:
    code = f"{tag}_manifest"
    try:
        doc = json.loads(manifest)
        platforms = doc["platforms"]
    except (ValueError, KeyError, TypeError):
        return [(code, f"`{tag}` latest.json is not a readable updater manifest")]
    out = []
    version = doc.get("version") if isinstance(doc, dict) else None
    # The title is "Loomward <version> (... nightly)": the version is its second word, exactly.
    if not isinstance(version, str) or not version or (rel.get("name") or "").split()[1:2] != [version]:
        out.append((code, f"`{tag}` latest.json version {version!r} is not this release's version"))
    sigs = [t for n, t in rel["texts"].items() if n.endswith(".sig")]
    sig = sigs[0].strip() if len(sigs) == 1 else None
    want_url = (f"https://github.com/{repo}/releases/download/{tag}/{quote(installers[0])}" if len(installers) == 1 else None)
    for target in TARGETS:
        entry = platforms.get(target) if isinstance(platforms, dict) else None
        if not isinstance(entry, dict) or not isinstance(entry.get("signature"), str) or not entry["signature"].strip():
            out.append((code, f"`{tag}` latest.json has no signature for {target}"))
            continue
        if sig is None:
            out.append((code, f"`{tag}` latest.json is signed but the release has {len(sigs)} .sig files, expected one"))
        elif entry["signature"].strip() != sig:
            out.append((code, f"`{tag}` latest.json signature for {target} differs from the release's .sig"))
        if want_url and entry.get("url") != want_url:
            out.append((code, f"`{tag}` latest.json for {target} points at {entry.get('url')!r}, not this release's installer"))
    return sorted(set(out))


def check(facts: dict, expect_signed: bool, grace_hours: float, half_configured: bool = False,
          repo: str = REPO) -> tuple[list[tuple[str, str]], list[str]]:
    """Returns (findings, summary lines). Any finding is an alarm."""
    findings: list[tuple[str, str]] = []
    summary: list[str] = []
    now = _parse_time(facts["now"])
    main = facts["main"]
    summary.append(f"main head {main['sha'][:12]} (CI: {main.get('ci') or 'unknown'})")
    if half_configured:
        findings.append(("signing_half_configured", "only one half of the updater key is configured (the secret or the "
                         "public key in native/tauri.conf.json): builds publish unsigned; see RELEASING.md and HUMAN_TODO q-30"))
    nightly = facts["releases"].get("nightly")
    if not nightly:
        findings.append(("nightly_missing", "there is no `nightly` release: the channel is down (a failed publish "
                         "may have deleted it before recreating it)"))
    else:
        cmp = facts.get("compare") or {}
        status = cmp.get("status")
        if status == "identical":
            summary.append("nightly is main's head")
        elif status == "ahead":
            oldest = cmp.get("oldest_missing")
            lag = (now - _parse_time(oldest)).total_seconds() / 3600 if oldest else None
            summary.append(f"nightly is {cmp.get('ahead_by')} commit(s) behind main"
                           + (f"; the oldest has waited {lag:.1f} h" if lag is not None else ""))
            if cmp.get("ships") is False:
                summary.append("nothing that ships changed since the nightly, so none is due")
            elif lag is None or lag > grace_hours:
                findings.append(("nightly_stale", f"the nightly is {cmp.get('ahead_by')} commit(s) behind main and the oldest "
                                 f"has waited {'an unknown time' if lag is None else f'{lag:.1f} h'} (grace {grace_hours:g} h); "
                                 f"main head CI: {main.get('ci') or 'unknown'}"))
        elif status in ("behind", "diverged"):
            findings.append(("nightly_not_on_main", f"the nightly's commit is not on main (compare status {status})"))
        elif nightly["sha"]:
            findings.append(("nightly_compare_unknown", f"cannot tell how the nightly relates to main (status {status!r})"))
        if nightly.get("published_at"):
            summary.append(f"nightly published {nightly['published_at']} ({nightly.get('name')})")
        f, signed = _check_release("nightly", nightly, expect_signed, repo)
        findings += f
        summary.append(f"updater-signed: {'yes' if signed else 'no'} (expected: {'yes' if expect_signed else 'no, key not configured (q-30)'})")
    previous = facts["releases"].get("nightly-previous")
    if not previous:
        findings.append(("previous_missing", "there is no `nightly-previous` release: the one-download rollback is gone"))
    else:
        # The rollback may predate signing (the first signed nightly rotates an unsigned one here): a manifest it
        # has is still checked, but its absence is not an alarm.
        f, _ = _check_release("nightly-previous", previous, False, repo)
        findings += f
        pc = facts.get("previous_compare")
        if nightly and pc != "ahead":  # the publisher never rotates a build onto its own commit
            findings.append(("previous_not_older", f"`nightly-previous` is not an older build of `nightly`'s history (compare status {pc!r})"))
    return findings, summary


def render(findings: list[tuple[str, str]], summary: list[str], run_url: str | None) -> str:
    head = "**Alarm**" if findings else "**Healthy**"
    lines = [f"{head}: nightly watchdog ({dt.datetime.now(dt.timezone.utc):%Y-%m-%d %H:%M} UTC)", ""]
    lines += [f"- `{code}`: {msg}" for code, msg in findings]
    if findings:
        lines.append("")
    lines += [f"- {s}" for s in summary]
    if run_url:
        lines += ["", f"Run: {run_url}"]
    return "\n".join(lines) + "\n"


def issue_action(open_issue: dict | None, findings: list[tuple[str, str]]) -> str:
    """create / update / close / none: one tracked issue carries the alarm until the channel is healthy."""
    if findings:
        return "update" if open_issue else "create"
    return "close" if open_issue else "none"


def _codes_in(body: str) -> set[str]:
    return set(re.findall(r"^- `([a-z_-]+)`:", body or "", re.M))


def _gh(*args: str, stdin: str | None = None) -> str:
    r = subprocess.run(["gh", *args], input=stdin, capture_output=True, text=True, encoding="utf-8")
    if r.returncode != 0:
        raise MeasureError(f"gh {' '.join(args[:2])} failed: {r.stderr.strip()[:300]}")
    return r.stdout


def _gh_api(path: str) -> Any:
    r = subprocess.run(["gh", "api", path], capture_output=True, text=True, encoding="utf-8")
    if r.returncode != 0:
        if "HTTP 404" in r.stderr:
            return None
        raise MeasureError(f"gh api {path} failed: {r.stderr.strip()[:300]}")
    return json.loads(r.stdout)


def _download(repo: str) -> Callable[[int], str]:
    return lambda asset_id: _gh("api", f"repos/{repo}/releases/assets/{asset_id}", "-H", "Accept: application/octet-stream")


def own_issue(issues: list[dict], repo: str) -> dict | None:
    """The watchdog's open issue: its title, opened by the workflow's bot or the repository owner. Anyone can open
    an issue with the same title in a public repository; the watchdog never edits or closes theirs."""
    trusted = {"github-actions", "app/github-actions", repo.split("/")[0].lower()}
    return next((i for i in issues if i.get("title") == ISSUE_TITLE
                 and str((i.get("author") or {}).get("login", "")).lower() in trusted), None)


def report_issue(repo: str, findings: list[tuple[str, str]], body: str) -> str:
    # A plain listing, not --search: the search index can lag a just-created issue and breed duplicates.
    found = json.loads(_gh("issue", "list", "--repo", repo, "--state", "open", "--limit", "500", "--json", "number,title,body,author"))
    open_issue = own_issue(found, repo)
    action = issue_action(open_issue, findings)
    if action == "create":
        _gh("issue", "create", "--repo", repo, "--title", ISSUE_TITLE, "--body-file", "-", stdin=body)
    elif action == "update":
        n = str(open_issue["number"])
        changed = _codes_in(open_issue["body"]) != {c for c, _ in findings}
        _gh("issue", "edit", n, "--repo", repo, "--body-file", "-", stdin=body)
        if changed:  # a new kind of failure is news; the same alarm again only refreshes the body
            _gh("issue", "comment", n, "--repo", repo, "--body-file", "-", stdin=body)
    elif action == "close":
        n = str(open_issue["number"])
        _gh("issue", "comment", n, "--repo", repo, "--body-file", "-", stdin=body)
        _gh("issue", "close", n, "--repo", repo)
    return action


def _pubkey_set() -> bool:
    try:
        conf = json.loads((ROOT / "native" / "tauri.conf.json").read_text(encoding="utf-8"))
        return bool(str(conf["plugins"]["updater"]["pubkey"]).strip())
    except (OSError, ValueError, KeyError, TypeError):
        return False


def _escape(msg: str) -> str:
    """Workflow-command escaping, so a multi-line message stays one annotation."""
    return msg.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--repo", default=REPO)
    ap.add_argument("--signing-secret-set", action="store_true", help="the TAURI_SIGNING_PRIVATE_KEY secret is configured")
    ap.add_argument("--grace-hours", type=float, default=24.0)
    ap.add_argument("--issue", action="store_true", help="open, update or close the tracked watchdog issue")
    ap.add_argument("--recheck-seconds", type=float, default=0,
                    help="on an alarm, measure once more after this long (a publish briefly deletes the nightly)")
    args = ap.parse_args(argv)
    pubkey = _pubkey_set()
    expect_signed = args.signing_secret_set and pubkey
    half = args.signing_secret_set != pubkey
    run_url = None
    if os.environ.get("GITHUB_RUN_ID"):
        run_url = f"{os.environ.get('GITHUB_SERVER_URL', 'https://github.com')}/{args.repo}/actions/runs/{os.environ['GITHUB_RUN_ID']}"
    commit_files = CommitFileDecisions()  # local to this invocation, including a single alarm recheck

    def measure() -> tuple[list[tuple[str, str]], list[str], int]:
        try:
            facts = gather(args.repo, _gh_api, _download(args.repo), dt.datetime.now(dt.timezone.utc),
                           commit_files=commit_files)
            findings, summary = check(facts, expect_signed, args.grace_hours, half, args.repo)
            return findings, summary, 1 if findings else 0
        except Exception as e:  # fail open with an alarm: never a silent crash, never a false healthy
            return [("watchdog_could_not_measure", f"{type(e).__name__}: {e}")], [], 2

    findings, summary, code = measure()
    if findings and args.recheck_seconds > 0:
        print(f"alarm on the first measurement ({', '.join(c for c, _ in findings)}); measuring again in {args.recheck_seconds:g} s")
        time.sleep(args.recheck_seconds)
        findings, summary, code = measure()
    body = render(findings, summary, run_url)
    sys.stdout.write(body)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as fh:
            fh.write(body)
    for c, msg in findings:
        print(f"::error title=nightly watchdog ({c})::{_escape(msg)}")
    if args.issue:
        try:
            print(f"tracked issue: {report_issue(args.repo, findings, body)}")
        except MeasureError as e:
            print(f"::error title=nightly watchdog::could not update the tracked issue: {_escape(str(e))}")
            code = code or 2
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
