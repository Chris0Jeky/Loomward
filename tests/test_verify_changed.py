"""Pure tests for `scripts/verify.py --changed` scope selection (#1016): no git, no cargo run."""
import contextlib
import importlib.util
import io
import json
import os
import random
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from subprocess import CompletedProcess
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
_spec = importlib.util.spec_from_file_location("verify", ROOT / "scripts" / "verify.py")
verify = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(verify)

WS = "/ws"


def pkg(name, *deps, dev=()):
    """A `cargo metadata --no-deps` package: path deps to workspace crates and one registry dep."""
    entries = [{"name": d, "path": f"{WS}/crates/{d}", "kind": None} for d in deps]
    entries += [{"name": d, "path": f"{WS}/crates/{d}", "kind": "dev"} for d in dev]
    entries.append({"name": "serde", "path": None, "kind": None})
    return {"name": name, "manifest_path": f"{WS}/crates/{name}/Cargo.toml", "dependencies": entries}


# protocol <- core <- engine <- service; windows <- engine (dev); learn and core-extra stand alone.
PACKAGES = [
    pkg("proto"), pkg("core", "proto"), pkg("engine", "core", dev=("windows",)), pkg("windows"),
    pkg("service", "engine"), pkg("learn"), pkg("core-extra"),
]


def select(changed, reads=None):
    return verify.select_scope(changed, PACKAGES, WS, reads or {})


class MappingTests(unittest.TestCase):
    def test_file_maps_to_its_crate_and_dependents_only(self):
        scope = select(["crates/engine/src/lib.rs"])
        self.assertEqual(scope.crates, ("engine", "service"))
        self.assertFalse(scope.full)
        self.assertFalse(scope.python)

    def test_a_leaf_dependency_pulls_in_the_whole_chain(self):
        self.assertEqual(select(["crates/proto/src/a.rs"]).crates, ("core", "engine", "proto", "service"))

    def test_a_dev_dependency_selects_its_declarer_but_not_the_declarers_dependents(self):
        self.assertEqual(select(["crates/windows/src/a.rs"]).crates, ("engine", "windows"))

    def test_a_dev_dependency_is_followed_from_any_affected_crate(self):
        packages = [pkg("leaf"), pkg("mid", "leaf"), pkg("user", dev=("mid",)), pkg("above", "user")]
        self.assertEqual(verify.select_scope(["crates/leaf/src/a.rs"], packages, WS, {}).crates, ("leaf", "mid", "user"))

    def test_longest_directory_wins_so_core_extra_is_not_core(self):
        self.assertEqual(select(["crates/core-extra/src/a.rs"]).crates, ("core-extra",))

    def test_registry_dependency_names_never_become_members(self):
        self.assertNotIn("serde", select(["crates/learn/src/a.rs"]).crates)

    def test_windows_separators_are_normalised(self):
        self.assertEqual(select(["crates\\learn\\src\\a.rs"]).crates, ("learn",))

    def test_nothing_changed_selects_nothing(self):
        scope = select([])
        self.assertEqual((scope.full, scope.crates, scope.python), (False, (), ()))


class FallbackTests(unittest.TestCase):
    TRIGGERS = [
        "Cargo.toml", "Cargo.lock", "contracts/v3/examples/a.json", "fixtures/x.json", ".cargo/config.toml",
        "rust-toolchain.toml", "rust-toolchain", "schemas/a.json", "rustfmt.toml", "clippy.toml",
        "crates/stray/file.rs", "unknown-top/dir/file.txt",
    ]

    def test_every_fallback_trigger_selects_the_full_workspace(self):
        for path in self.TRIGGERS:
            with self.subTest(path=path):
                scope = select([path, "crates/learn/src/a.rs"])
                self.assertTrue(scope.full)
                self.assertEqual(set(scope.crates), {p["name"] for p in PACKAGES})
                self.assertIn(path, " ".join(scope.reasons))

    def test_crate_manifest_is_not_a_fallback_but_a_crate_change(self):
        scope = select(["crates/learn/Cargo.toml"])
        self.assertEqual((scope.full, scope.crates), (False, ("learn",)))

    def test_inert_paths_nobody_reads_run_no_crate(self):
        for path in ["docs/01-x.md", "README.md", "app/src/a.ts", "backlog/issues.json", ".github/workflows/ci.yml", "LICENSE"]:
            with self.subTest(path=path):
                scope = select([path])
                self.assertEqual((scope.full, scope.crates), (False, ()))


