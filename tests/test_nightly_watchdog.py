"""scripts/nightly_watchdog.py: freshness, completeness and signedness of the nightly channel (q-30, q-31, q-33)."""

import copy
import datetime as dt
import importlib.util
import json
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
        return (lambda p: copy.deepcopy(table[p])), (lambda i: downloads[i])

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


if __name__ == "__main__":
    unittest.main()
