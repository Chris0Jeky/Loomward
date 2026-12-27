# Reading-copy Markdown: write sections instead of a whole-book allocation (2026-12-27)

Base `53130e64feef763133c910256d016a2a3826abce`. Portable developer tooling only, not app/runtime/release or file-operation feature. Existing `scripts/build_book.py` validates inventory and reads every source chapter, then builds another whole-book string and encodes that into a buffer for write_text. The extra allocation scales with the entire reading copy, even when only one section is written at a time.

Keep the fully read/validated source snapshot (including title derivation and existing HTML handling) and write the Markdown preface, table of contents and each chapter's anchor, source, text and terminator in exactly the same order through the same UTF-8 text mode. No changing source files or generated tracked outputs. Preserves failure-before-output if any required source or inventory is missing. HTML renderer remains unchanged; if unavailable, Markdown is still built before the existing diagnostic.

## Red / green, actual pinned source and synthetic proofs

`BuildBookInventory.test_markdown_writes_sections_without_materializing_the_whole_book`: three small invented UTF-8 chapters, a counted writer observes maximum single write. Baseline 223,147 characters versus bound 73,928 (red). Candidate passes, all copies and source/order markers exact. Missing last source with earlier complete book present preserves previous result; malformed/missing/duplicate inventory gates unchanged.

```sh
PYTHONDONTWRITEBYTECODE=1 python -m unittest discover -s tests -p test_build_book.py
# baseline: 1 failed, 4 passed, 1 skipped (optional mistune)
# candidate: 5 passed, 1 skipped (optional mistune)
```

Nine alternating pairs per input set, fresh Python subprocess each. Run the actual `build_book.py` script through `runpy.run_path(script, run_name='__main__')` with original `--markdown PATH` CLI, record parent wall time and child Linux `resource.getrusage(RUSAGE_SELF).ru_maxrss`, compare output byte length and streaming SHA-256 after each invocation. No optional packages installed, no external requests. Exact repository source inventory contains 62 blob-verified required files at base (58 numbered docs + 4 auxiliary inputs); no private or generated source input. Synthetic case eight chapters, each 42,000 lines of invented Unicode text, plus tiny required sources and valid one-item backlog.

| Input | Output bytes | Peak RSS baseline → candidate KiB | Wall median baseline → candidate ms |
| --- | ---: | ---: | ---: |
| Actual pinned tracked docs | 999,088 | 15,304 → 13,952 (−8.8%) | 75.44 → 66.22 |
| Synthetic large chapters | 32,258,157 | 173,724 → 86,836 (−50.0%) | 337.46 → 221.48 (−34.4%) |

All 18 paired outputs matched byte length and SHA-256:
- Actual: `709529170c008e5801184cb8b21c144dad73297a6b5221a9cfa49d645eef6053`.
- Synthetic: `530aefafe85c669f390e6d15565a871ef2f5798aa07083458345dd220152ed8d`.

Actual wall times (ms): baseline 78.35,75.61,70.64,64.73,75.44,75.96,61.89,52.98,108.96; candidate 105.47,47.77,71.71,56.15,80.87,68.88,63.36,49.66,66.22 (no consistent small-input speed claim). Synthetic baseline 786.30,347.20,449.17,337.46,345.36,322.91,236.43,248.14,248.08; candidate 283.89,231.94,187.79,211.75,223.71,338.43,204.09,214.75,221.48. RSS stable reduction across both sets. Only one source snapshot still retained; this is not O(1) memory.

HTML optional mistune unavailable in cloud, so HTML test remains explicitly skipped; run `python scripts/build_book.py --markdown <scratch>/book.md --html <scratch>/book.html` where mistune is already installed and compare both outputs before integration. No native or hosted claim. Next gap: local CI scope's repeated scanning-test exclusion string reconstruction.
