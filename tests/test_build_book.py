"""Reading-copy labels derive from the actual checkout, not historical counts (#429)."""
import contextlib
import importlib.util
import io
import json
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

_spec = importlib.util.spec_from_file_location("build_book", Path(__file__).resolve().parents[1] / "scripts/build_book.py")
book = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(book)


class BuildBookInventory(unittest.TestCase):
    def fixture(self, root, count=2):
        for name, content in {
            "docs/00-first.md": "# First\nHistorical chapter.\n",
            "docs/23-later.md": "# Later\nLater evidence.\n",
            "docs/EXPANSION-SOURCES.md": "# Sources\n",
            "backlog/INDEX.md": "# Backlog\n",
            "handoff/LOCAL-AGENT-PROMPT.md": "# Historical prompt\n",
            "backlog/issues.json": json.dumps([{"id": f"LW-{n:03}"} for n in range(1, count + 1)]),
        }.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content, encoding="utf-8")

    def build(self, root, html=False):
        args = ["build_book.py", "--markdown", str(root / "output/book.md")]
        if html:
            args += ["--html", str(root / "output/book.html")]
        with patch.object(book, "ROOT", root), patch("sys.argv", args), contextlib.redirect_stdout(io.StringIO()):
            book.main()
        return (root / "output/book.md").read_text(encoding="utf-8")

    def test_markdown_count_tracks_manifest_changes(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for count in (2, 3):
                self.fixture(root, count)
                text = self.build(root)
                self.assertIn(f"{count}-task implementation backlog", text)
                self.assertIn(f"{count}-item backlog index", text)
                self.assertIn("2 numbered chapters", text)
                self.assertNotIn("100-task", text)
                self.assertNotIn("**Current evidence:** 184", text)

    def test_missing_manifest_does_not_create_an_invented_reading_copy(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            (root / "backlog/issues.json").unlink()
            with self.assertRaises(FileNotFoundError):
                self.build(root)
            self.assertFalse((root / "output/book.md").exists())

    def test_invalid_or_duplicate_inventory_is_refused_before_output(self):
        for inventory in ({}, [None], [{"id": "LW-001"}, {"id": "LW-001"}], [{"title": "missing ID"}]):
            with self.subTest(inventory=inventory), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                self.fixture(root)
                (root / "backlog/issues.json").write_text(json.dumps(inventory), encoding="utf-8")
                with self.assertRaises(ValueError):
                    self.build(root)
                self.assertFalse((root / "output/book.md").exists())

    def test_markdown_writes_sections_without_materializing_the_whole_book(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            body = ("Evidence café: λ.\n" * 4096)
            paths = [root / "docs" / f"{i:02}-large.md" for i in (24, 25, 26)]
            for i, path in enumerate(paths):
                path.write_text(f"# Section {i}\n{body}", encoding="utf-8")
            output = root / "output/book.md"
            writes = []
            original = Path.open

            class Writer:
                def __init__(self, wrapped):
                    self.wrapped = wrapped
                def __enter__(self):
                    self.wrapped.__enter__()
                    return self
                def __exit__(self, *args):
                    return self.wrapped.__exit__(*args)
                def write(self, text):
                    writes.append(len(text))
                    return self.wrapped.write(text)

            def open_path(path, *args, **kwargs):
                handle = original(path, *args, **kwargs)
                mode = kwargs.get("mode", args[0] if args else "r")
                return Writer(handle) if path == output and mode == "w" else handle

            with patch.object(Path, "open", open_path):
                text = self.build(root)
            self.assertEqual(sum(writes), len(text))
            self.assertLessEqual(max(writes), len(body) + 200)
            self.assertEqual(text.count(body), 3)
            for i, chapter in enumerate(paths):
                self.assertIn(f'Source: `docs/{chapter.name}`\n\n# Section {i}\n{body}\n', text)
            self.assertLess(text.index("Source: `docs/24-large.md`"), text.index("Source: `docs/26-large.md`"))

    def test_markdown_only_does_not_retain_every_chapter_body(self):
        # A generous structural bound, not a time/RSS requirement. Measure only
        # inside the builder, after fixture creation and before reading output.
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            chunk = "synthetic text\n" * 12_000
            for number in range(30, 90):
                (root / f"docs/{number}-sample.md").write_text(f"# Chapter {number}\n" + chunk)
            path = root / "reading-copy.md"
            # Isolate allocation tracking from the test runner (which may already
            # have its own tracemalloc session).
            probe = """import sys, tracemalloc
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import build_book
build_book.ROOT = Path(sys.argv[2])
sys.argv = ["book", "--markdown", sys.argv[3]]
tracemalloc.stop()
tracemalloc.start()
build_book.main()
print(tracemalloc.get_traced_memory()[1])
"""
            run = subprocess.run(
                [sys.executable, "-c", probe, str(Path(book.__file__).parent), str(root), str(path)],
                check=True, capture_output=True, text=True,
            )
            peak = int(run.stdout.splitlines()[-1])
            self.assertGreater(path.stat().st_size, 10_000_000)
            self.assertLess(peak, path.stat().st_size // 2)

    def test_spilled_bytes_match_direct_utf8_with_platform_newlines(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            text = "café λ 雲\n" * 160_000
            rows = [("one", "α & β", text, "docs/unicode.md"), ("two", "No trailing newline", "tail", "b")]
            direct, spilled = root / "direct", root / "spilled"
            with patch.object(book.tempfile, "TemporaryFile", side_effect=AssertionError("unexpected spill")):
                book.write_markdown(direct, "intro\n", rows, keep_bodies=True)
                book.write_markdown(root / "small", "", [rows[-1]], keep_bodies=False)
            book.write_markdown(spilled, "intro\n", rows, keep_bodies=False)
            self.assertEqual(direct.read_bytes(), spilled.read_bytes())
            self.assertIn(text, spilled.read_text(encoding="utf-8"))

    def test_bad_last_input_cannot_replace_an_existing_markdown_after_spilling(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            (root / "docs/42-large.md").write_text("# Large\n" + "line\n" * 300_000)
            (root / "handoff/LOCAL-AGENT-PROMPT.md").write_bytes(b"invalid UTF-8 \xff")
            out = root / "output/book.md"
            out.parent.mkdir()
            out.write_bytes(b"keep existing output")
            with self.assertRaises(UnicodeDecodeError):
                self.build(root)
            self.assertEqual(out.read_bytes(), b"keep existing output")

    def test_missing_source_does_not_replace_an_existing_book(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            output = root / "output/book.md"
            output.parent.mkdir()
            output.write_text("Earlier complete result", encoding="utf-8")
            (root / "handoff/LOCAL-AGENT-PROMPT.md").unlink()
            with self.assertRaises(FileNotFoundError):
                self.build(root)
            self.assertEqual(output.read_text(encoding="utf-8"), "Earlier complete result")


    def test_spilled_book_reads_every_input_once(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root)
            chapter = root / "docs/42-large.md"
            # Include mixed line endings and non-ASCII content, falling back to
            # the filename when there is no level-one heading.
            chapter.write_bytes(("Plain café λ 雲\r\nAnother line\rThird line\n" * 36_000).encode("utf-8"))
            inputs = [root / "backlog/issues.json", *sorted((root / "docs").glob("[0-9][0-9]-*.md")),
                      root / "docs/EXPANSION-SOURCES.md", root / "backlog/INDEX.md",
                      root / "handoff/LOCAL-AGENT-PROMPT.md"]
            reads = []
            original = Path.read_text

            def read_once(path, *args, **kwargs):
                if path in inputs:
                    self.assertNotIn(path, reads)
                    reads.append(path)
                return original(path, *args, **kwargs)

            with patch.object(Path, "read_text", read_once), patch.object(
                book.tempfile, "TemporaryFile", wraps=book.tempfile.TemporaryFile
            ) as spill:
                text = self.build(root)
                self.assertEqual(spill.call_count, 1)
            self.assertEqual(reads, inputs)
            self.assertIn("- [42-large](#chapter-42)", text)
            self.assertIn("Plain café λ 雲\nAnother line\nThird line\n", text)

    def test_exact_spool_threshold_keeps_small_build_direct(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            threshold_text = "x" * (1 << 20)
            rows = [("one", "A", threshold_text, "docs/one.md")]
            direct = root / "direct.md"
            with patch.object(book.tempfile, "TemporaryFile", side_effect=AssertionError("unexpected spill")):
                book.write_markdown(direct, "", rows, keep_bodies=False)
            larger = [*rows, ("two", "B", "é", "docs/two.md")]
            with patch.object(book.tempfile, "TemporaryFile", wraps=book.tempfile.TemporaryFile) as spill:
                book.write_markdown(root / "spilled.md", "", larger, keep_bodies=False)
                self.assertEqual(spill.call_count, 1)
            book.write_markdown(root / "unbounded.md", "", larger, keep_bodies=True)
            self.assertEqual((root / "spilled.md").read_bytes(), (root / "unbounded.md").read_bytes())

    @unittest.skipUnless(importlib.util.find_spec("mistune"), "optional HTML renderer mistune is not installed")
    def test_html_cover_and_navigation_use_the_same_inventory(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.fixture(root, 3)
            self.build(root, html=True)
            text = (root / "output/book.html").read_text(encoding="utf-8")
            self.assertIn("<strong>3</strong><span>dependency-linked local tasks", text)
            self.assertIn("3-task implementation backlog", text)
            self.assertIn("<strong>2</strong><span>architecture &amp; research chapters", text)
            self.assertNotIn("<strong>100</strong>", text)
            self.assertNotIn("passing Python reference tests", text)


if __name__ == "__main__":
    unittest.main()
