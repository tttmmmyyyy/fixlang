#!/usr/bin/env python3
"""Measures which lines of the compiler the generated programs reach, and lists the lines another
coverage reaches that they do not.

Usage:
  coverage.py collect FIX_INSTRUMENTED SEED_FROM SEED_TO --out DIR [--jobs 6]
  coverage.py diff BASE.lcov OTHER.lcov [--files REGEX]

`collect` has the compiler FIX_INSTRUMENTED, built with `-C instrument-coverage`, build the program
of each seed at each optimization level with its own checks turned on, and writes the coverage as
DIR/coverage.lcov. `diff` lists, per file and per function, the lines OTHER.lcov reaches and
BASE.lcov does not, in the files matching REGEX (default: the optimization passes and the RC IR).
Given the coverage of the generated programs as BASE and that of the test suite as OTHER, it lists
the shapes the tests have and the generator does not write.

`llvm-profdata` and `llvm-cov` are taken from `$LLVM_SYS_231_PREFIX/bin`.
"""
import argparse
import collections
import os
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

from common import LEVELS, build_command
from programs import generate


def llvm_tool(name):
    prefix = os.environ.get('LLVM_SYS_231_PREFIX')
    if not prefix:
        sys.exit('set LLVM_SYS_231_PREFIX to the LLVM installation holding %s' % name)
    return os.path.join(prefix, 'bin', name)


def collect(a):
    """Builds the program of each seed in `a.lo..a.hi` at each of `LEVELS` with the instrumented
    compiler `a.fix`, and writes the lines of the compiler the builds ran to `a.out`/coverage.lcov."""
    out = os.path.abspath(a.out)
    prof = os.path.join(out, 'prof')
    os.makedirs(prof, exist_ok=True)
    fix = os.path.abspath(a.fix)
    env = dict(os.environ, LLVM_PROFILE_FILE=os.path.join(prof, '%p-%m.profraw'))

    def build(job):
        seed, level = job
        d = os.path.join(out, 'progs', '%d-%s' % (seed, level))
        os.makedirs(d, exist_ok=True)
        text, threaded = generate(seed)
        with open(os.path.join(d, 'main.fix'), 'w') as f:
            f.write(text)
        cmd = build_command(fix, level, threaded, develop=True)
        p = subprocess.run(cmd, cwd=d, env=env, capture_output=True, text=True)
        return seed, level, p.returncode

    jobs = [(s, lv) for s in range(a.lo, a.hi) for lv in LEVELS]
    with ThreadPoolExecutor(a.jobs) as ex:
        failed = [(s, lv) for s, lv, rc in ex.map(build, jobs) if rc != 0]
    if failed:
        print('builds failed:', failed)
    profdata = os.path.join(out, 'coverage.profdata')
    subprocess.run([llvm_tool('llvm-profdata'), 'merge', '-sparse', prof, '-o', profdata], check=True)
    with open(os.path.join(out, 'coverage.lcov'), 'w') as f:
        subprocess.run([llvm_tool('llvm-cov'), 'export', '-format=lcov', fix, '-instr-profile=' + profdata],
                       stdout=f, stderr=subprocess.DEVNULL, check=True)
    print('wrote', os.path.join(out, 'coverage.lcov'))


def load(path, files):
    """The hit count of each line of each matching file. A file recorded more than once, as a
    generic function's instantiations are, takes the largest count of each line."""
    hits = collections.defaultdict(dict)
    cur = None
    for line in open(path):
        if line.startswith('SF:'):
            name = line[3:].strip()
            cur = name if files.search(name) else None
        elif cur and line.startswith('DA:'):
            n, c = (int(x) for x in line[3:].split(',')[:2])
            hits[cur][n] = max(hits[cur].get(n, 0), c)
    return hits


def enclosing_function(src, n):
    for i in range(n - 1, -1, -1):
        m = re.match(r'\s*(pub(\([\w:]+\))? )?fn (\w+)', src[i])
        if m:
            return m.group(3)
    return '?'


def diff(a):
    files = re.compile(a.files)
    base, other = load(a.base, files), load(a.other, files)
    total = 0
    for f in sorted(other):
        lines = sorted(n for n, c in other[f].items()
                       if c > 0 and n in base.get(f, {}) and base[f][n] == 0)
        if not lines:
            continue
        src = open(f).read().split('\n')
        by_function = collections.OrderedDict()
        for n in lines:
            by_function.setdefault(enclosing_function(src, n), []).append(n)
        total += len(lines)
        print('== %s  (%d lines)' % (f, len(lines)))
        for fn, ns in by_function.items():
            shown = ','.join(map(str, ns[:12])) + (' ...' if len(ns) > 12 else '')
            print('   %-40s %3d  %s' % (fn, len(ns), shown))
    print('total', total)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    sub = ap.add_subparsers(dest='command', required=True)
    c = sub.add_parser('collect')
    c.add_argument('fix', help='the compiler, built with -C instrument-coverage')
    c.add_argument('lo', type=int, help='the first seed')
    c.add_argument('hi', type=int, help='one past the last seed')
    c.add_argument('--out', required=True, help='the output directory')
    c.add_argument('--jobs', type=int, default=6)
    d = sub.add_parser('diff')
    d.add_argument('base', help='the coverage whose lines are subtracted')
    d.add_argument('other', help='the coverage whose lines are listed')
    d.add_argument('--files', default=r'src/(optimization|rc_ir)/', help='the files to compare')
    a = ap.parse_args()
    collect(a) if a.command == 'collect' else diff(a)


if __name__ == '__main__':
    main()
