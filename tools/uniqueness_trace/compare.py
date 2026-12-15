#!/usr/bin/env python3
"""Compares the uniqueness traces of one program built at two optimization levels, and reports each
place where the program built at the second level copied more often than the one built at the
first: a value that was unique at the first level stayed alive, or was shared, longer at the second.

Usage: compare.py TRACE_OF_BASELINE TRACE_OF_OPTIMIZED

A trace is what a program built with `fix build --trace-uniqueness` appends to the file the
environment variable `FIX_UNIQUENESS_TRACE` names: one line per place, holding the number of times a
check of whether a value is uniquely owned found it unique, the number of times it found it shared,
and the place, as `<file>:<line>`, separated by tabs. Lines naming one place are added up, so a
trace written by several programs, or by one program built into several compilation units, is read
as one.

The baseline is the program built at `-O none`, and the optimized one the same program built at a
higher level and run on the same input. The exit status is 1 where some place copied more often in
the optimized program, and 0 otherwise.
"""
import sys
from collections import defaultdict


def read_trace(path):
    """The trace at `path`, as a map from each place to its [unique, shared] counts."""
    counts = defaultdict(lambda: [0, 0])
    with open(path) as f:
        for line in f:
            unique, shared, place = line.rstrip('\n').split('\t', 2)
            counts[place][0] += int(unique)
            counts[place][1] += int(shared)
    return counts


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    baseline, optimized = read_trace(sys.argv[1]), read_trace(sys.argv[2])
    extended = []
    for place in sorted(set(baseline) | set(optimized)):
        base_shared = baseline.get(place, [0, 0])[1]
        opt_shared = optimized.get(place, [0, 0])[1]
        if opt_shared > base_shared:
            extended.append((place, base_shared, opt_shared))
    for place, base_shared, opt_shared in extended:
        print('%s\tshared %d times in the baseline, %d times optimized' % (place, base_shared, opt_shared))
    print('%d of %d places copied more often optimized' % (len(extended), len(set(baseline) | set(optimized))))
    sys.exit(1 if extended else 0)


if __name__ == '__main__':
    main()
