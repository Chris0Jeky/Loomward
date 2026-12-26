"""Runs two existing verified release harnesses on disposable local fixture paths.
Usage: python endrun_native_pairs.py BASELINE_EXE CANDIDATE_EXE OUTPUT_JSONL
"""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

base, candidate, out = map(Path, sys.argv[1:])
witness = "bulk_trigram_root_token_survives_a_neighbour_build_and_all_three_root_bytes"
if (
    hashlib.sha256(base.read_bytes()).digest()
    == hashlib.sha256(candidate.read_bytes()).digest()
):
    raise SystemExit("Refusing to compare byte-identical release harnesses")
for binary, should_have_test in ((base, False), (candidate, True)):
    names = subprocess.check_output([binary, "--list"], text=True)
    if (witness in names) != should_have_test:
        raise SystemExit("Baseline/candidate mismatch; rebuild the exact source")
case = "writer::bulk_tests::bulk_first_scan_throughput"
if out.exists():
    raise SystemExit(f"Will not overwrite existing output: {out}")
with out.open("x") as receipt:
    for pair in range(1, 4):
        for variant, binary in (
            [("baseline", base), ("candidate", candidate)]
            if pair % 2
            else [("candidate", candidate), ("baseline", base)]
        ):
            with tempfile.TemporaryDirectory(prefix="endrun-native-") as tmp:
                env = dict(
                    os.environ, TMPDIR=tmp, LW646_SCRATCH="file", RUST_TEST_THREADS="1"
                )
                env.pop("LW646_LONG_NAMES", None)
                log = Path(tmp) / "stdout.txt"
                with log.open("w") as dst:
                    child = subprocess.Popen(
                        [binary, case, "--exact", "--ignored", "--nocapture"],
                        env=env,
                        stdout=dst,
                        stderr=subprocess.STDOUT,
                    )
                    _, status, usage = os.wait4(child.pid, 0)
                    child.returncode = os.waitstatus_to_exitcode(status)
                content = log.read_text()
                if child.returncode or "1 passed; 0 failed" not in content:
                    raise RuntimeError(content[-3000:])
                row = json.loads(
                    next(
                        line.removeprefix("lw646 ")
                        for line in content.splitlines()
                        if "lw646 {" in line
                    ).split("lw646 ")[-1]
                )
                row.update(
                    pair=pair,
                    variant=variant,
                    peak_rss_kib_linux=usage.ru_maxrss,
                    binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
                )
                receipt.write(json.dumps(row, sort_keys=True) + "\n")
                receipt.flush()
                print(
                    pair,
                    variant,
                    row["end_seconds"],
                    row["through_end_rows_per_second"],
                    flush=True,
                )