class RootFileTests(unittest.TestCase):
    def test_an_unlisted_root_file_selects_everything(self):
        for path in [".gitattributes", ".editorconfig", "deny.toml", "build.rs"]:  # .gitattributes sets the bytes tests embed
            with self.subTest(path=path):
                self.assertTrue(select([path]).full)

    def test_the_gate_on_personal_copies_is_where_the_effect_list_expects_it(self):
        self.assertIn("copy_effect_gated", (ROOT / "crates/loomward-service/src/lib.rs").read_text(encoding="utf-8"))


class EffectTests(unittest.TestCase):
    """Code that can move or delete the user's files always gets every crate."""

    def test_effect_paths_and_effect_calls_count(self):
        for path, text in [
            ("crates/loomward-operations/src/state.rs", ""), ("crates/loomward-windows/Cargo.toml", ""),
            ("crates/loomward-service/src/copy/worker.rs", ""), ("crates/loomward-service/Cargo.toml", ""),
            ("crates/loomward-service/src/lib.rs", "fn copy_effect_gated() {}"), ("crates/loomward-new/src/a.rs", "std::fs::remove_file(p)?"),
            ("crates/loomward-new/src/a.rs", "SetFileInformationByHandle(h)"), ("crates/loomward-new/src/gone.rs", None),
        ]:
            with self.subTest(path=path):
                self.assertTrue(verify.effect_path(path, text))

    def test_plain_code_tests_and_docs_do_not_count(self):
        for path, text in [
            ("crates/loomward-learn/src/a.rs", "let x = 1;"), ("crates/loomward-learn/tests/a.rs", "fs::remove_file(p)"),
            ("crates/loomward-learn/src/a_tests.rs", None), ("docs/a.md", None), ("app/src/a.ts", "remove_file"),
        ]:
            with self.subTest(path=path):
                self.assertFalse(verify.effect_path(path, text))

    def test_an_effect_selects_the_full_workspace(self):
        path = "crates/learn/src/a.rs"
        self.assertTrue(verify.select_scope([path], PACKAGES, WS, {}, {path}).full)

    def test_every_effect_path_exists(self):
        for prefix in verify.EFFECT_PATHS:  # a renamed module must not silently leave the list
            with self.subTest(prefix=prefix):
                self.assertTrue(list((ROOT / prefix).parent.glob(Path(prefix).name + "*")))


