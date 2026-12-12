# fuzz

Random testing of the compiler with generated, well-typed Fix programs.

The test suite reaches the program shapes someone wrote a test for. This tool generates many
programs over random types and checks four things about each: that the compiler builds it at every
optimization level, that the programs it builds run clean under Valgrind MemCheck, that they print
what the program a reference compiler builds prints, and that no optimization makes a value shared
that is unique without optimization.

## The programs

`gen.py` declares random struct and union types, boxed and unboxed, nested in one another and in
arrays, tuples and function types. The functions and `main` it writes build values of those types,
read parts out of them, update them in place or after a copy, branch, match, loop, fold, call
global functions and functions generic over a trait (`Weigh`), and apply closures that capture
variables. A statement often reads a part out of a container, updates the container under the same
name, and then uses the part read: the shape in which a wrong reference count shows itself as a use
after free, a leak, or an update made in place on an object another reference still reads.

`main` prints one checksum of the values alive at its end. Every `I64` the program computes lies in
`[0, 1000003)`, every array is non-empty and every index is reduced modulo the size, so a program
neither overflows nor aborts.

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

- `gen.py SEED` prints one Fix program, determined by the seed.
- `run.py` generates the programs of a range of seeds, judges each, and records the result of each
  seed.
- `reduce.py` shrinks a failing program, dropping top-level definitions and then lines, as long as
  it keeps failing in the same way.
- `common.py` holds the building, running and judging that `run.py` and `reduce.py` share.

The compiler under test builds each program at `-O none`, `-O basic` and `-O max`; the reference
compiler builds it at `-O max`. All builds disable AVX-512 and GFNI, since Valgrind does not
implement those instructions. Each program of the compiler under test runs under MemCheck, and the
reference compiler's runs natively.

## Running

A campaign over seeds 0 to 999, with the compiler of this repository under test and a released
`fix` as the reference:

```
python3 tools/fuzz/run.py target/release/fix 0 1000 --reference fix --out ../fuzz-out --jobs 8
```

The compilers are paths or commands on `PATH`. The output directory defaults to `fuzz-out` in the
current directory, and must be given with `--out` when the current directory is inside the
repository. `--stop-on-finding` ends the campaign at its first finding. The Valgrind suppression
file defaults to the repository's `valgrind.supp`; `--suppressions` names another.

Each program is run with three argument lists — none, one, and three arguments — since `main`
computes with their count.

To reduce the program of a finding, give the kind of failure, the level it showed at, and the
arguments it failed with:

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
| `timeout` | A program ran for more than two minutes. |

`outs` lists, per argument list, the output of the reference's program and that of the program of
each level. For a seed that passed, the build products are deleted; for any other seed,
`<seed>/<level>/` holds the build of the compiler under test at that level, and `<seed>/ref/` that
of the reference.

At the end, `run.py` prints the number of seeds of each status:

```
counts {'pass': 96, 'FINDING': 4}
```

## Requirements

- Python 3.
- Valgrind.
- Two `fix` binaries: the compiler under test and a reference compiler whose output is trusted.
