#!/usr/bin/env python3
"""Compares the cycle counts of programs built by two compilers, over several placements of their
code in memory.

Where a hot loop starts inside a 64-byte line decides how fast the front end of the processor feeds
it, and what decides that address is the sizes of everything the linker placed before the loop. So
a change to a compiler can move the cycle count of a program whose loops it left alone. One build of
each program cannot tell such a move from a change in the work the program does; this script reads
each program at several addresses, and reports how far the address alone moves it.

    placement_sweep.py --base ~/bin/fix-A --other ~/bin/fix-B fannkuch Brainfuck::Array
    placement_sweep.py --base ~/bin/fix-A --other ~/bin/fix-B --moved log.csv A:<commit>:-1 B:<commit>:-1

A case is a directory of `cases/`, or a program of LangArena, whose names hold `::`. `--moved` adds
the cases whose cycle count moved by more than `--threshold` percent between two rows of `log.csv`,
named as `compare.py` names them.

Every placement links one more object, whose only function holds N bytes of `nop` and so moves all
the code of the program by N bytes. The object files of the program are the same in every placement,
so a placement costs a link rather than a build.

For each case the script prints, in percent:

- `inst`: the change of the instruction count.
- `lowest`: the change of the cycle count, between the best placement of each compiler.
- `mean`: the same, between the geometric means over the placements, which is the change to expect
  of a program whose placement nobody chose.
- `spread`: how far apart the best and the worst placement are, for the base and for the other.
- `verdict`: `faster` or `slower` where every placement of one compiler beats every placement of the
  other, and `overlap` where the placement alone could account for the difference.

All the code moves by one amount, so a program with several hot loops may have no placement that is
the best one for each of them. What varies for a reason other than the address of the code, such as
the pages the allocator is given, is not swept.
"""

import argparse
import csv
import math
import os
import shutil
import subprocess
import sys
import tempfile

import compare

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "langarena"))
import bench  # noqa: E402  (found through the path added above)

PERF_COUNTERS = os.path.join(HERE, "perf_counters.py")
CASES = os.path.join(HERE, "cases")

# The project directory the cases take their shared module from, as `../_support`.
SUPPORT = "_support"

# What `main.fix` adds to the build of a case. An option can move the instruction count even where it
# asks for no change of the code, so a case is built here as it is built for `log.csv`.
CASE_OPTIONS = ["--emit-symbols"]

# The padding sizes swept, in bytes. The linker aligns a function to 16 bytes and the cycle count
# repeats every 64, so these are all the placements there are.
PADS = [0, 16, 32, 48]

# How far the instruction count may move between two placements, as a ratio. The padding runs once,
# at startup, so a larger move is a program that does not repeat its own work, whose cycle counts
# say nothing about the placement.
INSTRUCTION_TOLERANCE = 0.0005


class Program:
    """A case built by both compilers at every placement: its name, the directory that holds the
    builds and that they are run from, and the arguments they take."""

    def __init__(self, name, directory, arguments):
        self.name = name
        self.directory = directory
        self.arguments = arguments


def run_or_die(command, cwd):
    proc = subprocess.run(command, cwd=cwd, capture_output=True, text=True)
    if proc.returncode != 0:
        sys.exit(f"`{' '.join(command)}` failed in {cwd}:\n{proc.stdout}{proc.stderr}")
    return proc.stdout


def build_padding(work_dir):
    """Compile the padding object of every size, and return their paths by size.

    The function is a constructor so that the linker's `--gc-sections` keeps it, and the linker
    puts constructors before the other code, so everything else moves by its size. It holds an
    `asm` statement at every size, since gcc drops a constructor that does nothing.
    """
    objects = {}
    for pad in PADS:
        source = os.path.join(work_dir, f"pad{pad}.c")
        objects[pad] = os.path.join(work_dir, f"pad{pad}.o")
        filler = f".space {pad}, 0x90" if pad else ""
        with open(source, "w", encoding="utf-8") as f:
            f.write("__attribute__((constructor)) static void pad(void) "
                    f'{{ __asm__ volatile("{filler}"); }}\n')
        run_or_die(["gcc", "-c", "-O2", source, "-o", objects[pad]], work_dir)
    return objects


