"""scripts/with_retry.sh: the nightly's retry around a delete-then-create release step."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASH = shutil.which("bash")


@unittest.skipUnless(BASH, "bash is not installed")
class WithRetry(unittest.TestCase):
    def run_step(self, failures, attempts=3):
        """Source the helper and retry a step that fails `failures` times; return (status, tries, output)."""
        with tempfile.TemporaryDirectory() as tmp:
            count = Path(tmp, "count")
            script = (
                f'source "{(ROOT / "scripts" / "with_retry.sh").as_posix()}"\n'
                f'step() {{ n=$(( $(cat "{count.as_posix()}" 2>/dev/null || echo 0) + 1 ))\n'
                f'  echo "$n" > "{count.as_posix()}"; [ "$n" -gt {failures} ]; }}\n'
                f"with_retry {attempts} 0 step\n"
            )
            result = subprocess.run([BASH, "-e", "-c", script], capture_output=True, text=True)
            return result.returncode, int(count.read_text().strip()), result.stdout

    def test_a_transient_failure_is_retried_and_succeeds(self):
        status, tries, output = self.run_step(failures=2)
        self.assertEqual((status, tries), (0, 3))
        self.assertEqual(output.count("::warning::step failed"), 2)

    def test_a_lasting_failure_stops_after_the_attempts_with_an_error(self):
        status, tries, output = self.run_step(failures=9)
        self.assertNotEqual(status, 0)
        self.assertEqual(tries, 3)
        self.assertIn("::error::step failed 3 time(s)", output)

    def test_success_runs_once(self):
        self.assertEqual(self.run_step(failures=0)[:2], (0, 1))


if __name__ == "__main__":
    unittest.main()