class ReaderTests(unittest.TestCase):
    def test_a_doc_named_by_a_crate_selects_that_crate_and_its_dependents(self):
        reads = {"engine": ({"docs/47-copy-and-verify.md"}, False, False)}
        scope = select(["docs/47-copy-and-verify.md"], reads)
        self.assertEqual((scope.full, scope.crates), (False, ("engine",)))  # a reader, not its dependents

    def test_cross_crate_include_str_selects_the_reader(self):
        reads = {"engine": ({scan_ref("../../windows/src/recycle_bin.rs")}, False, False)}
        scope = select(["crates/windows/src/recycle_bin.rs"], reads)
        self.assertEqual(scope.crates, ("engine", "windows"))

    def test_a_directory_literal_covers_files_under_it(self):
        reads = {"learn": ({"docs/examples/"}, False, False)}
        self.assertEqual(select(["docs/examples/a.json"], reads).crates, ("learn",))

    def test_python_source_change_selects_crates_that_shell_out_to_python(self):
        reads = {"engine": (set(), False, True)}
        scope = select(["python/loomward/planner_v2.py"], reads)
        self.assertEqual(scope.crates, ("engine",))
        self.assertTrue(scope.python)

    def test_reader_index_agrees_with_literal_matcher_at_component_boundaries(self):
        rng=random.Random(3)
        parts=['docs','doc', 'a', 'ab', 'src', 'old.rs', 'b.md','charts','']
        def fragment():return '/'.join(rng.choices(parts,k=rng.randint(1,5)))
        reads={f'crate-{i}':({fragment() for _ in range(100)},False,False) for i in range(9)}
        reads['explicit']=({'docs/a.md','src/setup.rs','docs/','docs////','lib.rs','foo/bar'},False,False)
        index=verify.reader_index(reads)
        paths=['docs/a.md','workspace/src/setup.rs','docs/inside/nested','notdocs/a.md','other/lib.rs','lib.rs','foos/bar','foo/bar/sub','/docs//a.md','docs','']
        paths.extend(fragment() for _ in range(1000))
        for path in paths:
            expected={name for name,data in reads.items() if verify.names(data[0],path)}
            self.assertEqual(verify.indexed_readers(index,path),expected,path)

    def test_large_diff_uses_index_without_losing_readers_or_owner_rules(self):
        reads={"learn":({"docs/examples/"},False,False),"engine":({"src/old.rs"},False,False)}
        paths=("docs/examples/a.md","docs/examples/b.md","crates/windows/src/old.rs","crates/learn/src/lib.rs")
        with mock.patch.object(verify,"reader_index",wraps=verify.reader_index) as build:
            plan=select(paths,reads)
        build.assert_called_once()
        self.assertFalse(plan.full)
        self.assertEqual(plan.crates,("engine","learn","windows"))
        self.assertIn("also read by crate engine"," ".join(plan.reasons))
        self.assertEqual(plan.owners,("learn","windows"))

    def test_tree_scanning_crate_joins_any_rust_change_but_not_a_docs_change(self):
        reads = {"windows": (set(), True, False)}
        self.assertEqual(select(["crates/learn/src/a.rs"], reads).crates, ("learn", "windows"))
        self.assertEqual(select(["native/src/main.rs"], reads).crates, ("windows",))
        self.assertEqual(select(["docs/a.md"], reads).crates, ())


def scan_ref(text):
    return verify.norm_ref(text)


class PythonTriggerTests(unittest.TestCase):
    def test_python_runs_for_each_python_input(self):
        for path in ["python/loomward/a.py", "tests/test_a.py", "fixtures/a.json", "contracts/v3/a.json", "scripts/a.py", "pyproject.toml",
                     ".github/workflows/ci.yml", ".github/actions/x/action.yml", ".github/release/notes.md", "evidence/v3/README.md"]:
            with self.subTest(path=path):
                self.assertTrue(select([path]).python)

    def test_the_reason_lists_the_triggering_files(self):
        self.assertEqual(select([".github/workflows/ci.yml", "crates/learn/src/a.rs"]).python, (".github/workflows/ci.yml",))
        self.assertEqual(len(select(["tests/a.py", "tests/b.py"]).python), 2)

    def test_a_crate_only_change_does_not_run_python(self):
        self.assertFalse(select(["crates/learn/src/a.rs", "Cargo.lock"]).python)


