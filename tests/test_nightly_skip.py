"""The "Resolve the version" step of .github/workflows/nightly.yml, run against a temporary repository: which
runs build a nightly and which skip it."""

import shutil
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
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


def git(*args: str, cwd: Path) -> str:
    return subprocess.run([GIT, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "core.autocrlf=false", *args],
                          cwd=cwd, check=True, capture_output=True, text=True).stdout.strip()


@unittest.skipUnless(BASH and GIT, "bash or git is not installed")
class NightlySkip(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        """One history for every case: base, then a document, code, another document, and a shipped file moved to docs."""
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.base = Path(tmp.name)
        cls.repo, cls.bin = cls.base / "repo", cls.base / "bin"
        for folder in ("scripts", "app", "docs", "crates/a/src"):
            (cls.repo / folder).mkdir(parents=True)
        cls.bin.mkdir()
        shutil.copy(ROOT / "scripts" / "release_meta.py", cls.repo / "scripts")
        (cls.repo / "app" / "package.json").write_text('{"version": "0.3.0"}', encoding="utf-8")
        (cls.repo / "app" / "a.ts").write_text("a file that ships\n" * 20, encoding="utf-8")
        git("init", "-q", "--template=", "-b", "main", cwd=cls.repo)
        git("remote", "add", "origin", ".", cwd=cls.repo)
        cls.at = {"base": cls.commit()}
        for name, path in [("document", "docs/a.md"), ("code", "crates/a/src/a.rs"), ("document 2", "docs/b.md")]:
            (cls.repo / path).write_text("x", encoding="utf-8")
            cls.at[name] = cls.commit()
        (cls.repo / "app" / "a.ts").rename(cls.repo / "docs" / "a.ts")
        cls.at["move"] = cls.commit()
        for name, text in [("gh", FAKE_GH), ("python", f'#!/usr/bin/env bash\nexec "{Path(sys.executable).as_posix()}" "$@"\n')]:
            (cls.bin / name).write_bytes(text.encode())
            (cls.bin / name).chmod(0o755)

    @classmethod
    def commit(cls) -> str:
        git("add", "-A", cwd=cls.repo)
        git("commit", "-q", "-m", "change", cwd=cls.repo)
        return git("rev-parse", "HEAD", cwd=cls.repo)

    def resolve(self, published: str, sha: str, event: str = "workflow_run", release: bool = True) -> str:
        """GITHUB_ENV after a run on commit `sha` while `nightly` points at commit `published`."""
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp)
            repo = shutil.copytree(self.repo, state / "repo")  # the step fetches, and the cases run side by side
            (state / "tag").write_text(self.at[published], encoding="utf-8")
            if release:
                (state / "release").touch()
            env = {"STATE": posix(state), "SHA": self.at[sha], "GITHUB_EVENT_NAME": event, "GITHUB_REPOSITORY": "example/repo",
                   "GITHUB_RUN_NUMBER": "7", "GITHUB_ENV": posix(state / "env"), "RUNNER_TEMP": posix(state)}
            prelude = f'export PATH="{posix(self.bin)}:$PATH"\n' + "".join(f'export {k}="{v}"\n' for k, v in env.items())
            result = subprocess.run([BASH, "-e", "-o", "pipefail", "-c", prelude + step()], cwd=repo, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            return (state / "env").read_text(encoding="utf-8")

    def test_a_merge_of_documents_publishes_nothing(self):
        self.assertEqual(self.resolve("base", "document"), "SKIP=true\n")

    def test_everything_else_builds(self):
        cases = [("document", "code", "workflow_run", True),  # the app changed
                 ("document", "document 2", "workflow_run", True),  # and its own run never published
                 ("document 2", "move", "workflow_run", True),  # a file that shipped moved away
                 ("move", "move", "workflow_run", True),  # a re-run on the published commit
                 ("base", "document", "workflow_dispatch", True),  # asked for by hand
                 ("base", "document", "workflow_run", False)]  # the channel is down
        with ThreadPoolExecutor(len(cases)) as pool:
            for case, run in [(case, pool.submit(self.resolve, *case)) for case in cases]:
                with self.subTest(case=case):
                    self.assertRegex(run.result(), r"^VERSION=0\.3\.0-nightly\.\d{8}\.7\n$")


if __name__ == "__main__":
    unittest.main()
