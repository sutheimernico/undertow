#!/usr/bin/env python3
"""Adds up results/campaign.txt: scripts/campaign-total.py [first word of the commits that count]"""

import collections
import re
import sys

wanted = sys.argv[1:]
totals = collections.Counter()
for line in open("results/campaign.txt"):
    if wanted and not any(line.startswith(w) for w in wanted):
        continue
    totals["seeds"] += 1
    for name, pattern in {
        "passed": r"(\d+) cases passed",
        "states": r"(\d+) states compared",
        "non-empty": r"(\d+) of them non-empty",
        "skipped": r"(\d+) skipped",
        "unanswered": r"(\d+) unanswered",
        "contested": r"(\d+) contested",
        "failed": r"(\d+) failed",
    }.items():
        totals[name] += int(re.search(pattern, line)[1])
print(", ".join(f"{n:,} {name}" for name, n in totals.items()))
print(f"{100 * totals['non-empty'] / totals['states']:.0f} % of the states were non-empty")
