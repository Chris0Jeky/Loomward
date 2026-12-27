"""scripts/nightly_watchdog.py: freshness, completeness and signedness of the nightly channel (q-30, q-31, q-33)."""

import copy
import datetime as dt
import importlib.util
import json
import io
import time
import random
from contextlib import redirect_stdout
from unittest.mock import patch
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location("nightly_watchdog", ROOT / "scripts" / "nightly_watchdog.py")
wd = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(wd)

REPO = "example/Loomward"
INST = "Loomward_0.3.0-nightly.20261218.490_x64-setup.exe"
PREV = "Loomward_0.3.0-nightly.20261213.486_x64-setup.exe"
H1, H2 = "a" * 64, "b" * 64


def release(sha, installer, digest, signed=False, tag="nightly"):
    assets = [{"name": installer, "digest": f"sha256:{digest}", "state": "uploaded"},
              {"name": wd.SUMS, "digest": None, "state": "uploaded"}]
    texts = {wd.SUMS: f"{digest}  {installer}\n"}
    if signed:
        url = f"https://github.com/{REPO}/releases/download/{tag}/{installer}"
        texts["latest.json"] = json.dumps({"version": installer.split("_")[1], "platforms": {t: {"signature": "SIG", "url": url} for t in wd.TARGETS}})
        texts[installer + ".sig"] = "SIG\n"
        assets += [{"name": "latest.json", "digest": None, "state": "uploaded"},
                   {"name": installer + ".sig", "digest": None, "state": "uploaded"}]
    return {"sha": sha, "published_at": "2026-12-18T15:14:47Z", "name": f"Loomward {installer.split('_')[1]} (unsigned nightly)",
            "assets": assets, "texts": texts}


def healthy(signed=False):
    return {
        "now": "2026-12-18T16:00:00+00:00",
        "main": {"sha": "m" * 40, "date": "2026-12-18T14:00:00Z", "ci": "success"},
        "releases": {"nightly": release("n" * 40, INST, H1, signed),
                     "nightly-previous": release("p" * 40, PREV, H2, signed, tag="nightly-previous")},
        "compare": {"status": "identical", "ahead_by": 0, "oldest_missing": None},
        "previous_compare": "ahead",
    }


def codes(facts, expect_signed=False, grace=24.0, half=False):
    findings, _ = wd.check(facts, expect_signed, grace, half, REPO)
    return sorted({c for c, _ in findings})


