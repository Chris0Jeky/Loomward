"""scripts/ci_prune.py: the CI cache keeps dependencies and drops everything built from this workspace."""

import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import ci_prune  # noqa: E402

METADATA = {"packages": [{"targets": [{"name": "loomward_core"}, {"name": "loomward-serve"}, {"name": "crash_sweep"}]}]}


class Prune(unittest.TestCase):
    def test_only_dependency_outputs_survive(self):
        ours = ["debug/loomward-serve.exe", "debug/deps/libloomward_core-1a2b.rlib", "debug/deps/loomward_serve-1a2b.exe",
                "debug/deps/crash_sweep-1a2b.pdb", "debug/deps/loomward_core-1a2b.d", "debug/.fingerprint/loomward-core-1/lib",
                "debug/build/loomward-core-1/out", "debug/incremental/x/y", "test-roots/r/f"]
        theirs = ["debug/deps/librusqlite-9f.rlib", "debug/deps/serde_json-9f.d", "debug/build/libsqlite3-sys-1/out/sqlite3.lib",
                  "debug/.fingerprint/rusqlite-9f/lib", "CACHEDIR.TAG"]
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp)
            for name in ours + theirs:
                (target / name).parent.mkdir(parents=True, exist_ok=True)
                (target / name).write_text("x")
            ci_prune.prune(target, ci_prune.workspace_names(METADATA))
            left = sorted(p.relative_to(target).as_posix() for p in target.rglob("*") if p.is_file())
        self.assertEqual(left, sorted(theirs))


if __name__ == "__main__":
    unittest.main()