def binary_path(directory, compiler, pad):
    """Where a build goes. Every path of one program has the same length, since the length of the
    path moves the stack of the program it names."""
    return os.path.join(directory, f"sweep_{compiler}_{pad:02}")


def address_of_main(binary):
    for line in run_or_die(["nm", binary], ".").splitlines():
        fields = line.split()
        if fields[1:] == ["T", "main"]:
            return int(fields[0], 16)
    sys.exit(f"{binary} has no `main` to read the placement from")


def build(directory, compilers, padding, options):
    """Build the project in `directory` with each compiler, at every placement. `options` are added
    to the ones every project is built with."""
    for index, fix in enumerate(compilers):
        for path in bench.COLD_PATHS:
            shutil.rmtree(os.path.join(directory, path), ignore_errors=True)
        for pad in PADS:
            run_or_die(
                [fix, "build", "--allow-preliminary-commands", "-O", bench.DEFAULT_OPT_LEVEL,
                 "-b", padding[pad], "-o", binary_path(directory, index, pad)] + options,
                directory,
            )
        unmoved = address_of_main(binary_path(directory, index, PADS[0]))
        for pad in PADS:
            moved = address_of_main(binary_path(directory, index, pad)) - unmoved
            assert moved == pad, f"{directory}: {pad} bytes of padding moved the code by {moved}"


def copy_project(source, destination):
    """Copy a Fix project without what a build leaves in it, keeping the sources of its
    dependencies, which take a network fetch to restore."""
    built = [os.path.join(source, path) for path in bench.COLD_PATHS + [bench.BIN_SUBDIR]]

    def ignored(directory, names):
        return [name for name in names
                if os.path.join(directory, name) in built or name.endswith(".out")]

    shutil.copytree(source, destination, ignore=ignored)


def prepare(cases, langarena_dir, compilers, work_dir):
    """Copy and build every case, and return them as `Program`s."""
    padding = build_padding(work_dir)
    programs = []
    copy_project(os.path.join(CASES, SUPPORT), os.path.join(work_dir, SUPPORT))
    langarena = [case for case in cases if "::" in case]
    for case in cases:
        if case in langarena:
            continue
        source = os.path.join(CASES, case)
        if not os.path.isdir(source):
            sys.exit(f"no case at {source}")
        directory = os.path.join(work_dir, case)
        print(f"building {case}", file=sys.stderr)
        copy_project(source, directory)
        build(directory, compilers, padding, CASE_OPTIONS)
        programs.append(Program(case, directory, []))
    if langarena:
        source = bench.check_clone(langarena_dir)
        known = bench.benchmark_names(langarena_dir)
        unknown = [name for name in langarena if name not in known]
        if unknown:
            sys.exit("no such LangArena program: " + ", ".join(unknown))
        directory = os.path.join(work_dir, "langarena", bench.PROJECT_SUBDIR)
        print("building LangArena", file=sys.stderr)
        copy_project(source, directory)
        shutil.copy(os.path.join(source, bench.CONFIG), os.path.join(directory, bench.CONFIG))
        build(directory, compilers, padding, [])
        programs += [Program(name, directory, [bench.CONFIG, name]) for name in langarena]
    return programs


def measure(program, compiler, pad, windows):
    """The instruction count and the cycle count of one build. The cycle count is `None` where
    other work on the machine could have moved it."""
    proc = subprocess.run(
        ["python3", PERF_COUNTERS, "--windows", str(windows),
         binary_path(program.directory, compiler, pad)] + program.arguments,
        cwd=program.directory, capture_output=True, text=True,
    )
    if proc.returncode != 0:
        sys.exit(f"{program.name} could not be measured:\n{proc.stdout}{proc.stderr}")
    fields = proc.stdout.strip().split(",")
    return int(fields[0]), int(fields[3]) if fields[3] else None


