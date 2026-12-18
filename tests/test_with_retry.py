"""The nightly's release helpers (RELEASE_HELPERS in .github/workflows/nightly.yml), run against a fake `gh`."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASH = shutil.which("bash")
OLD, NEW = "o" * 40, "n" * 40

# A fake gh holding one release and its tag in files under $STATE. KEEP_TAG=1: `release delete --cleanup-tag`
# leaves the tag behind. FAIL_CREATES=N: the first N creates fail after leaving a partial release.
FAKE_GH = r"""#!/usr/bin/env bash
echo "$*" >> "$STATE/log"
case "$1 $2" in
  "release delete")
    [ -f "$STATE/release" ] || exit 1
    rm -f "$STATE/release"; [ -n "$KEEP_TAG" ] || rm -f "$STATE/tag"; exit 0 ;;
  "release create")
    [ -f "$STATE/release" ] && exit 1
    target=""; while [ $# -gt 0 ]; do [ "$1" = "--target" ] && target=$2; shift; done
    touch "$STATE/release" "$STATE/created"; [ -f "$STATE/tag" ] || echo "$target" > "$STATE/tag"
    n=$(( $(cat "$STATE/creates" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STATE/creates"
    [ "$n" -gt "${FAIL_CREATES:-0}" ] ;;
  "api -X") [ -n "$STUCK_TAG" ] || rm -f "$STATE/tag" ;;
  api\ repos/*)
    [ -n "$LOOKUP_DOWN" ] && [ ! -f "$STATE/created" ] && { echo "HTTP 502: Bad Gateway" >&2; exit 1; }
    [ -f "$STATE/tag" ] || { echo "HTTP 404: Not Found" >&2; exit 1; }
    cat "$STATE/tag" ;;
  *) exit 2 ;;
esac
"""


def bash_path(path: Path) -> str:
    """A path bash can put on PATH: Git Bash spells C:/x as /c/x (a drive colon would split PATH)."""
    posix = path.as_posix()
    return f"/{posix[0].lower()}{posix[2:]}" if len(posix) > 1 and posix[1] == ":" else posix


def helpers() -> str:
    """The RELEASE_HELPERS block scalar, dedented."""
    lines = (ROOT / ".github" / "workflows" / "nightly.yml").read_text(encoding="utf-8").splitlines()
    start = next(i for i, line in enumerate(lines) if line.strip() == "RELEASE_HELPERS: |") + 1
    body = []
    for line in lines[start:]:
        if line.strip() and not line.startswith(" " * 8):
            break
        body.append(line[8:])
    return "\n".join(body) + "\n"


@unittest.skipUnless(BASH, "bash is not installed")
class ReleaseHelpers(unittest.TestCase):
    def run_bash(self, script, env=None, setup=""):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            (state / "bin").mkdir()
            gh = state / "bin" / "gh"
            gh.write_bytes(FAKE_GH.encode())
            gh.chmod(0o755)
            prelude = f'export PATH="{bash_path(state / "bin")}:$PATH" STATE="{bash_path(state)}" R=example/repo\n'
            for key, value in (env or {}).items():
                prelude += f"export {key}={value}\n"
            result = subprocess.run([BASH, "-c", prelude + setup + helpers() + script], capture_output=True, text=True)
            read = lambda name: (state / name).read_text().strip() if (state / name).exists() else None
            return result, read("tag"), read("log") or ""

    def test_a_transient_failure_is_retried_and_succeeds(self):
        result, _, _ = self.run_bash(
            'step() { n=$(( $(cat "$STATE/count" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STATE/count"; [ "$n" -gt 2 ]; }\n'
            'with_retry 3 0 step && echo "tries=$(cat "$STATE/count")"\n')
        self.assertEqual(result.returncode, 0)
        self.assertIn("tries=3", result.stdout)
        self.assertEqual(result.stdout.count("::warning::step failed"), 2)

    def test_a_lasting_failure_stops_after_the_attempts_with_an_error(self):
        result, _, _ = self.run_bash('step() { echo try; return 7; }\nwith_retry 3 0 step\n')
        self.assertEqual(result.returncode, 7)  # the step's own status
        self.assertEqual(result.stdout.count("try\n"), 3)
        self.assertIn("::error::step failed 3 time(s), last status 7", result.stdout)

    def test_success_runs_once(self):
        result, _, _ = self.run_bash('step() { echo try; }\nwith_retry 3 0 step\n')
        self.assertEqual((result.returncode, result.stdout), (0, "try\n"))

    def test_swap_moves_the_tag_even_when_cleanup_leaves_it(self):
        # The old release's tag survives --cleanup-tag; create would reuse it and publish on the old commit.
        result, tag, _ = self.run_bash(f"with_retry 3 0 swap_release nightly {NEW} assets/x --prerelease\n",
                                       {"KEEP_TAG": "1"}, f'touch "$STATE/release"; echo {OLD} > "$STATE/tag"\n')
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(tag, NEW)

    def test_a_partial_release_is_deleted_before_the_retry_creates_it(self):
        result, tag, log = self.run_bash(f"with_retry 3 0 swap_release nightly {NEW} assets/x\n", {"FAIL_CREATES": "1"})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(tag, NEW)
        calls = [line.split(" ")[:2] for line in log.splitlines()]
        creates = [i for i, c in enumerate(calls) if c == ["release", "create"]]
        self.assertEqual(len(creates), 2)
        self.assertIn(["release", "delete"], calls[creates[0] + 1:creates[1]])

    def test_a_tag_on_the_wrong_commit_fails_the_swap(self):
        # The tag cannot be removed, so it stays on OLD: nothing is published and the swap fails.
        result, tag, log = self.run_bash(f"with_retry 2 0 swap_release nightly {NEW} assets/x\n",
                                       {"KEEP_TAG": "1", "STUCK_TAG": "1"},
                                       f'touch "$STATE/release"; echo {OLD} > "$STATE/tag"\n')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(tag, OLD)
        self.assertIn("::warning::nightly still exists after its deletion", result.stdout)
        self.assertNotIn("release create", log)

    def test_an_unconfirmed_absence_publishes_nothing(self):
        # The tag survives and the lookup fails with a 502: unknown is not absent, so nothing is created.
        result, tag, log = self.run_bash(f"with_retry 2 0 swap_release nightly {NEW} assets/x\n",
                                         {"KEEP_TAG": "1", "STUCK_TAG": "1", "LOOKUP_DOWN": "1"},
                                         f'touch "$STATE/release"; echo {OLD} > "$STATE/tag"\n')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(tag, OLD)
        self.assertIn("::warning::cannot confirm nightly is gone", result.stdout)
        self.assertNotIn("release create", log)


if __name__ == "__main__":
    unittest.main()