class ScanSourcesTests(unittest.TestCase):
    def test_literals_are_normalised_and_prose_is_dropped(self):
        lits, _, _ = verify.scan_sources(['include_str!("../../../schemas/a-v1.json"); let m = "not a path here.";\nlet x = "/../../contracts/v3/examples";'])
        self.assertIn("schemas/a-v1.json", lits)
        self.assertIn("contracts/v3/examples", lits)
        self.assertNotIn("not a path here.", lits)

    def test_literal_scan_only_normalizes_strings_that_can_change(self):
        text = '\n'.join([
            'let emoji = "words with spaces.json";', 'let a = "name";', 'let b = "x";',
            'let c = "plain.rs";', 'let d = "docs/guide.md";',
            'let e = "../schemas/a-v1.json";', 'let f = "/contracts/v3/a";',
            r'let g = "fixtures\\subdir\\sample.json";',
        ] * 100)
        with mock.patch.object(verify, "norm_ref", wraps=verify.norm_ref) as normalize:
            lits, scans, py = verify.scan_sources([text])
        self.assertEqual(lits, {"plain.rs", "docs/guide.md", "schemas/a-v1.json", "contracts/v3/a",
                                "fixtures//subdir//sample.json"})
        self.assertEqual((scans, py), ((), False))
        self.assertEqual(normalize.call_count, 300)

    def test_literal_fast_path_matches_the_original_filter(self):
        rng = random.Random(6318)
        # All these are invented Rust-like string literals, not paths to be opened.
        for _ in range(300):
            raws = [''.join(rng.choice('ab ./\\_x1') for _ in range(rng.randrange(0, 40))) for _ in range(50)]
            text = '\n'.join(f'let x = "{raw}";' for raw in raws)
            expected = {ref for raw in verify.STRING.findall(text)
                        if len(ref := verify.norm_ref(raw)) > 2 and ' ' not in ref and ('/' in ref or '.' in ref)}
            self.assertEqual(verify.scan_sources([text])[0], expected)

    def test_tree_scan_and_python_shell_out_are_detected(self):
        scan = 'let w = Path::new(env!("CARGO_MANIFEST_DIR")).parent()\n.unwrap()\n.parent()\n.unwrap();\nfor e in std::fs::read_dir(w) {}'
        self.assertTrue(verify.scan_sources([scan])[1])
        self.assertTrue(verify.scan_sources(['std::fs::read_dir(p); let r = base.join("../..");'])[1])
        self.assertFalse(verify.scan_sources(['let r = base.join("../../contracts/v3");'])[1])
        self.assertFalse(verify.scan_sources(['let x = root.join("src"); std::fs::read_dir(x);'])[1])
        self.assertTrue(verify.scan_sources(['Command::new("py").args(["-3"])'])[2])

    def test_a_tree_scan_names_its_test_unless_it_is_shared(self):
        scan = 'let w = base.join("../..");\n    for e in std::fs::read_dir(w) {}\n'
        text = f"mod t {{\n    #[test]\n    fn plain() {{\n    }}\n    #[test]\n    #[cfg(windows)]\n    fn scans() {{\n    {scan}    }}\n}}\n"
        self.assertEqual(verify.scan_sources([text])[1], ("scans",))
        one_line = text.replace("fn plain() {\n    }", "fn plain() {}")  # rustfmt writes an empty function on one line
        self.assertEqual(verify.scan_sources([one_line])[1], ("scans",))
        self.assertIs(verify.scan_sources([f"#[test]\nfn plain() {{}}\nfn helper() {{\n{scan}}}\n"])[1], True)
        self.assertIs(verify.scan_sources([text, f"fn helper() {{\n{scan}}}\n"])[1], True)

    def test_only_the_scanning_tests_join_an_unrelated_change(self):
        reads = {"windows": (set(), ("scans",), False)}
        scope = select(["crates/learn/src/a.rs"], reads)
        self.assertEqual((scope.crates, scope.owners, scope.only), (("learn", "windows"), ("learn",), (("windows", ("scans",)),)))
        self.assertEqual(select(["crates/windows/src/a.rs"], reads).only, ())  # its own change runs all of it
        self.assertEqual(select(["Cargo.lock"], reads).only, ())
        self.assertEqual(select(["crates/learn/src/a.rs"], {"windows": (set(), True, False)}).only, ())

    def test_python_shell_out_is_told_from_other_commands(self):
        self.assertFalse(verify.scan_sources(['Command::new("cargo")'])[2])


