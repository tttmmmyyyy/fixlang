#!/usr/bin/env python3
"""Generates programs with programs.py and judges each with common.examine: it builds the program
with the compiler under test at each optimization level and with the reference compiler, runs the
programs of the compiler under test under Valgrind MemCheck, and records a finding where a build
fails, MemCheck reports an error, an exit code or the output differs from the reference's, or a
probe that answered unique at `-O none` answers shared at a higher level.

Usage: run.py FIX_UNDER_TEST SEED_FROM SEED_TO --reference FIX [--out DIR] [--suppressions FILE]
              [--jobs 6] [--minutes M] [--stop-on-finding]

The seeds run are SEED_FROM, SEED_FROM + 1, ..., SEED_TO - 1, in that order. With --minutes, no
seed starts once M minutes have passed; the seeds already started run to the end, so the seeds run
are still the ones from SEED_FROM up to some seed. Each program is kept in DIR/<seed>/main.fix, and
one line per seed is appended to DIR/results.jsonl. The exit status is 0 when every seed passed,
and 1 otherwise.
"""
import argparse
import json
import os
import shutil
import sys
import time
from concurrent.futures import FIRST_COMPLETED, ProcessPoolExecutor, wait

from common import DEFAULT_SUPPRESSIONS, LEVELS, examine, is_inside_repository, resolve_compiler
from programs import generate

# Each program is run with each of these argument lists; `main` reads their count.
ARG_SETS = [[], ['x'], ['x', 'y', 'z']]


def one(out, fix, ref, supp, seed):
    """Generates the program of `seed` in the directory `out`/`seed` and judges it. Returns the
    record of the seed that `results.jsonl` holds."""
    d = os.path.join(out, str(seed))
    os.makedirs(d, exist_ok=True)
    text, threaded = generate(seed)
    with open(os.path.join(d, 'main.fix'), 'w') as f:
        f.write(text)
    r = examine(fix, ref, supp, text, threaded, d, ARG_SETS)
    if r['status'] == 'pass':
        # Keep the source, drop the build products.
        for sub in LEVELS + ['ref']:
            shutil.rmtree(os.path.join(d, sub), ignore_errors=True)
    r['seed'] = seed
    r['threaded'] = threaded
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
    ap.add_argument('--minutes', type=float, help='start no seed once this many minutes have passed')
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
    deadline = None if a.minutes is None else time.monotonic() + a.minutes * 60
    counts = {}
    next_seed = a.lo
    stopped = False
    with ProcessPoolExecutor(a.jobs) as ex, open(os.path.join(out, 'results.jsonl'), 'a') as log:
        running = set()
        while True:
            # Keep every worker busy with the next seed, until the seeds or the minutes run out.
            while (not stopped and len(running) < a.jobs and next_seed < a.hi
                   and (deadline is None or time.monotonic() < deadline)):
                running.add(ex.submit(one, out, fix, ref, supp, next_seed))
                next_seed += 1
            if not running:
                break
            done, running = wait(running, return_when=FIRST_COMPLETED)
            for fu in done:
                r = fu.result()
                log.write(json.dumps(r) + '\n')
                log.flush()
                counts[r['status']] = counts.get(r['status'], 0) + 1
                if r['status'] == 'FINDING':
                    kinds = sorted({'%s@%s' % (p['kind'], p['level']) for p in r['problems']})
                    print('FINDING seed', r['seed'], ' '.join(kinds),
                          *(['(threaded)'] if r['threaded'] else []), flush=True)
                    stopped = stopped or a.stop_on_finding
    print('seeds %d to %d' % (a.lo, next_seed - 1), flush=True)
    print('counts', counts, flush=True)
    sys.exit(0 if set(counts) <= {'pass'} else 1)


if __name__ == '__main__':
    main()
