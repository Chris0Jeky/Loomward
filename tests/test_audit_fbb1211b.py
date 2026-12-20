import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'scripts'))
import verify


class TargetAncestorTest(unittest.TestCase):
    def test_reader_crate_found_under_target_ancestor(self):
        with tempfile.TemporaryDirectory() as tmp:
            ws = Path(tmp) / 'target' / 'ws'
            src = ws / 'crates' / 'a' / 'src'
            src.mkdir(parents=True)
            (ws / 'crates' / 'a' / 'Cargo.toml').write_text('[package]\nname="a"\n')
            (src / 'lib.rs').write_text('pub const S: &str = include_str!("../../../docs/spec.md");\n')
            meta = {'workspace_root': str(ws), 'packages': [{'name': 'a', 'manifest_path': str(ws / 'crates' / 'a' / 'Cargo.toml'), 'dependencies': []}]}

            def fake_run(cmd, **kw):
                if cmd[0] == 'cargo':
                    return SimpleNamespace(returncode=0, stdout=json.dumps(meta), stderr='')
                if cmd[:2] == ['git', 'diff'] and cmd[-1].endswith('...HEAD'):
                    return SimpleNamespace(returncode=0, stdout='docs/spec.md\n', stderr='')
                return SimpleNamespace(returncode=0, stdout='', stderr='')

            scope, why = verify.gather_scope('origin/main', run=fake_run, root=ws)
            self.assertIsNone(why)
            self.assertIn('a', scope.crates)


if __name__ == '__main__':
    unittest.main()
