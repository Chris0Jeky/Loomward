# Markdown reading copies: qualified bounded snapshot

The overnight section writer (`3610cb5e`) avoided a whole-book output string but
still kept the decoded bodies of every input at once. In a fresh Python process,
60 synthetic chapters of 180,000 ASCII characters each produced a 10.8 MB book
and peaked at 11,655,895 traced bytes before this change. The regression test
puts an intentionally generous limit at half that fixture's output size.

For Markdown only, up to 1,048,576 characters of input bodies use the direct
writer. Above that threshold the builder spills sections once to a disposable
temporary file, keeping the table of contents and at most a few chapter-sized
buffers in memory. It reads each source once, validates late inputs before opening
the destination, preserves platform text newlines, and releases the temporary file
on failure. HTML continues to use the in-memory source snapshot; **no HTML memory
improvement is claimed**. Large Markdown builds now need scratch space approximately
the size of the output. One giant chapter is still a giant input.

## Measured against actual main and the overnight writer

Pinned main: `3f96461a102cf3e7dc181b52de4b53b1beb25107`. Local Python 3.12,
one traced run for peak allocations, then five uninstrumented runs per version
with order rotated/reversed. No network or hosted CI in the benchmarks.

| Markdown output | Peak traced bytes, main | Overnight | This candidate | Local median time, main / overnight / candidate |
| --- | ---: | ---: | ---: | --- |
| Actual checkout, 1,010,638 bytes | 6,631,557 | 1,916,779 | 1,914,901 | 13.0 / 12.2 / 10.1 ms |
| Synthetic multilingual pack, 39,941,699 bytes | 244,712,650 | 73,087,863 | 6,313,689 | 1,464 / 1,015 / 680 ms |

The primary result is **91.4% less peak allocated Python memory than the overnight
writer** on the large fixture. VM timing varied considerably across runs, and
the scratch filesystem was memory-backed. These are neither disk-speed
guarantees nor RSS savings for the whole machine. The small book remained on
the direct path. SHA-256 was identical across all three versions for both books:
`a50fde582be0bc5dbd531a44ffdde4062326b830219af074a8db1b961fbc0e5f`
and `3cf6853eb89d324404c5f12873cc542d0fa35de28194cb3140cfd6322e5709a0`.

A separate end-to-end run using Mistune 3.1.3 rendered all 61 checkout sections
with each builder. Both the Markdown above and the complete 1,187,694-byte HTML
were identical (HTML SHA-256
`d83621eeaff0dcb8ec3638fc9e626b9dfb971383997d04ebac6bab580b0839ba`).

## Recheck

Run `python -m unittest discover -s tests -p test_build_book.py`. It covers
direct and spilled Unicode output, no spill on small books or the HTML pathway,
existing-output preservation after an invalid late input, and the isolated
allocation bound. Optional Mistune enables the HTML test; installing it is not
part of the builder. Run `python scripts/verify.py --changed origin/main` for
the repository gate.

For the large benchmark, extend the test's two-chapter fixture with 48 numbered
chapters 30–77. Each has a heading `# {number}`, then 26,000 repetitions of
`12 warm shapes, café, λ, 雲.` followed by a newline. Compare actual output bytes
first; measure allocation separately from timing.
