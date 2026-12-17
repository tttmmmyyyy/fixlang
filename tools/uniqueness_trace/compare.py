#!/usr/bin/env python3
"""Compares the uniqueness traces of one program built at two optimization levels, and reports each
value that the program built at the second level found shared more often than the one built at the
first: a value that some optimization kept alive longer, or shared where the first level did not.

Usage: compare.py TRACE_OF_BASELINE TRACE_OF_OPTIMIZED

A trace is what a program built with `fix build --trace-uniqueness` appends to the file the
environment variable `FIX_UNIQUENESS_TRACE` names: one line per fingerprint of a value whose unique
ownership an operation checked, holding the number of times the value was unique, the number of
times it was shared, the number of times it was a global value, and the fingerprint, separated by
tabs. Lines of one fingerprint are added up, so a trace that several runs appended to is read as
one.

The baseline is the program built at `-O none`, and the optimized one the same program built at a
higher level and run on the same inputs. A global value is never unique, whatever its lifetime, so
its answers are left out of the comparison. The exit status is 1 where some fingerprint was shared
more often in the optimized program, and 0 otherwise.

A value that only the optimized program checked is marked so. Such a value is either one that an
optimization made the program write into for the first time, or one whose fingerprint differs
between the two programs although its contents are the same; the second is a defect of the
fingerprint, which then fails to name one check at both levels.

The last line gives the shared answers of each program in total. An optimization that runs two
writes in the other order can move a copy from one value to the other, which shows as one value
shared more often beside another shared less often, while the totals stay equal.

Running the optimized program once more with `FIX_UNIQUENESS_TRACE_STOP=<fingerprint>:<count>` set,
on one of the inputs, stops it at the check that found the value shared past `count` times, which a
debugger run of the program then shows the stack of. `count` is the baseline's count for that input
alone.
"""
import sys
from collections import defaultdict


def read_trace(path):
    """The trace at `path`, as a map from each fingerprint to its [unique, shared, global] counts."""
    counts = defaultdict(lambda: [0, 0, 0])
    with open(path) as f:
        for line in f:
            unique, shared, glob, fingerprint = line.rstrip('\n').split('\t')
            count = counts[fingerprint]
            count[0] += int(unique)
            count[1] += int(shared)
            count[2] += int(glob)
    return counts


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    baseline, optimized = read_trace(sys.argv[1]), read_trace(sys.argv[2])
    fingerprints = sorted(set(baseline) | set(optimized))
    extended = []
    for fingerprint in fingerprints:
        base_shared = baseline.get(fingerprint, [0, 0, 0])[1]
        opt_shared = optimized.get(fingerprint, [0, 0, 0])[1]
        if opt_shared > base_shared:
            extended.append((fingerprint, base_shared, opt_shared))
    for fingerprint, base_shared, opt_shared in extended:
        unmatched = '' if fingerprint in baseline else ', a value the baseline never checked'
        print('%s\tshared %d times in the baseline, %d times optimized%s' %
              (fingerprint, base_shared, opt_shared, unmatched))
    print('%d of %d values were shared more often optimized' % (len(extended), len(fingerprints)))
    print('%d shared answers in the baseline, %d optimized' %
          (sum(c[1] for c in baseline.values()), sum(c[1] for c in optimized.values())))
    sys.exit(1 if extended else 0)


if __name__ == '__main__':
    main()