class SummaryTests(unittest.TestCase):
    def test_selected_run_says_selection_only_and_never_a_workspace_pass(self):
        text = "\n".join(verify.scope_summary(select(["crates/learn/src/a.rs"]), "origin/main"))
        self.assertIn("selected crates only (learn); hosted CI runs every job the change can affect", text)
        self.assertIn("Python suite: not run (no changed file is a Python input)", text)
        self.assertNotIn("full workspace", text)
        self.assertIn("crates/learn/src/a.rs -> crate learn", text)

    def test_python_run_names_what_triggered_it(self):
        changed = ["tests/a.py", "scripts/b.py", "docs/c.md", "app/d.ts", "evidence/e.md"]
        text = "\n".join(verify.scope_summary(select(changed), "origin/main"))
        self.assertIn("Python suite: ran (Python input changed: tests/a.py, scripts/b.py, docs/c.md, ...)", text)

    def test_fallback_says_full_workspace_and_why(self):
        text = "\n".join(verify.scope_summary(select(["Cargo.lock"]), "origin/main"))
        self.assertIn("SCOPE Rust: full workspace (fallback above)", text)
        self.assertIn("Cargo.lock: shared build or data input", text)
        self.assertNotIn("selected crates only", text)

    def test_native_change_is_reported_as_not_run(self):
        text = "\n".join(verify.scope_summary(select(["native/src/main.rs"]), "origin/main"))
        self.assertIn("native was not run", text)

    def test_unknown_scope_reports_the_full_run(self):
        text = "\n".join(verify.scope_summary(None, "origin/main", "git failed"))
        self.assertIn("full workspace and Python suite", text)
        self.assertIn("git failed", text)


