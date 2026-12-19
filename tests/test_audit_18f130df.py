import contextlib
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "experiments" / "teacher_spike"))
import spike


class NonObjectEventTest(unittest.TestCase):
    def test_non_object_event_marked_invalid_not_crash(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            done = subprocess.CompletedProcess([], 0, '[1]\n', '')
            with mock.patch.object(spike.subprocess, 'run', return_value=done), \
                    contextlib.redirect_stdout(io.StringIO()):
                receipt = spike.run(Path('codex.exe'), tmp, tmp, 't', 'prompt')
            self.assertEqual(receipt['error_count'], 1)
            self.assertFalse(receipt['turn_completed'])

    def test_null_item_is_an_empty_item(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            done = subprocess.CompletedProcess([], 0, '{"type": "item.completed", "item": null}\n', '')
            with mock.patch.object(spike.subprocess, 'run', return_value=done), \
                    contextlib.redirect_stdout(io.StringIO()):
                receipt = spike.run(Path('codex.exe'), tmp, tmp, 't', 'prompt')
            self.assertEqual(receipt['tool_count'], 0)
            self.assertEqual(receipt['error_count'], 0)


if __name__ == '__main__':
    unittest.main()
