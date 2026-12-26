"""Paired benchmark of two real native CLI builds; local synthetic Git worktrees only."""
import argparse
import json
import os
import platform
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def command(args, env, **kwargs):
    return subprocess.run(args, env=env, text=True, capture_output=True, **kwargs)


def git(root, env, *args):
    command(["git", "-C", str(root), "-c", "user.name=Fixture",
             "-c", "user.email=fixture@example.invalid", *args], env, check=True)


def run(binary, target, env):
    start = time.perf_counter_ns()
    result = command([str(binary), "worktrees", "recheck", str(target),
                      "--idle-days", "0"], env)
    ms = (time.perf_counter_ns() - start) / 1_000_000
    result.check_returncode()
    row = json.loads(result.stdout)
    if (row["path"] != str(target) or row["dirty"] is not False
            or row["verdict"] != "retire_candidate" or not row["owner_step"]):
        raise ValueError("expected clean, eligible synthetic target")
    if row["idle_days"] is None:
        raise ValueError("missing target idle evidence")
    # This age is necessarily different for two sequential invocations.
    row["idle_days"] = "measured"
    return ms, row


def fixture(count, args, env, directory):
    primary = directory / "primary"
    primary.mkdir()
    git(primary, env, "init", "-q", "-b", "main")
    git(primary, env, "commit", "-q", "--allow-empty", "-m", "fixture")
    git(primary, env, "update-ref", "refs/remotes/origin/main", "HEAD")
    git(primary, env, "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main")
    for i in range(count):
        target = directory / f"w{i:03d}"
        git(primary, env, "worktree", "add", "-q", "-b", target.name, str(target), "HEAD")
    binaries = {"before": args.before, "after": args.after}
    reference = run(args.before, target, env)[1]
    if run(args.after, target, env)[1] != reference:
        raise ValueError("warmup target rows differ")
    pairs = []
    for pair in range(args.pairs):
        samples = {}
        for key in (("after", "before") if pair % 2 else ("before", "after")):
            elapsed, row = run(binaries[key], target, env)
            if row != reference:
                raise ValueError(f"{key} target row changed")
            samples[key] = round(elapsed, 3)
        pairs.append(samples)
    traces = {}
    for key, binary in binaries.items():
        trace = directory / (key + ".trace")
        _, row = run(binary, target, dict(env, GIT_TRACE2_EVENT=str(trace)))
        if row != reference:
            raise ValueError("tracing changed the target row")
        starts = [e["argv"] for e in map(json.loads, trace.read_text().splitlines())
                  if e["event"] == "start"]
        traces[key] = {"git_start_events": len(starts),
                       "status_start_events": sum("status" in argv for argv in starts)}
    return {"linked_worktrees": count, "target": target.name, "paired_ms": pairs,
            "median_ms": {key: statistics.median(s[key] for s in pairs) for key in binaries},
            "trace": traces}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--before", type=Path, required=True)
    p.add_argument("--after", type=Path, required=True)
    p.add_argument("--pairs", type=int, default=5)
    p.add_argument("--counts", type=int, nargs="+", default=[1, 8, 16])
    args = p.parse_args()
    if args.pairs < 1 or min(args.counts) < 1:
        p.error("positive counts and pair count required")
    args.before, args.after = args.before.resolve(), args.after.resolve()
    runs = []
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
                   HOME=str(root), XDG_CONFIG_HOME=str(root / ".config"))
        for index, count in enumerate(args.counts):
            directory = root / str(index)
            directory.mkdir()
            runs.append(fixture(count, args, env, directory))
    print(json.dumps({"schema": 1, "platform": platform.system() + "/" + platform.machine(),
                      "profile": "caller supplied binaries", "git": subprocess.check_output(
                          ["git", "--version"], text=True).strip(),
                      "warmups_per_binary": 1, "measurement": "alternating untraced warm wall time; separate Git Trace2 count",
                      "results": runs}, indent=2))


if __name__ == "__main__":
    main()
