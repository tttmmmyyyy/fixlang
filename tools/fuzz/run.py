#!/usr/bin/env python3
"""Generates programs with gen.py and judges each with common.examine: it builds the program with
the compiler under test at each optimization level and with the reference compiler, runs the
programs of the compiler under test under Valgrind MemCheck, and records a finding where a build
fails, MemCheck reports an error, an exit code or the output differs from the reference's, or a
probe that answered unique at `-O none` answers shared at a higher level.

Usage: run.py FIX_UNDER_TEST SEED_FROM SEED_TO --reference FIX [--out DIR] [--suppressions FILE]
              [--jobs 6] [--stop-on-finding]

The seeds run are SEED_FROM, SEED_FROM + 1, ..., SEED_TO - 1. Each program is kept in
DIR/<seed>/main.fix, and one line per seed is appended to DIR/results.jsonl. The exit status is 0
when every seed passed, and 1 otherwise.
"""
import argparse
import json
import os
import shutil
import sys
from concurrent.futures import ProcessPoolExecutor, as_completed

from common import DEFAULT_SUPPRESSIONS, LEVELS, examine, is_inside_repository, resolve_compiler
from gen import Gen

# Each program is run with each of these argument lists; `main` reads their count.
ARG_SETS = [[], ['x'], ['x', 'y', 'z']]


def one(out, fix, ref, supp, seed):
    d = os.path.join(out, str(seed))
    os.makedirs(d, exist_ok=True)
    text = Gen(seed).program()
    with open(os.path.join(d, 'main.fix'), 'w') as f:
        f.write(text)
    r = examine(fix, ref, supp, text, d, ARG_SETS)
    if r['status'] == 'pass':
        # Keep the source, drop the build products.
        for sub in LEVELS + ['ref']:
            shutil.rmtree(os.path.join(d, sub), ignore_errors=True)
    r['seed'] = seed
    return r


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    ap.add_argument('fix', help='the compiler under test')
    ap.add_argument('lo', type=int, help='the first seed')
    ap.add_argument('hi', type=int, help='one past the last seed')
    ap.add_argument('--reference', required=True, help='the reference compiler')
    ap.add_argument('--out', help='the output directory (default: fuzz-out in the current directory)')
    ap.add_argument('--suppressions', default=DEFAULT_SUPPRESSIONS,
                    help="Valgrind's suppression file (default: the repository's valgrind.supp)")
    ap.add_argument('--jobs', type=int, default=6)
    ap.add_argument('--stop-on-finding', action='store_true')
    a = ap.parse_args()
    if a.out is None:
        a.out = os.path.join(os.getcwd(), 'fuzz-out')
        if is_inside_repository(a.out):
            sys.exit('the current directory is inside the repository; name the output directory with --out')
    out = os.path.abspath(a.out)
    fix, ref = resolve_compiler(a.fix), resolve_compiler(a.reference)
    supp = os.path.abspath(a.suppressions)
    os.makedirs(out, exist_ok=True)
    counts = {}
    with ProcessPoolExecutor(a.jobs) as ex, open(os.path.join(out, 'results.jsonl'), 'a') as log:
        futs = [ex.submit(one, out, fix, ref, supp, s) for s in range(a.lo, a.hi)]
        for fu in as_completed(futs):
            r = fu.result()
            log.write(json.dumps(r) + '\n')
            log.flush()
            counts[r['status']] = counts.get(r['status'], 0) + 1
            if r['status'] == 'FINDING':
                kinds = sorted({'%s@%s' % (p['kind'], p['level']) for p in r['problems']})
                print('FINDING seed', r['seed'], ' '.join(kinds), flush=True)
                if a.stop_on_finding:
                    for f2 in futs:
                        f2.cancel()
                    break
    print('counts', counts, flush=True)
    sys.exit(0 if set(counts) <= {'pass'} else 1)


if __name__ == '__main__':
    main()