class GatherScopeTests(unittest.TestCase):
    """gather_scope with an injected run(): three git listings, a real-shaped cargo metadata payload, failures."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for name, text in [("a", 'include_str!("../../b/src/old.rs");'), ("b", "")]:
            (self.root / "crates" / name / "src").mkdir(parents=True)
            (self.root / "crates" / name / "src" / "lib.rs").write_text(text, encoding="utf-8")
        self.meta = {"workspace_root": str(self.root), "packages": [
            {"name": "a", "manifest_path": str(self.root / "crates/a/Cargo.toml"), "dependencies": [
                {"name": "serde", "source": "registry+https://x", "kind": None, "path": None},
                {"name": "b", "source": None, "kind": None, "path": str(self.root / "crates/b")}]},
            {"name": "b", "manifest_path": str(self.root / "crates/b/Cargo.toml"), "dependencies": []}]}

    def runner(self, outputs, fail=None):
        calls = []

        def run(cmd, **kwargs):
            calls.append(list(cmd))
            if fail and cmd[0] == fail:
                return CompletedProcess(cmd, 1, stdout=b"", stderr=b"boom")
            for key, text in outputs.items():
                if key in " ".join(cmd):
                    return CompletedProcess(cmd, 0, stdout=text, stderr=b"")
            raise AssertionError(cmd)
        run.calls = calls
        return run

    def outputs(self, committed="", dirty="", untracked=""):
        def listing(value):
            return value.replace("\n","\0").encode()
        return {"...HEAD": listing(committed), "diff --no-renames --name-only -z HEAD": listing(dirty), "ls-files": listing(untracked),
                "cargo metadata": json.dumps(self.meta).encode()}

    def test_union_of_committed_uncommitted_and_untracked_files(self):
        run = self.runner(self.outputs("crates/b/src/lib.rs\n", "docs/x.md\n", "tests/test_new.py\n"))
        scope, why = verify.gather_scope("origin/main", run=run, root=self.root)
        self.assertIsNone(why)
        self.assertEqual(scope.crates, ("a", "b"))  # b owns the file, a depends on b
        self.assertEqual(scope.python, ("docs/x.md", "tests/test_new.py"))
        self.assertTrue(any("origin/main...HEAD" in " ".join(c) for c in run.calls))

    def test_renames_are_listed_as_delete_plus_add_so_the_old_path_is_seen(self):
        run = self.runner(self.outputs("crates/b/src/new.rs\ncrates/b/src/old.rs\n"))
        verify.gather_scope("origin/main", run=run, root=self.root)
        diffs = [c for c in run.calls if c[:2] == ["git", "diff"]]
        self.assertEqual(len(diffs), 2)
        self.assertTrue(all("--no-renames" in c and "-z" in c for c in diffs))

    def test_an_old_path_reader_is_selected_when_the_old_path_is_listed(self):
        # crate a names b's old.rs by include_str!; a rename lists old.rs, so a is selected as reader and dependent
        run = self.runner(self.outputs("crates/b/src/old.rs\n"))
        scope, _ = verify.gather_scope("HEAD~1", run=run, root=self.root)
        self.assertIn("also read by crate a", " ".join(scope.reasons))

    def test_malformed_or_undecodable_git_inventory_fails_closed(self):
        for malformed in [b"docs/no-final-null.md", b"docs/invalid-\xff.md\0", b"docs/embedded\nnewline.md\0", b"docs/ok.md\0\0"]:
            with self.subTest(path=malformed):
                outputs=self.outputs()
                outputs["...HEAD"]=malformed
                scope,why=verify.gather_scope("HEAD",run=self.runner(outputs),root=self.root)
                self.assertIsNone(scope)
                self.assertTrue(why)

    def test_unreadable_source_subtree_and_external_metadata_fail_closed(self):
        blocked=self.root/"crates"/"a"/"src"
        real=os.scandir
        def scandir(path):
            if Path(path)==blocked:raise PermissionError("synthetic inaccessible source")
            return real(path)
        with mock.patch("os.scandir",side_effect=scandir):
            scope,why=verify.gather_scope("HEAD",run=self.runner(self.outputs("docs/a.md\n")),root=self.root)
        self.assertIsNone(scope)
        self.assertIn("synthetic inaccessible source",why)
        self.meta["packages"][0]["manifest_path"]=str(self.root.parent/"outside"/"Cargo.toml")
        scope,why=verify.gather_scope("HEAD",run=self.runner(self.outputs("docs/a.md\n")),root=self.root)
        self.assertIsNone(scope)
        self.assertTrue(why)

    def test_git_failure_returns_no_scope_and_the_reason(self):
        scope, why = verify.gather_scope("nope", run=self.runner(self.outputs(), fail="git"), root=self.root)
        self.assertIsNone(scope)
        self.assertIn("git diff failed: boom", why)

    def test_cargo_metadata_failure_returns_no_scope(self):
        scope, why = verify.gather_scope("origin/main", run=self.runner(self.outputs(), fail="cargo"), root=self.root)
        self.assertIsNone(scope)
        self.assertIn("cargo metadata failed", why)

    def test_unparseable_metadata_returns_no_scope(self):
        outputs = self.outputs()
        outputs["cargo metadata"] = b"not json"
        scope, why = verify.gather_scope("origin/main", run=self.runner(outputs), root=self.root)
        self.assertIsNone(scope)
        self.assertTrue(why)

    @unittest.skipUnless(shutil.which("git"), 'real Git path inventory')
    def test_known_unicode_paths_do_not_escalate_ordinary_docs_to_every_job(self):
        def git(*args):
            subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)
        git("init", "-q")
        git("config", "core.quotePath", "true")
        git("add", ".")
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false", "commit", "-qm", "base")
        paths = ("docs/café guide.md", "docs/修正.md", "docs/über notes.md")
        for path in paths:
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            (self.root / path).write_text("fixture", encoding="utf-8")
        git("add", paths[0])
        git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false", "commit", "-qm", "committed")
        git("add", paths[1])

        def run(cmd, **kwargs):
            if cmd[0] == "git":
                return subprocess.run(cmd, **kwargs)
            self.assertEqual(cmd[0], "cargo")
            payload = json.dumps(self.meta)
            return CompletedProcess(cmd, 0, stdout=payload if kwargs.get("text") else payload.encode(), stderr="" if kwargs.get("text") else b"")

        scope, why = verify.gather_scope("HEAD~1", run=run, root=self.root)
        self.assertIsNone(why)
        self.assertFalse(scope.full, scope.reasons)
        self.assertEqual(set(scope.changed), set(paths))
        self.assertEqual(set(scope.python), set(paths))
        self.assertEqual(scope.crates, ())

    @unittest.skipIf(os.name == "nt", "literal backslash is a POSIX name")
    @unittest.skipUnless(shutil.which("git"), 'real Git path inventory')
    def test_literal_backslash_cannot_masquerade_as_a_known_directory(self):
        subprocess.run(["git", "init", "-q"], cwd=self.root, check=True, capture_output=True)
        subprocess.run(["git", "add", "."], cwd=self.root, check=True, capture_output=True)
        subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgSign=false", "commit", "-qm", "base"], cwd=self.root, check=True, capture_output=True)
        (self.root / "app\\odd.ts").write_text("fixture", encoding="utf-8")

        def run(cmd, **kwargs):
            if cmd[0] == "git":
                return subprocess.run(cmd, **kwargs)
            payload = json.dumps(self.meta)
            return CompletedProcess(cmd, 0, stdout=payload if kwargs.get("text") else payload.encode(), stderr="" if kwargs.get("text") else b"")

        scope, _ = verify.gather_scope("HEAD", run=run, root=self.root)
        self.assertTrue(scope is None or scope.full, "an actual backslash in a Git name is not a Windows path separator")

    def test_excluded_build_trees_are_not_even_visited(self):
        target = self.root / "crates" / "a" / "target"
        (target / "debug" / "build").mkdir(parents=True)
        (target / "debug" / "build" / "generated.rs").write_text('include_str!("../../docs/generated.md");', encoding="utf-8")
        run = self.runner(self.outputs("docs/generated.md\n"))
        with mock.patch("os.scandir", wraps=os.scandir) as observed:
            scope, why = verify.gather_scope("HEAD", run=run, root=self.root)
        self.assertIsNone(why)
        self.assertFalse(scope.full)
        self.assertEqual(scope.crates, (), "generated sources never add readers")
        visited = [Path(call.args[0]) for call in observed.call_args_list]
        self.assertFalse(any(target == path or target in path.parents for path in visited), visited)


class MainWiringTests(unittest.TestCase):
    def run_main(self, scope, argv=("--changed",), why=None):
        calls = []

        def run(command, **kwargs):
            calls.append(list(command))
            return CompletedProcess(command, 0)

        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = verify.main(list(argv), which=lambda n: "/fake/cargo" if n == "cargo" else None, run=run,
                               scope_for=lambda base: (scope, why))
        return code, calls, out.getvalue()

    def test_selected_run_uses_p_flags_skips_python_and_restates_the_scope_last(self):
        code, calls, out = self.run_main(select(["crates/engine/src/a.rs"]))
        self.assertEqual(code, 0)
        flat = [" ".join(c) for c in calls]
        self.assertTrue(any(c.endswith("scripts/rust_tests.py --first=engine engine service") for c in flat), flat)
        self.assertIn("cargo clippy --locked --workspace --all-targets --all-features -- -D warnings", flat)
        self.assertIn("cargo fmt --all -- --check", flat)
        self.assertFalse(any("unittest" in c for c in flat))
        self.assertIn("selected crates only", out.strip().splitlines()[-1])

    def test_fallback_runs_every_crate(self):
        _, calls, _ = self.run_main(select(["Cargo.lock"]))
        self.assertTrue(any(c[1:] == ["scripts/rust_tests.py"] for c in calls), calls)
        self.assertFalse(any("unittest" in " ".join(c) for c in calls))

    def test_python_input_runs_the_python_suite(self):
        _, calls, _ = self.run_main(select(["scripts/a.py"]))
        self.assertTrue(any("unittest" in " ".join(c) for c in calls))
        self.assertFalse(any(c[:2] == ["cargo", "test"] for c in calls))

    def test_unknown_scope_falls_back_to_the_whole_default_run(self):
        _, calls, out = self.run_main(None, why="boom")
        self.assertTrue(any("unittest" in " ".join(c) for c in calls))
        self.assertTrue(any(c[1:] == ["scripts/rust_tests.py"] for c in calls), calls)
        self.assertIn("boom", out)

    def test_without_the_flag_nothing_is_selected(self):
        def never(base):
            raise AssertionError("scope computed without --changed")

        calls = []
        with contextlib.redirect_stdout(io.StringIO()):
            verify.main([], which=lambda n: "/fake/cargo" if n == "cargo" else None,
                        run=lambda c, **k: calls.append(list(c)) or CompletedProcess(c, 0), scope_for=never)
        self.assertEqual(len(calls), 4)


if __name__ == "__main__":
    unittest.main()
