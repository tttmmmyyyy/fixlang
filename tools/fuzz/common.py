"""Building, running and judging a generated program, shared by run.py and reduce.py."""
import os
import re
import shutil
import signal
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
REPO_ROOT = os.path.dirname(os.path.dirname(HERE))
DEFAULT_SUPPRESSIONS = os.path.join(REPO_ROOT, 'valgrind.supp')

# The optimization levels the compiler under test builds each program at. The first is the
# baseline of the uniqueness judgment. It is also the level of the reference compiler's build, since
# the fewest optimizations can go wrong there.
LEVELS = ['none', 'basic', 'max']

# Patterns of the CPU features whose instructions LLVM emits in ordinary code and Valgrind does not
# implement, so that a program using them dies of SIGILL under it: the vector extensions after AVX2
# (AVX-512, AVX10, AVX-VNNI and the like), GFNI, the wide forms of AES and PCLMULQDQ, SHA,
# CMPccXADD, APX, and the AMD extensions SSE4a, XOP, FMA4 and TBM. `ValgrindCpu` in
# src/build/cpu_features.rs lists the features Valgrind does implement; none of them matches.
UNDECODABLE_FEATURES = [
    '^avx[^2]', '^gfni$', '^vaes$', '^vpclmulqdq$', '^sha', '^cmpccxadd$',
    '^(egpr|ndd|nf|ccmp|cf|zu|ppx|push2pop2|jmpabs)$',
    '^sse4a$', '^xop$', '^fma4$', '^tbm$',
]
CPU_FLAGS = [flag for feature in UNDECODABLE_FEATURES
             for flag in ['--disable-cpu-feature', feature]]
BUILD_TIMEOUT = 600
RUN_TIMEOUT = 120

# The exit code MemCheck gives the program's process when it reports an error.
MEMCHECK_ERROR_EXIT = 99
# The exit code `subprocess` gives a process that died of SIGILL.
SIGILL_EXIT = -signal.SIGILL

# The line a probe of the generated program writes to the standard error.
PROBE_LINE = re.compile(r'^probe (\d+) ([01])$', re.M)

# The kinds of failure a finding reports.
KINDS = ['panic', 'build_fail', 'memcheck', 'exit', 'output', 'unique']


def build_command(fix, level, threaded, develop):
    """The command building `main.fix` of the current directory into `prog` with `fix` at the
    optimization level `level`, with multi-threading enabled when `threaded` holds and the
    compiler's own checks turned on when `develop` holds."""
    cmd = [fix, 'build', '-f', 'main.fix', '-o', 'prog', '-O', level] + CPU_FLAGS
    if threaded:
        cmd.append('--threaded')
    if develop:
        cmd.append('--develop-mode')
    return cmd


def build(fix, d, text, level, threaded, develop=False):
    """Writes `text` to `d/main.fix` and builds it into `d/prog` with `fix` at the optimization
    level `level`. `threaded` enables multi-threading, and `develop` the compiler's own checks.
    Returns whether the build succeeded, and the tail of the compiler's output."""
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, 'main.fix'), 'w') as f:
        f.write(text)
    shutil.rmtree(os.path.join(d, '.fixlang'), ignore_errors=True)
    cmd = build_command(fix, level, threaded, develop)
    try:
        p = subprocess.run(cmd, cwd=d, capture_output=True, text=True, errors='backslashreplace',
                           timeout=BUILD_TIMEOUT)
    except subprocess.TimeoutExpired:
        return False, 'build timeout'
    ok = p.returncode == 0 and os.path.exists(os.path.join(d, 'prog'))
    return ok, (p.stdout + p.stderr)[-3000:]


def run(cmd, cwd):
    """Runs `cmd` in `cwd`. Returns the exit code (or 'timeout'), stdout and stderr."""
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, errors='backslashreplace',
                           timeout=RUN_TIMEOUT)
        return p.returncode, p.stdout, p.stderr
    except subprocess.TimeoutExpired:
        return 'timeout', '', ''