class Check(unittest.TestCase):
    def test_healthy_unsigned_channel_is_quiet_and_reports_signedness(self):
        findings, summary = wd.check(healthy(), False, 24.0, False, REPO)
        self.assertEqual(findings, [])
        self.assertIn("updater-signed: no (expected: no, key not configured (q-30))", summary)

    def test_healthy_signed_channel(self):
        self.assertEqual(codes(healthy(signed=True), expect_signed=True), [])

    def test_stale_only_past_the_grace_period(self):
        f = healthy()
        f["compare"] = {"status": "ahead", "ahead_by": 3, "oldest_missing": "2026-12-17T10:00:00Z"}  # 30 h ago
        self.assertEqual(codes(f), ["nightly_stale"])
        self.assertEqual(codes(f, grace=48), [])
        f["compare"]["oldest_missing"] = None  # cannot tell how long: an alarm, not a pass
        self.assertEqual(codes(f, grace=48), ["nightly_stale"])

    def test_missing_nightly_and_missing_previous(self):
        f = healthy()
        f["releases"]["nightly"] = None
        self.assertEqual(codes(f), ["nightly_missing"])
        f = healthy()
        f["releases"]["nightly-previous"] = None
        self.assertEqual(codes(f), ["previous_missing"])

    def test_nightly_off_main_and_previous_not_older(self):
        for status in ("behind", "diverged"):
            f = healthy()
            f["compare"]["status"] = status
            self.assertEqual(codes(f), ["nightly_not_on_main"])
        for pc in ("behind", "identical", None):
            f = healthy()
            f["previous_compare"] = pc
            self.assertEqual(codes(f), ["previous_not_older"])

    def test_installer_and_checksums(self):
        f = healthy()
        f["releases"]["nightly"]["texts"][wd.SUMS] = f"{H2}  {INST}\n"
        self.assertEqual(codes(f), ["nightly_checksums_mismatch"])
        f["releases"]["nightly"]["texts"][wd.SUMS] = f"{H1}  other.exe\n"
        self.assertEqual(codes(f), ["nightly_checksums_mismatch"])
        del f["releases"]["nightly"]["texts"][wd.SUMS]
        self.assertEqual(codes(f), ["nightly_checksums_missing"])
        f = healthy()
        f["releases"]["nightly"]["assets"] = [a for a in f["releases"]["nightly"]["assets"] if a["name"] != INST]
        self.assertEqual(codes(f), ["nightly_installer"])
        f = healthy()
        f["releases"]["nightly"]["assets"][0]["state"] = "starter"
        self.assertEqual(codes(f), ["nightly_upload_incomplete"])
        f = healthy()
        f["releases"]["nightly"]["texts"][wd.SUMS] = f"{H2}  {INST}\n{H1}  {INST}\n"  # sha256sum --check would fail
        self.assertEqual(codes(f), ["nightly_checksums_mismatch"])
        f = healthy()
        f["releases"]["nightly"]["assets"][0]["digest"] = None  # cannot check the sums: an alarm, not a pass
        self.assertEqual(codes(f), ["nightly_digest_unknown"])

    def test_lost_signature_when_the_key_is_configured(self):
        f = healthy(signed=True)
        rel = f["releases"]["nightly"]
        del rel["texts"]["latest.json"]
        self.assertEqual(codes(f, expect_signed=True), ["nightly_unsigned"])

    def test_a_manifest_that_exists_must_match_its_release(self):
        for mutate in (
            lambda r: r["texts"].__setitem__(INST + ".sig", "OTHER"),
            lambda r: r["texts"].__setitem__("latest.json", r["texts"]["latest.json"].replace("/nightly/", "/nightly-previous/")),
            lambda r: r["texts"].__setitem__("latest.json", "{not json"),
            lambda r: r["texts"].__setitem__("latest.json", json.dumps({"platforms": {}})),
            lambda r: r["texts"].__setitem__("latest.json", r["texts"]["latest.json"].replace("20261218.490", "20261217.1")),
            lambda r: r["texts"].__setitem__("latest.json", r["texts"]["latest.json"].replace('"version": "0.3.0-nightly.20261218.490"', '"version": "0.3.0-nightly.20261218.49"')),
            lambda r: r["texts"].__setitem__("latest.json", r["texts"]["latest.json"].replace('"version": "0.3.0-nightly.20261218.490"', '"version": "Loomward"')),
            lambda r: r["texts"].__setitem__("latest.json", r["texts"]["latest.json"].replace('"SIG"', "null")),  # no crash
        ):
            f = healthy(signed=True)
            mutate(f["releases"]["nightly"])
            # Checked whether or not signing is expected: a broken manifest misleads updaters either way.
            self.assertEqual(codes(f, expect_signed=False), ["nightly_manifest"])
            _, summary = wd.check(f, False, 24.0, False, REPO)
            self.assertIn("updater-signed: no", " ".join(summary))  # a manifest that fails is not "signed"

    def test_an_unsigned_rollback_is_fine_once_signing_starts(self):
        f = healthy(signed=True)
        f["releases"]["nightly-previous"] = release("p" * 40, PREV, H2, False, tag="nightly-previous")
        self.assertEqual(codes(f, expect_signed=True), [])

    def test_half_configured_key_is_an_alarm(self):
        self.assertEqual(codes(healthy(), half=True), ["signing_half_configured"])

    def test_only_the_watchdogs_own_issue_is_managed(self):
        title = wd.ISSUE_TITLE
        stranger = {"number": 7, "title": title, "author": {"login": "someone-else"}}
        bot = {"number": 8, "title": title, "author": {"login": "app/github-actions"}}
        owner = {"number": 9, "title": title, "author": {"login": "Example"}}
        self.assertIsNone(wd.own_issue([stranger], REPO))
        self.assertEqual(wd.own_issue([stranger, bot], REPO), bot)
        self.assertEqual(wd.own_issue([owner], REPO), owner)
        self.assertIsNone(wd.own_issue([{"number": 1, "title": "other", "author": {"login": "app/github-actions"}}], REPO))

    def test_issue_actions(self):
        self.assertEqual(wd.issue_action(None, [("x", "y")]), "create")
        self.assertEqual(wd.issue_action({"number": 1}, [("x", "y")]), "update")
        self.assertEqual(wd.issue_action({"number": 1}, []), "close")
        self.assertEqual(wd.issue_action(None, []), "none")

    def test_rendered_codes_round_trip(self):
        _, summary = wd.check(healthy(), False, 24.0, False, REPO)  # real summary lines, e.g. "updater-signed: no"
        body = wd.render([("nightly_stale", "m"), ("previous_missing", "n")], summary, None)
        self.assertEqual(wd._codes_in(body), {"nightly_stale", "previous_missing"})
        self.assertTrue(body.startswith("**Alarm**"))