def geometric_mean(values):
    return math.exp(sum(math.log(v) for v in values) / len(values))


def percent(new, old):
    return 100 * (new / old - 1)


def summary(name, base, other):
    """The line of the report for one case, from the `(instructions, cycles)` of every placement
    of each compiler."""
    for readings in (base, other):
        instructions = [i for i, _ in readings]
        if max(instructions) / min(instructions) - 1 > INSTRUCTION_TOLERANCE:
            return f"{name:30s} the instruction count differs between runs of one compiler"
    if any(cycles is None for _, cycles in base + other):
        return f"{name:30s} other work on the machine disturbed the cycle count"
    base_cycles, other_cycles = [c for _, c in base], [c for _, c in other]
    if max(other_cycles) < min(base_cycles):
        verdict = "faster"
    elif min(other_cycles) > max(base_cycles):
        verdict = "slower"
    else:
        verdict = "overlap"
    return (
        f"{name:30s} {percent(min(i for i, _ in other), min(i for i, _ in base)):+8.2f} "
        f"{percent(min(other_cycles), min(base_cycles)):+8.2f} "
        f"{percent(geometric_mean(other_cycles), geometric_mean(base_cycles)):+8.2f} "
        f"{percent(max(base_cycles), min(base_cycles)):8.2f} "
        f"{percent(max(other_cycles), min(other_cycles)):8.2f}  {verdict}"
    )


def moved_cases(log_csv, base_spec, other_spec, threshold):
    """The cases whose cycle count moved by more than `threshold` percent between two rows."""
    with open(log_csv, newline="", encoding="utf-8") as f:
        rows = list(csv.reader(f))
    _, base = compare.pick(rows, base_spec, "cycles")
    _, other = compare.pick(rows, other_spec, "cycles")
    return [case for case in base
            if case in other and abs(percent(other[case], base[case])) > threshold]


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("cases", nargs="*", metavar="CASE")
    parser.add_argument("--base", required=True, help="the compiler to compare against")
    parser.add_argument("--other", required=True, help="the compiler to compare")
    parser.add_argument("--moved", nargs=3, metavar=("LOG_CSV", "BASE", "OTHER"))
    parser.add_argument("--threshold", type=float, default=5.0, metavar="PERCENT")
    parser.add_argument("--windows", type=int, default=bench.DEFAULT_WINDOWS)
    parser.add_argument("--csv", help="write every reading to this file")
    parser.add_argument("--langarena-dir", default=bench.DEFAULT_WORK_DIR)
    args = parser.parse_args()

    cases = list(args.cases)
    if args.moved:
        cases += moved_cases(*args.moved, args.threshold)
    cases = list(dict.fromkeys(cases))
    if not cases:
        sys.exit("no case to measure")
    compilers = [os.path.abspath(args.base), os.path.abspath(args.other)]

    readings = [["case", "compiler", "pad", "instructions", "cycles"]]
    with tempfile.TemporaryDirectory(prefix="placement-sweep-") as work_dir:
        # Every build stands before every measurement, since a build disturbs a cycle count.
        programs = prepare(cases, args.langarena_dir, compilers, work_dir)
        print(f"{'case':30s} {'inst':>8s} {'lowest':>8s} {'mean':>8s} {'spread':>8s} {'spread':>8s}"
              "  verdict")
        for program in programs:
            # The compilers take turns, so that a drift of the machine reaches both.
            counts = [[], []]
            for pad in PADS:
                for compiler, path in enumerate(compilers):
                    reading = measure(program, compiler, pad, args.windows)
                    counts[compiler].append(reading)
                    readings.append([program.name, os.path.basename(path), pad, *reading])
            print(summary(program.name, *counts), flush=True)
    if args.csv:
        with open(args.csv, "w", newline="", encoding="utf-8") as f:
            csv.writer(f).writerows(readings)


if __name__ == "__main__":
    main()
