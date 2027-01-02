# fuzz

Random testing of the compiler with generated, well-typed Fix programs.

The test suite reaches the program shapes someone wrote a test for. This tool generates many
programs over random types and checks four things about each: that the compiler builds it at every
optimization level with its own checks turned on, that the programs it builds run clean under
Valgrind MemCheck, that they print what the program a reference compiler builds prints, and that no
optimization makes a value shared that is unique without optimization.

## The programs

Two generators write the programs: `shape_gen.py` writes those of the even seeds, and `alias_gen.py`
those of the odd ones.

`shape_gen.py` declares random struct and union types, boxed and unboxed, nested in one another and
in arrays, tuples and function types. Some take a type parameter; some unions are recursive, holding
the union itself directly, in a tuple, or as the result of a function; some structs have a single
field, the shape `unwrap_newtype` rewrites. The functions and `main` it writes build values of
those types, read parts out of them, update them in place or after a copy, also through index
syntax (`iget`, `imod`, `iset`, `ixchg`), branch, match (also on a value built in place, and with
catch-all arms), loop, fold, recurse through `Std::fix`, call global functions and functions
generic over a trait (`Weigh`), apply global functions partially, and apply closures that capture
variables. A statement often reads a part out of a container, updates the container under the same
name, and then uses the part read: the shape in which a wrong reference count shows itself as a use
after free, a leak, or an update made in place on an object another reference still reads. Another
statement keeps a field of an unboxed container on one path only, or in a union beside another value,
before it updates that field in the container. The container is often made on the spot around a new
object, which nothing else refers to. `main` prints one checksum of the values alive at its end.

`alias_gen.py` keeps to one shape: an array held in tuples, structs, unions and other arrays, under
several names at once, some of which hold it on one path only. A function that borrows its
parameter reads one of the names for the last time, and a container still holding the array is then
updated in place. Whether a retain can be removed, and whether an update can skip its uniqueness
check, depends on which names are one object. The functions call one another, and `main` prints the
checksums of each.

Every array is non-empty, every index is reduced modulo the size, and the numbers stay far below the
bounds of `I64`, so a program neither overflows nor aborts.

Half of the programs of each generator are threaded: they put values into multi-threaded mode, as
sending them to another thread does, and go on using them in the same thread. Every build of such a
program is given `--threaded`.

## The uniqueness probes

Before some updates of a boxed value or an array, the program calls `probe` (`probe_arr` for an
array), which writes `probe <id> 1` to the standard error when the value is unique and
`probe <id> 0` when it is shared. An optimization may shorten the life of a value, making a value
unique that is shared without optimization; it must not lengthen it. So a probe that answers only
`1` at `-O none` must not answer `0` at `-O basic` or `-O max`.

A probe may run a different number of times at one level than at another, since the compiler may
drop or repeat the evaluation of an `eval`. The judgment therefore compares, per probe, the set of
answers it gave.

The judgment sees the lifetime a pass lengthens whatever representation the pass works on, the AST
or the RC IR, as long as the pass does not also run at `-O none`.

## Scripts

- `programs.py SEED` prints one Fix program, determined by the seed. `shape_gen.py` and
  `alias_gen.py` are the generators it chooses from, and `generator.py` holds what they share.
- `run.py` generates the programs of a range of seeds, judges each, and records the result of each
  seed.
- `reduce.py` shrinks a failing program, dropping top-level definitions and then lines, as long as
  it keeps failing in the same way.
- `common.py` holds the building, running and judging that `run.py` and `reduce.py` share.
- `coverage.py` measures which lines of the compiler the generated programs reach (see below).

The compiler under test builds each program at `-O none`, `-O basic` and `-O max`, with
`--develop-mode`, so that the compiler's own checks — the validation of the RC IR between passes,
the checks of the reference-counting optimizations — stop a build or a run where they fail. The
reference compiler builds it at `-O none`, where the fewest optimizations can go wrong. All builds
disable the CPU features whose instructions Valgrind does not implement, such as AVX-512 and
AVX-VNNI (`UNDECODABLE_FEATURES` in `common.py`). Each program of the compiler under test runs under
MemCheck, and the reference compiler's runs natively.

## Running

A campaign over seeds 0 to 999, with the compiler of this repository under test and a released
`fix` as the reference:

```
python3 tools/fuzz/run.py target/release/fix 0 1000 --reference fix --out ../fuzz-out --jobs 8
```

The compilers are paths or commands on `PATH`. The output directory defaults to `fuzz-out` in the
current directory, and must be given with `--out` when the current directory is inside the
repository. `--stop-on-finding` ends the campaign at its first finding. `--minutes M` starts no
seed once M minutes have passed, and lets the seeds already started finish; the seeds run are then
the first argument up to some seed, which `run.py` prints at the end. The Valgrind suppression
file defaults to the repository's `valgrind.supp`; `--suppressions` names another.