class Gather(unittest.TestCase):
    """Reads the GitHub API shapes the watchdog depends on, with canned responses."""

    def api_for(self, overrides=None):
        rel = lambda tag, inst, aid: {"name": f"{tag} title", "published_at": "2026-12-18T15:14:47Z", "assets": [
            {"id": aid, "name": inst, "digest": f"sha256:{H1}", "state": "uploaded"},
            {"id": aid + 1, "name": wd.SUMS, "digest": "sha256:x", "state": "uploaded"}]}
        table = {
            f"repos/{REPO}/commits/main": {"sha": "m" * 40, "commit": {"committer": {"date": "2026-12-18T14:00:00Z"}}},
            f"repos/{REPO}/actions/workflows/ci.yml/runs?head_sha={'m' * 40}&per_page=1": {"workflow_runs": [{"conclusion": "success"}]},
            f"repos/{REPO}/releases/tags/nightly": rel("nightly", INST, 10),
            f"repos/{REPO}/git/ref/tags/nightly": {"object": {"type": "commit", "sha": "n" * 40}},
            f"repos/{REPO}/releases/tags/nightly-previous": rel("nightly-previous", PREV, 20),
            f"repos/{REPO}/git/ref/tags/nightly-previous": {"object": {"type": "tag", "sha": "t" * 40}},
            f"repos/{REPO}/git/tags/{'t' * 40}": {"object": {"type": "commit", "sha": "p" * 40}},
            # main: n <- x (merge of PR commit b, committed days earlier) <- m (merge). The lag runs from x's merge.
            f"repos/{REPO}/compare/{'n' * 40}...{'m' * 40}": {"status": "ahead", "ahead_by": 4, "commits": [
                {"sha": "b" * 40, "parents": [{"sha": "n" * 40}], "commit": {"committer": {"date": "2026-12-15T09:00:00Z"}}},
                {"sha": "x" * 40, "parents": [{"sha": "n" * 40}, {"sha": "b" * 40}], "commit": {"committer": {"date": "2026-12-18T12:00:00Z"}}},
                {"sha": "c" * 40, "parents": [{"sha": "x" * 40}], "commit": {"committer": {"date": "2026-12-16T09:00:00Z"}}},
                {"sha": "m" * 40, "parents": [{"sha": "x" * 40}, {"sha": "c" * 40}], "commit": {"committer": {"date": "2026-12-18T14:00:00Z"}}}]},
            f"repos/{REPO}/compare/{'p' * 40}...{'n' * 40}": {"status": "ahead"},
            f"repos/{REPO}/commits/{'x' * 40}": {"files": [{"filename": "crates/a/src/a.rs"}]},
            f"repos/{REPO}/commits/{'m' * 40}": {"files": [{"filename": "docs/a.md"}]},
        }
        table.update(overrides or {})
        downloads = {11: f"{H1}  {INST}\n", 21: f"{H1}  {PREV}\n"}
        def api(path):
            result = copy.deepcopy(table[path])
            # A successful GitHub commit-detail response identifies its commit.
            if isinstance(result, dict) and "files" in result and "/commits/" in path:
                result.setdefault("sha", path.rsplit("/", 1)[1])
            return result
        return api, (lambda i: downloads[i])

    def test_gathers_and_checks_a_lagging_channel(self):
        api, dl = self.api_for()
        facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
        self.assertEqual(facts["releases"]["nightly-previous"]["sha"], "p" * 40)  # annotated tag dereferenced
        self.assertEqual(facts["compare"], {"status": "ahead", "ahead_by": 4, "ships": True, "oldest_missing": "2026-12-18T12:00:00Z"})
        self.assertEqual(facts["main"]["ci"], "success")
        findings, summary = wd.check(facts, False, 24.0, False, REPO)
        self.assertEqual(findings, [])
        self.assertIn("nightly is 4 commit(s) behind main; the oldest has waited 4.0 h", summary)
        self.assertEqual(codes(facts, grace=3), ["nightly_stale"])

    def test_a_nightly_behind_by_documents_only_is_not_stale(self):
        for files, stale in [([{"filename": "docs/a.md"}], []), ([{"filename": "docs/a.md"}, {"filename": "app/src/a.ts"}], ["nightly_stale"]),
                             ([{"filename": "docs/a.rs", "previous_filename": "crates/x/src/a.rs"}], ["nightly_stale"]),
                             (None, ["nightly_stale"])]:
            with self.subTest(files=files and files[0], n=files and len(files)):
                api, dl = self.api_for()
                key = f"repos/{REPO}/compare/{'n' * 40}...{'m' * 40}"
                api, dl = self.api_for({key: {**api(key), "files": files}})
                facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
                self.assertEqual(codes(facts, grace=3), stale)

    def test_a_full_file_list_is_settled_by_the_merges_themselves(self):
        key = f"repos/{REPO}/compare/{'n' * 40}...{'m' * 40}"
        full = {**self.api_for()[0](key), "files": [{"filename": f"docs/{i}.md"} for i in range(300)]}
        docs = {"files": [{"filename": "docs/a.md"}]}
        for x_files, stale in [(docs, []), ({"files": [{"filename": "crates/a/src/a.rs"}]}, ["nightly_stale"])]:
            with self.subTest(x=x_files):
                api, dl = self.api_for({key: full, f"repos/{REPO}/commits/{'x' * 40}": x_files})
                facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
                self.assertEqual(codes(facts, grace=3), stale)

    def test_the_wait_starts_at_the_oldest_merge_that_ships(self):
        docs, code = {"files": [{"filename": "docs/a.md"}]}, {"files": [{"filename": "crates/a/src/a.rs"}]}
        x, m = f"repos/{REPO}/commits/{'x' * 40}", f"repos/{REPO}/commits/{'m' * 40}"
        for x_files, m_files, since in [(docs, code, "2026-12-18T14:00:00Z"), (code, docs, "2026-12-18T12:00:00Z"),
                                        (None, code, "2026-12-18T12:00:00Z"),  # unreadable files count as shipping
                                        ({"files": []}, code, "2026-12-18T14:00:00Z")]:  # an empty merge does not
            with self.subTest(x=x_files, m=m_files):
                api, dl = self.api_for({x: x_files, m: m_files})
                facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
                self.assertEqual(facts["compare"]["oldest_missing"], since)

    def test_a_missing_release_is_a_fact_not_a_crash(self):
        api, dl = self.api_for({f"repos/{REPO}/releases/tags/nightly": None, f"repos/{REPO}/git/ref/tags/nightly": None})
        facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
        self.assertIsNone(facts["releases"]["nightly"])
        self.assertEqual(codes(facts), ["nightly_missing"])

    def test_a_capped_compare_is_stale_not_healthy(self):
        # Past 250 commits main's head is not in the list, so the arrival time is unknown: alarm.
        self.assertIsNone(wd._arrivals([{"sha": "b" * 40, "parents": [], "commit": {"committer": {"date": "2026-12-18T12:00:00Z"}}}], "m" * 40, "n" * 40, 1))
        # A list shorter than ahead_by may hold the head yet omit the oldest arrival: unknown too.
        head = {"sha": "m" * 40, "parents": [{"sha": "x" * 40}], "commit": {"committer": {"date": "2026-12-18T14:00:00Z"}}}
        self.assertIsNone(wd._arrivals([head], "m" * 40, "x" * 40, 300))
        self.assertEqual(wd._arrivals([head], "m" * 40, "x" * 40, 1), [head])


    def test_incomplete_first_parent_compare_never_claims_docs_only(self):
        key = f"repos/{REPO}/compare/{'n' * 40}...{'m' * 40}"
        good = self.api_for()[0](key)
        docs = {"files": [{"filename": "docs/notes.md"}]}
        details = {f"repos/{REPO}/commits/{i * 40}": docs for i in ("x", "m")}
        def missing_interior(c):
            c["commits"] = [r for r in c["commits"] if r["sha"] != "x" * 40]
            c["commits"].append({"sha": "u" * 40, "parents": [{"sha": "n" * 40}]})
        def wrong_base(c):
            c["commits"][1]["parents"][0]["sha"] = "u" * 40
        def duplicate(c):
            c["commits"][0] = copy.deepcopy(c["commits"][2])
        def count_conflicts(c):
            c["ahead_by"] = 3
        def bad_date(c):
            c["commits"][1]["commit"]["committer"]["date"] = "unavailable"
        for mutate in (missing_interior, wrong_base, duplicate, count_conflicts, bad_date):
            with self.subTest(mutation=mutate.__name__):
                sample = copy.deepcopy(good)
                mutate(sample)
                api, dl = self.api_for({key: sample, **details})
                facts = wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))
                self.assertIsNone(facts["compare"]["oldest_missing"])
                self.assertTrue(facts["compare"]["ships"])
                self.assertEqual(codes(facts), ["nightly_stale"])
        api, dl = self.api_for(details)
        self.assertEqual(codes(wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))), [])

    def test_arrivals_matches_first_parent_oracle_on_shuffled_merge_lists(self):
        import random
        rng = random.Random(0xA123)
        for _ in range(240):
            base = "base"
            records, chain = [], []
            parent = base
            for i in range(rng.randint(1, 35)):
                first_parent = parent
                parents = [{"sha": first_parent}]
                if rng.randrange(2):
                    side = {"sha": f"side-{i}", "parents": parents[:]}
                    records.append(side)
                    parents.append({"sha": side["sha"]})
                main = {"sha": f"main-{i}", "parents": parents,
                        "commit": {"committer": {"date": "2026-12-18T12:00:00Z"}}}
                records.append(main)
                chain.append(main)
                parent = main["sha"]
            rng.shuffle(records)
            self.assertEqual(wd._arrivals(records, parent, base, len(records)), chain)
            # The same-length list with a broken edge cannot prove the whole interval.
            bad = copy.deepcopy(records)
            oldest = next(record for record in bad if record["sha"] == "main-0")
            oldest["parents"][0]["sha"] = "missing"
            self.assertIsNone(wd._arrivals(bad, parent, base, len(bad)))

    def test_malformed_arrival_records_are_unknown(self):
        def commit(sha, parent):
            return {"sha": sha, "parents": [{"sha": parent}],
                    "commit": {"committer": {"date": "2026-12-18T12:00:00Z"}}}
        head = commit("head", "middle")
        middle = commit("middle", "base")
        for records in (
            [head, commit("middle", "head")],  # inconsistent first-parent cycle
            [head, {**middle, "parents": []}],
            [head, {**middle, "parents": [{"sha": []}]}],
            [head, {**middle, "commit": {"committer": {"date": "2026-12-18T12:00:00"}}}],
            [head, {**middle, "commit": None}],
            [head, None],
            [head, commit("base", "before")],
        ):
            self.assertIsNone(wd._arrivals(records, "head", "base", len(records)))
        self.assertIsNone(wd._arrivals([head, middle], "head", "base", True))
        self.assertEqual(wd._arrivals([head, middle], "head", "base", 2), [middle, head])

    def test_an_unmeasurable_main_raises(self):
        api, dl = self.api_for({f"repos/{REPO}/commits/main": None})
        with self.assertRaises(wd.MeasureError):
            wd.gather(REPO, api, dl, dt.datetime(2026, 12, 18, 16, tzinfo=dt.timezone.utc))


