"""Which hosted CI jobs a pull request gets (scripts/ci_plan.py): no git, no cargo."""
import contextlib
import io
import json
import re
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import ci_plan  # noqa: E402
import rust_tests  # noqa: E402
import verify  # noqa: E402

WORKFLOW = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
EVERYTHING = set(ci_plan.JOBS)


def needed(changed, crates=(), full=False):
    scope = verify.Scope(full, tuple(crates), (), (), False, (), tuple(changed))
    return {job for job, on in ci_plan.jobs_for(scope, changed, WORKFLOW).items() if on}


class PlanTests(unittest.TestCase):
    def test_docs_and_python_need_no_job_but_python(self):
        self.assertEqual(needed(["docs/a.md", "python/loomward/a.py", "backlog/issues.json"]), set())

    def test_an_app_change_needs_the_app_and_the_desktop_shell_only(self):
        self.assertEqual(needed(["app/src/a.ts"]), {"app", "live", "desktop"})

    def test_a_native_change_needs_the_desktop(self):
        self.assertIn("desktop", needed(["native/src/main.rs"]))

    def test_a_crate_nobody_links_needs_only_the_native_job(self):
        self.assertEqual(needed(["crates/loomward-cli/src/main.rs"], ["loomward-cli"]), {"native"})

    def test_a_service_change_skips_the_catalogue_and_the_app_fixtures(self):
        crates = ["loomward-service", "loomward-http", "loomward-mcp"]
        self.assertEqual(needed(["crates/loomward-service/src/a.rs"], crates), {"native", "live", "desktop"})

    def test_a_catalogue_change_runs_its_crash_sweep(self):
        self.assertIn("catalog", needed(["crates/loomward-catalog/src/a.rs"], ["loomward-catalog"]))

    def test_unknown_full_and_ci_changes_need_everything(self):
        self.assertEqual(needed(["odd/file"], full=True), EVERYTHING)
        self.assertEqual({j for j, on in ci_plan.jobs_for(None, [], WORKFLOW).items() if on}, EVERYTHING)
        for path in [".github/workflows/ci.yml", ".github/actions/x/action.yml", "scripts/ci_plan.py", "scripts/verify.py",
                     "scripts/test_windows_standard_user.ps1", "scripts/build_broker.py", "scripts/test_app.py"]:
            with self.subTest(path=path):
                self.assertEqual(needed([path]), EVERYTHING)

    def test_a_failure_to_decide_needs_everything(self):
        def boom(base):
            raise RuntimeError("no git")
        for gather in (boom, lambda base: (None, "git failed")):
            jobs, reasons = ci_plan.plan("x", gather=gather)
            self.assertTrue(all(jobs.values()))
            self.assertIn("everything", reasons[0])

    def test_all_prints_every_job(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            ci_plan.main(["HEAD^1", "--all"])
        self.assertEqual(out.getvalue().split(), [f"{job}=true" for job in ci_plan.JOBS])

    def test_the_workflow_uses_every_line_and_only_pull_requests_are_narrowed(self):
        for job in ci_plan.JOBS:
            self.assertIn(f"{job}: ${{{{ steps.plan.outputs.{job} }}}}", WORKFLOW)
        gates = dict(re.findall(r"^  ([a-z-]+):\n(?:    .*\n)*?    needs: plan\n    if: (.+)$", WORKFLOW, re.M))
        output = "needs.plan.outputs.{} == 'true'".format  # a misspelt output is empty, so its job would never run
        self.assertEqual(gates, {"native": output("native"), "windows-catalog": output("native"), "desktop": output("desktop"),
                                 "app": f"{output('app')} || {output('live')}"})
        self.assertEqual(set(re.findall(r"needs\.plan\.outputs\.(\w+)", WORKFLOW)), EVERYTHING)
        self.assertRegex(WORKFLOW, r"- id: plan\n        shell: bash ")  # without pipefail a crash would skip every job
        self.assertRegex(WORKFLOW, r"github\.event_name != 'pull_request' && '--all'")

    def test_only_linux_delegates_its_production_build_to_the_live_gate(self):
        app = WORKFLOW.split("\n  app:\n", 1)[1]
        self.assertIn("- if: runner.os != 'Linux'\n        run: npm --prefix app run build", app)
        self.assertEqual(app.count("run: npm --prefix app run build"), 1)
        self.assertRegex(app, r"- name: Live HTTP browser checks\n        if: runner.os == 'Linux'\n"
                              r"        run: python scripts/test_app.py --live-serve(?:\n|$)")
        self.assertRegex(app, r"- if: runner.os == 'Linux' && needs.plan.outputs.app == 'true'\n"
                              r"        run: python scripts/test_app.py\n")

    def test_the_crates_behind_the_desktop_and_the_live_server_are_complete(self):
        native = (ROOT / "native/Cargo.toml").read_text(encoding="utf-8")
        broker = (ROOT / "scripts/build_broker.py").read_text(encoding="utf-8")
        linked = set(re.findall(r'^(loomward-\w+) = \{ path = "\.\./crates/', native, re.M)) | set(re.findall(r'"-p", "(loomward-\w+)"', broker))
        self.assertEqual(linked, ci_plan.DESKTOP_CRATES)
        live = (ROOT / "scripts/test_app.py").read_text(encoding="utf-8")
        self.assertEqual(set(re.findall(r"'-p', '(loomward-\w+)'", live)), ci_plan.LIVE_CRATES)

    def test_a_broker_change_runs_the_live_check_that_starts_it(self):
        self.assertIn("live", needed(["crates/loomward-broker/src/main.rs"], ["loomward-broker"]))


class RunnerTests(unittest.TestCase):
    def test_only_test_programs_are_collected_with_their_crate(self):
        def artifact(test, exe):
            return json.dumps({"reason": "compiler-artifact", "manifest_path": str(ROOT / "crates/loomward-learn/Cargo.toml"),
                               "target": {"name": "t"}, "profile": {"test": test}, "executable": exe})
        lines = [artifact(True, "a.exe"), artifact(False, "b.exe"), artifact(True, None), "noise", '{"reason":"build-finished"}']
        self.assertEqual([p[:3] for p in rust_tests.programs(lines)], [("loomward-learn", "t", "a.exe")])

    def run_tests(self, args, results):
        """(exit code, the (crate, tests) runs in order, output) with one fake test program per crate."""
        runs = []

        def fake(program, env, tests=()):
            runs.append((program[0], tests))
            result = results.get(program[0], (0, "test result: ok. 3 passed; 0 failed"))
            code, text = result.pop(0) if isinstance(result, list) else result
            return program[0], program[1], code, 0.1, text

        out = io.StringIO()
        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(rust_tests, "run_program", fake), \
                mock.patch.object(rust_tests, "TIMES", Path(tmp) / "t.json"), \
                mock.patch.object(rust_tests.subprocess, "run", return_value=mock.Mock(returncode=0, stdout="")), \
                mock.patch.object(rust_tests, "programs", return_value=[(c, "t", f"{c}.exe", ROOT) for c in ("a", "b", "c")]), \
                contextlib.redirect_stdout(out):
            crates, first = rust_tests.parse(args)
            return rust_tests.main(crates, workers=1, first=first), runs, out.getvalue()

    def test_the_changed_crate_runs_first_and_its_failure_ends_the_run(self):
        self.assertEqual(self.run_tests(["--first=c", "a", "c"], {})[:2], (0, [("c", ()), ("a", ())]))
        code, runs, out = self.run_tests(["--first=c", "a", "c"], {"c": (101, "test result: FAILED. 2 passed; 1 failed")})
        self.assertEqual((code, runs), (1, [("c", ())]))
        self.assertIn("STOP: 1 test programs", out)

    @staticmethod
    def failure(**panics):
        """A test program's output with these failed tests and their panic messages."""
        return (101, "running 9 tests\n" + "".join(f"test tests::{n} ... FAILED\n" for n in panics) + "\nfailures:\n\n"
                + "".join(f"---- tests::{n} stdout ----\nthread panicked at x.rs:1:\n{m}\n\n" for n, m in panics.items())
                + "\nfailures:\n" + "".join(f"    tests::{n}\n" for n in panics)
                + f"\ntest result: FAILED. 7 passed; {len(panics)} failed; 0 ignored\n")

    def test_only_a_time_limit_failure_is_repeated_and_the_result_says_so(self):
        late = "ErrorBody { code: DeadlineExceeded, message: x }"
        alone = (0, "test result: ok. 1 passed; 0 failed")
        code, runs, out = self.run_tests(["a", "b"], {"b": [self.failure(slow=late), alone]})
        self.assertEqual((code, runs), (0, [("a", ()), ("b", ()), ("b", ("--exact", "tests::slow"))]))
        self.assertIn("BUSY PC: b t ran out of time, then passed alone", out)
        for again in (self.failure(slow=late), (0, "test result: ok. 0 passed; 0 failed")):  # fails again, or did not run
            self.assertEqual(self.run_tests(["b"], {"b": [self.failure(slow=late), again]})[0], 1)
        for first in (self.failure(slow="left: 1"), self.failure(slow=late, wrong="left: 1"), self.failure(copy_slow=late),
                      self.failure(forget_slow=late), (101, "test tests::slow ... FAILED\nstack overflow")):
            code, runs, _ = self.run_tests(["b"], {"b": [first]})
            self.assertEqual((code, len(runs)), (1, 1), first)

    def test_crates_that_move_or_delete_files_are_never_repeated(self):
        text = self.failure(slow="code: DeadlineExceeded")[1]
        self.assertEqual(rust_tests.timed_out("loomward-service", text), ["tests::slow"])
        for crate in ("loomward-windows", "loomward-operations", "loomward-backup", "loomward-shell", "loomward-lab"):
            self.assertEqual(rust_tests.timed_out(crate, text), [])
        for name in ("diagnostics_tests::slow", "tests::cancel_writes_nothing_and_a_retried_save_never_writes_twice"):
            self.assertEqual(rust_tests.timed_out("loomward-service", text.replace("tests::slow", name)), [], name)

    def test_only_a_tests_own_stopwatch_counts_as_slow(self):
        source = {
            "one": ['assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());'],
            "two": ["assert!(", "    started.elapsed() < std::time::Duration::from_millis(250),", ");"],
            "wait": ['assert!(t.elapsed() < Duration::from_secs(5), "streams leaked");'],
            "and": ["assert!(t.elapsed() < LIMIT && done);"],
            "other": ["assert!(done);", "assert!(t.elapsed() < Duration::from_secs(5));"],
            "eq": ["assert_eq!(kind, Timeout);"]}
        with tempfile.TemporaryDirectory() as root, mock.patch.object(rust_tests, "ROOT", Path(root)):
            for name, lines in source.items():
                (Path(root) / f"{name}.rs").write_text("\n".join(["// first", *lines]), encoding="utf-8")
            def slow(name, times=1):
                return rust_tests.only_slow(f"thread 'x' (7) panicked at {name}.rs:2:9:\n5.2s\n" * times)
            self.assertEqual([n for n in [*source, "missing"] if slow(n)], ["one", "two"])
            self.assertFalse(slow("one", 2))  # a second panic is something else
            text = self.failure(slow="thread 'x' (7) panicked at one.rs:2:9:\n5.2s")[1]
            self.assertEqual(rust_tests.timed_out("loomward-ask", text), ["tests::slow"])
            self.assertEqual(rust_tests.timed_out("loomward-windows", text), [])

    def test_a_late_changed_crate_that_passes_alone_lets_the_others_run(self):
        late = self.failure(slow="code: DeadlineExceeded")
        code, runs, _ = self.run_tests(["--first=b", "a", "b"], {"b": [late, (0, "test result: ok. 1 passed; 0 failed")]})
        self.assertEqual((code, [r[0] for r in runs]), (0, ["b", "b", "a"]))

    def test_named_tests_must_all_run(self):
        def ran(*names):
            return 0, "".join(f"test m::{n} ... ok\n" for n in names) + f"test result: ok. {len(names)} passed; 0 failed"
        self.assertEqual(self.run_tests(["a", "b:x,y"], {"b": ran("x", "y")})[:2], (0, [("a", ()), ("b", ("x", "y"))]))
        for other in (ran("x"), ran("x", "xy"), ran()):  # a name is also a filter: `x` runs `xy` too
            self.assertEqual(self.run_tests(["b:x,y"], {"b": other})[0], 1)

    def test_a_named_test_that_passes_alone_counts_as_run(self):
        late = self.failure(slow="code: DeadlineExceeded")
        alone = (0, "test tests::slow ... ok\ntest result: ok. 1 passed; 0 failed")
        self.assertEqual(self.run_tests(["b:slow"], {"b": [late, alone]})[0], 0)

    def test_no_result_line_or_an_unknown_crate_fails(self):
        self.assertEqual(self.run_tests([], {"b": (0, "")})[0], 1)
        self.assertEqual(self.run_tests(["nope"], {})[0], 1)

    def test_every_crate_directory_is_named_after_its_crate(self):
        for manifest in (ROOT / "crates").glob("*/Cargo.toml"):  # the runner names a crate by its directory
            self.assertIn(f'name = "{manifest.parent.name}"', manifest.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