Each program is run with three argument lists — none, one, and three arguments — since `main`
computes with their count.

To reduce the program of a finding, give the kind of failure, the level it showed at, and the
arguments it failed with. Add `--threaded` when `run.py` marked the finding `(threaded)`:

```
python3 tools/fuzz/reduce.py target/release/fix ../fuzz-out/123/main.fix min.fix \
    --reference fix --kind unique --level max --args x
```

`min.fix` holds the smallest failing program found so far, so it can be read while the reducer
runs. With `--level`, each candidate is built only at that level, and at `-O none` as well for the
kind `unique`, which compares with it.

## Findings

A seed is a finding when one of these happens. The kind is the `kind` of the problem `run.py`
records.

| `kind` | What happened |
| --- | --- |
| `panic` | The compiler under test panicked while building the program. |
| `build_fail` | The compiler under test rejected the program, which the reference compiler builds. |
| `memcheck` | MemCheck reported an error in a program of the compiler under test. |
| `exit` | A program of the compiler under test exited with another code than the reference's. |
| `output` | A program of the compiler under test printed other output than the reference's. |
| `unique` | A probe answered only unique at `-O none` and shared at the recorded level. |
| `SIGILL_setup` | A program died of SIGILL: it uses an instruction Valgrind or the machine lacks. This one is a fault of the setup. |

Each problem records the optimization level (`level`) it showed at, and those of a run record the
argument list (`args`).

## Results

`run.py` appends one JSON object per seed to `results.jsonl` in the output directory, and keeps
each program as `<seed>/main.fix`. The field `status` is one of:

| `status` | Meaning |
| --- | --- |
| `pass` | Every build succeeded, and every run was clean and agreed with the reference. |
| `FINDING` | `problems` lists each failure, with its `kind`, its `level`, and the log, stderr, exit codes, outputs or probes behind it. |
| `ref_build_fail` | The reference compiler failed to build the program, so it was not checked. `log` is its output. |
| `timeout` | A program ran for more than two minutes, and nothing had failed before that. |

`threaded` says whether the program was built with `--threaded`. `outs` lists, per argument list,
the output of the reference's program and that of the program of each level. For a seed that passed,
the build products are deleted; for any other seed, `<seed>/<level>/` holds the build of the
compiler under test at that level, and `<seed>/ref/` that of the reference.

At the end, `run.py` prints the seeds it ran and the number of seeds of each status:

```
seeds 0 to 99
counts {'pass': 96, 'FINDING': 4}
```

Its exit status is 0 when every seed passed, and 1 otherwise.

## The nightly run

The workflow `.github/workflows/fuzz.yml` runs a campaign against main every day at 18:00 UTC, for
165 minutes. Each day owns a range of a million seeds that the date decides, and the campaign
starts seeds from the first of the range, so that each day tries other programs. The compiler under
test is its own reference, which compares the outputs at `-O basic` and `-O max` with the output
at `-O none`. A seed that does not pass fails the run, and the artifact `fuzz-out` holds the
`results.jsonl` of the run and the directory of each seed that did not pass. A run started by hand
(`workflow_dispatch`) can name the first seed and the minutes.

## Measuring what the generator reaches

A campaign that finds nothing says something only when the programs reach the code that could be
wrong. `coverage.py` measures that. Build the compiler with coverage instrumentation, have it build
the generated programs, and list the lines of the optimization passes and the RC IR that the test
suite reaches and the generated programs do not:

```
RUSTFLAGS="-C instrument-coverage" cargo build --release --target-dir ../target-cov
python3 tools/fuzz/coverage.py collect ../target-cov/release/fix 0 100 --out ../cov-fuzz
python3 tools/fuzz/coverage.py diff ../cov-fuzz/coverage.lcov ../cov-tests/tests.lcov
```

The coverage of the test suite is collected by running the test binary that
`RUSTFLAGS="-C instrument-coverage" cargo test --release --no-run` builds, with
`CARGO_TARGET_DIR` naming the same directory and `LLVM_PROFILE_FILE` naming where the profiles go,
then merging them with `llvm-profdata merge` and exporting them with `llvm-cov export -format=lcov`,
giving both the test binary and `fix` as objects. The tools are those under `$LLVM_SYS_231_PREFIX`.

The listed lines that matter are those of a shape a program can have: the dumps of intermediate
representations and the exported functions are out of the generators' reach.

## Requirements

- Python 3.
- Valgrind.
- Two `fix` binaries: the compiler under test and a reference compiler whose output is trusted.
