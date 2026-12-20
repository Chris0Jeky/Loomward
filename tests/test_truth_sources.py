"""The declared sources of truth agree with each other and with the tree (recon 2026-12-18).

AGENTS.md names the latest dated section of docs/16 and handoff/CHECKPOINT.json as where truth lives. They drifted
for five weeks with nothing to notice it; these checks fail the Python suite (and so scripts/verify.py) instead.
"""

import json
import re
import unittest
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
          "November", "December"]
NUMBERS = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
           "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
           "twenty-one", "twenty-two", "twenty-three", "twenty-four", "twenty-five"]


def section_dates(text):
    """Dates named in docs/16's level-2 headings, such as '## Development wave ..., 13 November 2026'."""
    pattern = re.compile(r"^## .*?\b(\d{1,2}) (" + "|".join(MONTHS) + r") (\d{4})", re.M)
    return [date(int(y), MONTHS.index(m) + 1, int(d)) for d, m, y in pattern.findall(text)]


class TruthSources(unittest.TestCase):
    def test_checkpoint_is_as_of_the_latest_status_section(self):
        status = (ROOT / "docs" / "16-implementation-status.md").read_text(encoding="utf-8")
        checkpoint = json.loads((ROOT / "handoff" / "CHECKPOINT.json").read_text(encoding="utf-8"))
        latest = max(section_dates(status))
        self.assertEqual(checkpoint["as_of"], latest.isoformat(),
                         "update handoff/CHECKPOINT.json as_of with the docs/16 wave section (one checkpoint PR)")

    def test_readme_counts_the_views_the_app_discovers(self):
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        views = sorted(p.parent.name for p in (ROOT / "app" / "src" / "views").glob("*/View.svelte"))
        claim = re.search(r"\| ([A-Z][a-z-]+) views, discovered from `app/src/views/\*/View\.svelte`", readme)
        self.assertIsNotNone(claim, "README's Svelte app row names how many views there are")
        self.assertEqual(NUMBERS.index(claim.group(1).lower()), len(views),
                         f"README says {claim.group(1)} views; app/src/views has {len(views)}: {', '.join(views)}")

    def test_section_dates_reads_the_heading_forms_in_use(self):
        text = "## Maintenance wave — 2 November 2026 — x\n## Agentic development checkpoint, 13 November 2026\n"
        self.assertEqual(section_dates(text), [date(2026, 11, 2), date(2026, 11, 13)])


if __name__ == "__main__":
    unittest.main()