def memcheck_cmd(suppressions, args):
    """The command running `./prog` with `args` under MemCheck."""
    return ['valgrind', '-q', '--error-exitcode=%d' % MEMCHECK_ERROR_EXIT,
            '--suppressions=' + suppressions, './prog'] + args


def probes(stderr):
    """The answers each probe gave: id -> set of '0' (shared) and '1' (unique)."""
    seen = {}
    for pid, u in PROBE_LINE.findall(stderr):
        seen.setdefault(int(pid), set()).add(u)
    return seen


def uniqueness_losses(base, other):
    """The probes that answered only unique in `base` and shared at least once in `other`.

    A probe may run more or fewer times at one level than at another, so the judgment compares
    the sets of answers of each probe rather than the sequences."""
    return sorted(pid for pid, us in base.items() if us == {'1'} and '0' in other.get(pid, set()))


def examine(fix, ref, supp, text, threaded, d, arg_sets, levels=LEVELS):
    """Builds `text` in subdirectories of `d` with the compiler under test at each of `levels` (a
    sublist of `LEVELS`), its own checks turned on, and with the reference compiler at the first of
    `LEVELS`, runs each program with each argument list in `arg_sets`, and judges the runs. Every
    build enables multi-threading when `threaded` holds. Returns a dict whose `status` is `pass`,
    `FINDING`, `ref_build_fail` or `timeout`; a finding lists its `problems`, each with a `kind`
    from `KINDS`."""
    res = {}
    ok_r, log_r = build(ref, os.path.join(d, 'ref'), text, LEVELS[0], threaded)
    if not ok_r:
        res['status'] = 'ref_build_fail'
        res['log'] = log_r
        return res
    problems = []

    def judged(status):
        """The result of a seed that ended in `status`, or in a finding when a problem was seen."""
        if problems:
            return dict(res, status='FINDING', problems=problems)
        return dict(res, status=status)

    built = []
    for level in levels:
        ok, log = build(fix, os.path.join(d, level), text, level, threaded, develop=True)
        if ok:
            built.append(level)
        else:
            kind = 'panic' if 'panicked' in log else 'build_fail'
            problems.append({'kind': kind, 'level': level, 'log': log})
    outs = []
    for args in arg_sets:
        rc_r, out_r, _ = run(['./prog'] + args, os.path.join(d, 'ref'))
        if rc_r == 'timeout':
            return judged('timeout')
        runs = {}
        for level in built:
            rc, out, err = run(memcheck_cmd(supp, args), os.path.join(d, level))
            if rc == 'timeout':
                return judged('timeout')
            runs[level] = (rc, out, err)
            if rc == MEMCHECK_ERROR_EXIT:
                problems.append({'kind': 'memcheck', 'level': level, 'args': args, 'stderr': err[-4000:]})
            elif rc != rc_r:
                kind = 'SIGILL_setup' if SIGILL_EXIT in (rc, rc_r) else 'exit'
                problems.append({'kind': kind, 'level': level, 'args': args, 'rc': [rc, rc_r],
                                 'stderr': err[-2000:]})
            if out != out_r:
                problems.append({'kind': 'output', 'level': level, 'args': args, 'ref': out_r[-200:],
                                 'test': out[-200:]})
        outs.append({'args': args, 'ref': out_r.strip(), **{lv: r[1].strip() for lv, r in runs.items()}})
        if LEVELS[0] in runs:
            base = probes(runs[LEVELS[0]][2])
            for level in LEVELS[1:]:
                if level in runs:
                    lost = uniqueness_losses(base, probes(runs[level][2]))
                    if lost:
                        problems.append({'kind': 'unique', 'level': level, 'args': args, 'probes': lost})
    res['outs'] = outs
    return judged('pass')


def resolve_compiler(name):
    """The absolute path of the compiler `name`, a path or a command found on PATH."""
    found = shutil.which(name)
    if found is None:
        sys.exit('compiler not found: %s' % name)
    return os.path.abspath(found)


def is_inside_repository(path):
    """Whether `path` lies in this repository's working tree."""
    path = os.path.realpath(path)
    root = os.path.realpath(REPO_ROOT)
    return os.path.commonpath([path, root]) == root