class RecheckCache(unittest.TestCase):
    """No API or release action: count injected immutable observations."""

    def fixture(self, n=8, files_per=20, stamps=None):
        sha = lambda i: f"{i:040x}"
        old, prev = sha(1), sha(0)
        stamps = stamps or (dt.datetime.now(dt.timezone.utc) - dt.timedelta(days=4))
        commits = []
        detail = {}
        for i in range(2,n+2):
            date = (stamps + dt.timedelta(minutes=i)).isoformat()
            h = sha(i)
            commits.append({"sha":h,"parents":[{"sha":sha(i-1)}],
                            "commit":{"committer":{"date":date}}})
            changed = [{"filename":f"docs/synthetic-{i}-{j}.md"} for j in range(files_per)]
            if i == n+1:
                changed.append({"filename":"app/src/synthetic.ts"})
            detail[f"repos/{REPO}/commits/{h}"] = {"sha":h,"files":changed}
        head = commits[-1]["sha"]
        rel = lambda inst,aid: {"name":"synthetic release","published_at":stamps.isoformat(),"assets":[
            {"id":aid,"name":inst,"digest":f"sha256:{H1}","state":"uploaded"},
            {"id":aid+1,"name":wd.SUMS,"digest":"sha256:x","state":"uploaded"}]}
        table = {**detail,
                 f"repos/{REPO}/commits/main":commits[-1],
                 f"repos/{REPO}/actions/workflows/ci.yml/runs?head_sha={head}&per_page=1":{"workflow_runs":[{"conclusion":"success"}]},
                 f"repos/{REPO}/releases/tags/nightly":rel(INST,10),
                 f"repos/{REPO}/git/ref/tags/nightly":{"object":{"type":"commit","sha":old}},
                 f"repos/{REPO}/releases/tags/nightly-previous":rel(PREV,20),
                 f"repos/{REPO}/git/ref/tags/nightly-previous":{"object":{"type":"commit","sha":prev}},
                 f"repos/{REPO}/compare/{old}...{head}":{"status":"ahead","ahead_by":n,
                      "commits":commits,"files":[{"filename":"app/src/synthetic.ts"}]},
                 f"repos/{REPO}/compare/{prev}...{old}":{"status":"ahead"}}
        calls, downloads = [], []
        def api(path):
            calls.append(path)
            return copy.deepcopy(table[path])
        def download(id):
            downloads.append(id)
            return {11:f"{H1}  {INST}\n",21:f"{H1}  {PREV}\n"}[id]
        return table,detail,calls,downloads,api,download,head

    def test_warm_cache_cannot_stand_in_for_a_fresh_complete_arrival_chain(self):
        table, detail, calls, downloads, api, download, head = self.fixture()
        now = dt.datetime.now(dt.timezone.utc)
        comparison = next(value for key, value in table.items() if "/compare/" in key and "commits" in value)
        for response in detail.values():
            response["files"] = [{"filename": "docs/only.md"}]
        cache = wd.CommitFileDecisions()
        fresh = lambda: wd.gather(REPO, api, download, now, commit_files=cache)
        self.assertFalse(fresh()["compare"]["ships"])
        initial_reads = sum(path in detail for path in calls)
        # Main has the same SHA, but compare no longer proves arrival at the published base.
        link = comparison["commits"][0]["parents"][0]
        old_parent = link["sha"]
        link["sha"] = "f" * 40
        broken = fresh()
        self.assertIsNone(broken["compare"]["oldest_missing"])
        self.assertIn("nightly_stale", codes(broken))
        self.assertEqual(sum(path in detail for path in calls), initial_reads)
        link["sha"] = old_parent
        self.assertFalse(fresh()["compare"]["ships"])
        self.assertEqual(sum(path in detail for path in calls), initial_reads)
        self.assertEqual(downloads, [11, 21] * 3)

    def test_incomplete_or_misbound_docs_on_cold_read_cannot_clear_an_alarm(self):
        for change in ({"sha": "f" * 40}, {"sha": None}, {"truncated": True}, {"incomplete_results": True},
                       {"files": [{"filename": ""}]}, {"files": [{}]}):
            with self.subTest(change=change):
                table, detail, calls, _, api, download, head = self.fixture(n=1)
                path, response = next(iter(detail.items()))
                response.update({"files": [{"filename": "docs/notes.md"}]}, **change)
                cache = wd.CommitFileDecisions()
                now = dt.datetime.now(dt.timezone.utc)
                first = wd.gather(REPO, api, download, now, commit_files=cache)
                self.assertIn("nightly_stale", codes(first))
                table[path] = {"sha": head, "files": [{"filename": "docs/notes.md"}]}
                later = wd.gather(REPO, api, download, now, commit_files=cache)
                self.assertFalse(later["compare"]["ships"])
                self.assertEqual(calls.count(path), 2)

    def test_actual_alarm_recheck_reuses_only_immutable_commit_file_facts(self):
        table,detail,calls,downloads,api,download,head = self.fixture(20)
        output = io.StringIO()
        with patch.object(wd,"_gh_api",side_effect=api), patch.object(wd,"_download",return_value=download), \
             patch.object(wd,"_pubkey_set",return_value=False), patch.object(wd.time,"sleep"), \
             patch.object(wd,"_gh",side_effect=AssertionError("outside transport")), \
             patch.dict(wd.os.environ,{},clear=True), redirect_stdout(output):
            code = wd.main(["--repo",REPO,"--grace-hours","0","--recheck-seconds","1"])
        self.assertEqual(code,1)
        self.assertIn("nightly_stale",output.getvalue())
        self.assertEqual(sum(path in detail for path in calls),20)  # old CLI made 40 detail calls
        self.assertEqual(calls.count(f"repos/{REPO}/commits/main"),2)
        self.assertEqual(calls.count(f"repos/{REPO}/releases/tags/nightly"),2)
        self.assertEqual(downloads,[11,21,11,21])

    def test_mutable_release_main_and_ci_are_reread_while_cached_decision_stays_exact(self):
        table,detail,calls,downloads,api,download,head = self.fixture()
        cache=wd.CommitFileDecisions()
        now=dt.datetime.now(dt.timezone.utc)
        first=wd.gather(REPO,api,download,now,commit_files=cache)
        table[f"repos/{REPO}/actions/workflows/ci.yml/runs?head_sha={head}&per_page=1"]["workflow_runs"][0]["conclusion"]="failure"
        table[f"repos/{REPO}/releases/tags/nightly"]["assets"][0]["state"]="pending"
        second=wd.gather(REPO,api,download,now,commit_files=cache)
        baseline=wd.gather(REPO,api,download,now)
        self.assertEqual(second,baseline)
        self.assertEqual(first["compare"],second["compare"])
        self.assertEqual(second["main"]["ci"],"failure")
        self.assertIn("nightly_upload_incomplete",codes(second))
        self.assertEqual(sum(p in detail for p in calls),16) # two scans of 8 (uncached first + reference)
        self.assertEqual(calls.count(f"repos/{REPO}/commits/main"),3)
        self.assertEqual(len(downloads),6)

    def test_missing_capped_or_unverified_detail_is_never_cached(self):
        sha="a"*40
        good={"sha":sha,"files":[{"filename":"app/src/real.ts"}]}
        unsafe=(None,{"sha":sha,"files":None},
                {"sha":sha,"files":[{"filename":f"docs/{i}.md"} for i in range(300)]},
                {"files":[{"filename":"docs/a.md"}]},
                {"sha":"b"*40,"files":[{"filename":"docs/a.md"}]},
                {"sha":sha,"files":[{}]},
                {"sha":sha,"truncated":True,"files":[{"filename":"docs/a.md"}]})
        for first in unsafe:
            with self.subTest(kind=type(first),sha=(first or {}).get("sha")):
                cache=wd.CommitFileDecisions()
                responses=iter((first,good))
                reads=[]
                def api(p): reads.append(p);return next(responses)
                cache.shipping(REPO,sha,api)
                self.assertTrue(cache.shipping(REPO,sha,api))
                self.assertEqual(len(reads),2)
                self.assertTrue(cache.shipping(REPO,sha,api))
                self.assertEqual(len(reads),2)

    def test_rename_empty_and_bounded_lru_and_repository_scope(self):
        cache=wd.CommitFileDecisions(limit=2)
        reads=[]
        def api(path):
            reads.append(path)
            sha=path.rsplit("/",1)[-1]
            files=[] if sha=="a"*40 else [{"filename":"docs/a.md","previous_filename":"app/src/a.ts"}]
            return {"sha":sha,"files":files}
        self.assertFalse(cache.shipping(REPO,"a"*40,api))
        self.assertTrue(cache.shipping(REPO,"b"*40,api))
        self.assertFalse(cache.shipping(REPO,"a"*40,api)) # touch a; evict b
        self.assertTrue(cache.shipping(REPO,"c"*40,api))
        self.assertTrue(cache.shipping(REPO,"b"*40,api))
        self.assertEqual(len(reads),4)
        self.assertTrue(cache.shipping("another/repo","c"*40,api))
        self.assertEqual(len(reads),5)
        uncached=wd.CommitFileDecisions(limit=0)
        uncached.shipping(REPO,"a"*40,api);uncached.shipping(REPO,"a"*40,api)
        self.assertEqual(len(reads),7)

    def test_seeded_complete_path_and_rename_decisions_match_uncached_oracle(self):
        rng=random.Random(2071)
        cache=wd.CommitFileDecisions(limit=250)
        paths=["docs/a.md","app/prototype/a.js","tests/test_x.py","crates/a/tests/c.rs",
               "README.md","scripts/release_meta.py","app/src/a.ts","unfamiliar/a","evidence/v3/a.md"]
        def inert(p):
            return p.startswith(("docs/","app/prototype/","tests/","evidence/")) or "/tests/" in p or ("/" not in p and p.endswith(".md"))
        reads=0
        for i in range(200):
            sha=f"{i:040x}"
            files=[]
            expected=False
            for _ in range(rng.randrange(6)):
                row={"filename":rng.choice(paths)}
                if rng.random()<.35:row["previous_filename"]=rng.choice(paths)
                files.append(row)
                expected |= any(not inert(p) for p in row.values())
            def api(_):
                nonlocal reads
                reads+=1
                return {"sha":sha,"files":files}
            self.assertEqual(cache.shipping(REPO,sha,api),expected)
            self.assertEqual(cache.shipping(REPO,sha,api),expected)
        self.assertEqual(reads,200)

    def test_paired_recheck_request_counts_and_wall_overhead(self):
        now=dt.datetime.now(dt.timezone.utc)
        def run(n,cached):
            table,detail,calls,downloads,api,download,head=self.fixture(n,30,now-dt.timedelta(days=4))
            cache=wd.CommitFileDecisions() if cached else None
            start=time.perf_counter()
            facts=[wd.gather(REPO,api,download,now,commit_files=cache) for _ in range(2)]
            span=(time.perf_counter()-start)*1000
            # Compare normalized facts without depending on per-fixture creation clock.
            self.assertEqual(facts[0],facts[1])
            return (span,len(calls),sum(p in detail for p in calls),len(downloads),facts)
        for n in (8,200):
            run(n,False);run(n,True)
            b,a=[],[]
            for i in range(9):
                if i%2: aa=run(n,True);bb=run(n,False)
                else: bb=run(n,False);aa=run(n,True)
                self.assertEqual(bb[2],2*n)
                self.assertEqual(aa[2],n)
                self.assertEqual(bb[3],aa[3])
                self.assertEqual(bb[4],aa[4])
                self.assertEqual(bb[1]-aa[1],n)
                b.append(bb[0]);a.append(aa[0])
            print(json.dumps({"commits":n,"api_before":bb[1],"api_after":aa[1],
                  "details_before":bb[2],"details_after":aa[2],"asset_reads":aa[3],
                  "before_ms":[round(x,3) for x in b],"after_ms":[round(x,3) for x in a],
                  "median_before":round(sorted(b)[4],3),"median_after":round(sorted(a)[4],3),
                  "faster_pairs":sum(y<x for x,y in zip(b,a))}))


if __name__ == "__main__":
    unittest.main()
