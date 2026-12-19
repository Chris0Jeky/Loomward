"""The "Resolve the version" step of .github/workflows/nightly.yml, run against a temporary repository: which
runs build a nightly and which skip it."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BASH = shutil.which("bash")
GIT = shutil.which("git")
# The `nightly` tag's commit in $STATE/tag; its release exists when $STATE/release does.
FAKE_GH = """#!/usr/bin/env bash
case "$1 $2" in
  "release view") [ -f "$STATE/release" ] ;;
  api\\ repos/*/git/ref/tags/nightly) cat "$STATE/tag" ;;
  *) echo "unexpected gh $*" >&2; exit 2 ;;
esac
"""


def step() -> str:
    """The step's run block, dedented."""
    lines = (ROOT / ".github" / "workflows" / "nightly.yml").read_text(encoding="utf-8").splitlines()
    name = next(i for i, line in enumerate(lines) if line.strip() == "- name: Resolve the version")
    start = next(i for i in range(name, len(lines)) if lines[i].strip() == "run: |") + 1
    body = []
    for line in lines[start:]:
        if line.strip() and not line.startswith(" " * 10):
            break
        body.append(line[10:])
    return "\n".join(body) + "\n"


def posix(path: Path) -> str:
    text = path.as_posix()
    return f"/{text[0].lower()}{text[2:]}" if text[1:2] == ":" else text


@unittest.skipUnless(BASH and GIT, "bash or git is not installed")
class NightlySkip(unittest.TestCase):
    def resolve(self, changed: str, event: str = "workflow_run", release: bool = True) -> str:
        """GITHUB_ENV after a run on a commit that changes `changed`, with `nightly` at its parent."""
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            repo, state = base / "repo", base / "state"
            (repo / "scripts").mkdir(parents=True)
            (repo / "app").mkdir()
            (state / "bin").mkdir(parents=True)
            shutil.copy(ROOT / "scripts" / "release_meta.py", repo / "scripts")
            (repo / "app" / "package.json").write_text('{"version": "0.3.0"}', encoding="utf-8")

            def git(*args: str) -> str:
                return subprocess.run([GIT, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.autocrlf=false",
                                       *args], cwd=repo, check=True, capture_output=True, text=True).stdout.strip()

            git("init", "-q", "-b", "main")
            git("add", "-A")
            git("commit", "-q", "-m", "base")
            (state / "tag").write_text(git("rev-parse", "HEAD"), encoding="utf-8")
            (repo / changed).parent.mkdir(parents=True, exist_ok=True)
            (repo / changed).write_text("x", encoding="utf-8")
            git("add", "-A")
            git("commit", "-q", "-m", "change")
            sha = git("rev-parse", "HEAD")
            git("clone", "-q", "--bare", ".", str(base / "origin.git"))
            git("remote", "add", "origin", str(base / "origin.git"))
            if release:
                (state / "release").touch()
            for name, text in [("gh", FAKE_GH), ("python", f'#!/usr/bin/env bash\nexec "{Path(sys.executable).as_posix()}" "$@"\n')]:
                (state / "bin" / name).write_bytes(text.encode())
                (state / "bin" / name).chmod(0o755)
            env = {"STATE": posix(state), "SHA": sha, "GITHUB_EVENT_NAME": event, "GITHUB_REPOSITORY": "example/repo",
                   "GITHUB_RUN_NUMBER": "7", "GITHUB_ENV": posix(base / "env"), "RUNNER_TEMP": posix(base)}
            prelude = f'export PATH="{posix(state / "bin")}:$PATH"\n' + "".join(f'export {k}="{v}"\n' for k, v in env.items())
            result = subprocess.run([BASH, "-e", "-o", "pipefail", "-c", prelude + step()], cwd=repo, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return (base / "env").read_text(encoding="utf-8")

    def test_a_merge_of_documents_publishes_nothing(self):
        self.assertEqual(self.resolve("docs/a.md"), "SKIP=true\n")

    def test_everything_else_builds(self):
        for changed, event, release in [("crates/a/src/a.rs", "workflow_run", True),  # the app changed
                                        ("docs/a.md", "workflow_dispatch", True),  # asked for by hand
                                        ("docs/a.md", "workflow_run", False)]:  # the channel is down
            with self.subTest(changed=changed, event=event, release=release):
                self.assertRegex(self.resolve(changed, event, release), r"^VERSION=0\.3\.0-nightly\.\d{8}\.7\n$")
