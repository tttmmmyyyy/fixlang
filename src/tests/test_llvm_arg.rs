//! The options the compiler and `--llvm-arg` hand to LLVM, and whether they still reach it.
//!
//! LLVM ignores an option it does not know. An option whose value LLVM cannot read gets a message
//! on the error stream and nothing more. The build succeeds either way, with the setting unmade, so
//! an option renamed between LLVM releases would stop taking effect while the build went on
//! succeeding, and a measurement taken with it would answer for a setting that was never made.
//! These tests read the effect out of the program the build produced.

#[cfg(test)]
mod tests {
    use crate::build::build_object_files::get_target_machine;
    use crate::configuration::Configuration;
    use crate::misc::{Map, Set};
    use crate::tests::test_util::{
        build_program, fix_build_source_command, fix_command_at_opt_level,
    };
    use inkwell::context::Context;
    use inkwell::memory_buffer::MemoryBuffer;
    use inkwell::module::Module;
    use inkwell::passes::PassBuilderOptions;
    use inkwell::targets::{FileType, TargetMachine};
    use inkwell::values::InstructionOpcode;
    use inkwell::OptimizationLevel;
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    /// An option that asks LLVM to start every basic block on a 64-byte boundary (`2^6`). It is
    /// read by the block placement every target shares, so what it does here is what it does
    /// wherever the compiler runs, and it reaches that placement through the same parser as the
    /// options a measurement uses.
    const ALIGN_ALL_BLOCKS_TO_64: &str = "--llvm-arg=--align-all-blocks=6";

    /// An option no LLVM has, which is what a renamed one looks like from here.
    const OPTION_LLVM_DOES_NOT_HAVE: &str = "--llvm-arg=--fixlang-test-option-llvm-does-not-have=1";

    /// A program of one loop, written so that the loop survives to the machine code: the count
    /// comes from the arguments, so no round of it can be folded away, and the answer is printed,
    /// so none of it is dead.
    const ONE_LOOP: &str = r#"
        module Main;

        main : IO ();
        main = (
            let n = (*IO::get_args).@size * 1000;
            let total = Iterator::range(0, n).fold(0, |i, acc| acc + i * i % 7);
            println $ total.to_string
        );
    "#;

    /// The machine code a build generated, taken from the object files it left under `dir`: the
    /// contents of their code sections, put together in an order that depends on the contents
    /// alone. Comparing it says whether an option took effect.
    ///
    /// The contents are compared because two different codes can have one size: a section is padded
    /// to the alignment of its functions, and which codes come out at one size varies with the CPU
    /// the build compiles for. The code sections are taken rather than the whole object file
    /// because the names in the file carry a hash of the build's options, `--llvm-arg` among them.
    fn machine_code(dir: &Path) -> Vec<u8> {
        let units = dir.join(".fixlang").join("intermediate").join("units");
        let mut code_sections = vec![];
        for entry in fs::read_dir(&units).expect("Failed to read the directory of object files") {
            let path = entry.expect("Failed to read an object file").path();
            if path.extension().is_some_and(|ext| ext == "o") {
                let buffer =
                    MemoryBuffer::create_from_file(&path).expect("Failed to read an object file");
                let object = buffer
                    .create_binary_file(None)
                    .expect("Failed to parse an object file");
                let mut sections = object
                    .get_sections()
                    .expect("an object file should have sections");
                while let Some(section) = sections.next_section() {
                    // ELF names a code section `.text` or `.text.<suffix>`, and Mach-O `__text`.
                    let is_code = section.get_name().is_some_and(|name| {
                        let name = name.to_bytes();
                        name.starts_with(b".text") || name == b"__text"
                    });
                    if is_code {
                        code_sections.push(section.get_contents().to_vec());
                    }
                }
            }
        }
        code_sections.sort();
        let code = code_sections.concat();
        assert!(
            !code.is_empty(),
            "the build wrote no machine code under {:?}",
            units
        );
        code
    }

    /// Builds `source` with `build_args` on the build command, and returns the machine code
    /// it generated together with what the program prints. `description` names the program in a
    /// failure.
    fn build_and_run(source: &str, description: &str, build_args: &[&str]) -> (Vec<u8>, String) {
        let (temp_dir, program_path) = build_program(source, "max", build_args, None, description);
        let code = machine_code(temp_dir.path());
        let output = Command::new(&program_path)
            .output()
            .expect("Failed to run the program");
        assert!(
            output.status.success(),
            "the program failed: {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        (code, String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Builds `ONE_LOOP` in `dir` with `build_args` written between the source and `-o`, and
    /// answers the machine code it generated together with what it put on the error stream.
    ///
    /// The options go before `-o`, so a `--llvm-arg` among them is followed by an option of the
    /// compiler's. Finding the program at the path after `-o` is what says that option was read as
    /// one: an argument taking several values at once would take `-o` and the path as two more of
    /// them and write the program elsewhere.
    fn build_in(dir: &Path, program_name: &str, build_args: &[&str]) -> (Vec<u8>, String) {
        let program_path = dir.join(program_name);
        // Each build compiles the sources again, since what is being compared is what this set of
        // options makes of them rather than what the build before it left.
        let _ = fs::remove_dir_all(dir.join(".fixlang").join("intermediate"));
        let output = fix_build_source_command(dir, ONE_LOOP, "max")
            .args(build_args)
            .arg("-o")
            .arg(&program_path)
            .output()
            .expect("Failed to execute fix build");
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            output.status.success(),
            "the build failed: {}\n{}",
            output.status,
            stderr
        );
        fs::metadata(&program_path)
            .expect("the build should write its program at the path after `-o`");
        (machine_code(dir), stderr)
    }

    /// An option `--llvm-arg` hands to LLVM reaches it: asking for a boundary at the head of every
    /// basic block produces more machine code, since each boundary is reached by padding. The
    /// program answers the same either way, which is what says the option moved the code rather
    /// than the computation.
    ///
    /// This is what fails where the option LLVM offers is renamed. LLVM ignores an unknown option,
    /// so a build asking for a setting would otherwise go on without it, and every measurement
    /// taken with it would answer for a setting that was never made. The two builds without the
    /// option are what make the difference in size the option's doing.
    #[test]
    fn test_llvm_arg_reaches_llvm() {
        let (plain, plain_output) = build_and_run(ONE_LOOP, "a program of one loop", &[]);
        let (plain_again, _) = build_and_run(ONE_LOOP, "a program of one loop", &[]);
        assert!(
            plain == plain_again,
            "two builds of one source should compile to the same machine code"
        );

        let (aligned, aligned_output) =
            build_and_run(ONE_LOOP, "a program of one loop", &[ALIGN_ALL_BLOCKS_TO_64]);
        assert!(
            aligned.len() > plain.len(),
            "asking for a 64-byte boundary at the head of every block should grow the machine \
             code, but it is {} bytes against {}",
            aligned.len(),
            plain.len()
        );
        assert_eq!(
            plain_output, aligned_output,
            "the program should answer the same with the boundary asked for as without it"
        );
    }

    /// An option LLVM does not know leaves the program as it was. That is the behavior
    /// `test_llvm_arg_reaches_llvm` exists to catch, and it earns a test of its own because it is
    /// what a renamed option does: LLVM says nothing about it, and the build succeeds.
    #[test]
    fn test_an_option_llvm_does_not_know_leaves_the_program_alone() {
        let (plain, _) = build_and_run(ONE_LOOP, "a program of one loop", &[]);
        let (with_unknown, _) = build_and_run(
            ONE_LOOP,
            "a program of one loop",
            &[OPTION_LLVM_DOES_NOT_HAVE],
        );
        assert!(
            plain == with_unknown,
            "an option LLVM does not know should leave the machine code as it was"
        );
    }

    /// `--llvm-arg` takes one value, so an option written after it is read as an option, and the
    /// value may be written after `=` or after a space.
    ///
    /// An option of LLVM's opens with a hyphen, which is why the argument allows a hyphenated
    /// value. An argument taking several values at once -- the shape of every other repeated option
    /// beside it -- would read `-o` and the path after it as two more values.
    #[test]
    fn test_the_option_takes_one_value_so_an_option_after_it_is_still_read() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let dir = temp_dir.path();

        let (plain, _) = build_in(dir, "plain", &[]);
        let (after_equals, _) = build_in(dir, "after-equals", &[ALIGN_ALL_BLOCKS_TO_64]);
        let (after_space, _) =
            build_in(dir, "after-space", &["--llvm-arg", "--align-all-blocks=6"]);

        assert!(
            after_equals.len() > plain.len(),
            "the option should reach LLVM, but the machine code is {} bytes against {}",
            after_equals.len(),
            plain.len()
        );
        assert!(
            after_space == after_equals,
            "a value written after a space should name the option a value written after `=` names"
        );
    }

    /// `--llvm-arg` may be written more than once, and every occurrence reaches LLVM. The
    /// occurrence beside the one under test carries an option LLVM ignores, so the machine
    /// code answers for the other occurrence alone.
    #[test]
    fn test_every_occurrence_of_the_option_reaches_llvm() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let dir = temp_dir.path();

        let (plain, _) = build_in(dir, "plain", &[]);
        let (alone, _) = build_in(dir, "alone", &[ALIGN_ALL_BLOCKS_TO_64]);
        assert!(
            alone.len() > plain.len(),
            "the option should reach LLVM on its own, but the machine code is {} bytes against {}",
            alone.len(),
            plain.len()
        );

        let (second, _) = build_in(
            dir,
            "second",
            &[OPTION_LLVM_DOES_NOT_HAVE, ALIGN_ALL_BLOCKS_TO_64],
        );
        assert!(
            second == alone,
            "the second of two occurrences should reach LLVM"
        );

        let (first, _) = build_in(
            dir,
            "first",
            &[ALIGN_ALL_BLOCKS_TO_64, OPTION_LLVM_DOES_NOT_HAVE],
        );
        assert!(
            first == alone,
            "the first of two occurrences should reach LLVM"
        );
    }

    /// An option whose value LLVM cannot read leaves the setting unmade and lets the build run to
    /// the end: LLVM reports it on the error stream, the build succeeds, and the program comes out
    /// as it would have without the option. That is why the help of `--llvm-arg` tells a user to
    /// compare the programs.
    ///
    /// The report opens with `LLVM`, the name `set_llvm_options` hands LLVM for itself, and names
    /// the option the value was given to.
    #[test]
    fn test_an_option_whose_value_llvm_cannot_read_is_reported_and_the_build_goes_on() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let dir = temp_dir.path();

        let (plain, _) = build_in(dir, "plain", &[]);
        let (with_bad_value, stderr) =
            build_in(dir, "bad-value", &["--llvm-arg=--align-all-blocks=six"]);

        assert!(
            with_bad_value == plain,
            "a value LLVM cannot read should leave the machine code as it was"
        );
        assert!(
            stderr.contains("LLVM: for the --align-all-blocks option"),
            "LLVM's report should name the option the value came from, but the build said: {}",
            stderr
        );
    }

    /// An option `--llvm-arg` hands LLVM reaches the code a `fix run` generates, and not only the
    /// command line it is accepted on. The option is on the subcommands that build a program and
    /// then run it as well as on `build`, which is where a measurement through `fix run` needs it.
    #[test]
    fn test_the_option_reaches_the_code_a_run_generates() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let dir = temp_dir.path();
        let source_path = dir.join("generated.fix");
        fs::write(&source_path, ONE_LOOP).expect("Failed to write the generated source file");

        let run = |build_args: &[&str]| {
            let _ = fs::remove_dir_all(dir.join(".fixlang").join("intermediate"));
            let output = fix_command_at_opt_level("run", "max")
                .arg("--file")
                .arg(&source_path)
                .args(build_args)
                .current_dir(dir)
                .output()
                .expect("Failed to execute fix run");
            assert!(
                output.status.success(),
                "`fix run` failed: {}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            (
                machine_code(dir),
                String::from_utf8_lossy(&output.stdout).to_string(),
            )
        };

        let (plain, plain_output) = run(&[]);
        let (aligned, aligned_output) = run(&[ALIGN_ALL_BLOCKS_TO_64]);
        assert!(
            aligned.len() > plain.len(),
            "asking a run for a 64-byte boundary at the head of every block should grow the machine \
             code it generates, but it is {} bytes against {}",
            aligned.len(),
            plain.len()
        );
        assert_eq!(
            plain_output, aligned_output,
            "`fix run` should answer the same with the option as without it"
        );
    }

    /// A loop that counts the runs of equal bytes in its input. It has two exits, at the end of the
    /// input and at a byte of 255, and each carries two values out of the loop. The input holds no
    /// byte of 255, so the program leaves through the first.
    const RUN_COUNTING_LOOP: &str = r#"
        module Main;

        count_runs : Array U8 -> (I64, I64);
        count_runs = |input| (
            loop((0, 0, 0), |(i, runs, last)|
                if i >= input.@size { break $ (runs, last) };
                let c = input.@(i).i64;
                if c == 255 { break $ (runs + 1, i) };
                continue $ (i + 1, if c != last { runs + 1 } else { runs }, c)
            )
        );

        main : IO ();
        main = (
            let n = (*IO::get_args).@size * 100000;
            let input = Array::from_map(n, |i| (i * 31 % 251).u8);
            let (runs, last) = count_runs(input);
            println $ runs.to_string + " " + last.to_string
        );
    "#;

    /// An option `--llvm-arg` names is handed to LLVM after the ones every build hands it, so it
    /// overrides them: turning `-no-phi-elim-live-out-early-exit` back off changes the machine code
    /// of a loop it acts on, and the program answers the same.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn test_llvm_arg_overrides_an_option_every_build_hands_llvm() {
        let build = |build_args: &[&str]| {
            build_and_run(RUN_COUNTING_LOOP, "a loop counting runs", build_args)
        };
        let (default, default_output) = build(&[]);
        let (overridden, overridden_output) =
            build(&["--llvm-arg=-no-phi-elim-live-out-early-exit=false"]);
        assert!(
            default != overridden,
            "turning the option back off with `--llvm-arg` should change the machine code"
        );
        assert_eq!(
            default_output, overridden_output,
            "the program should answer the same with the option turned off as with it on"
        );
    }

    /// A loop whose length leaves it through a block holding nothing but a branch. The code
    /// generator deletes that block, so the copy of the length the exit needs has to find another
    /// place: on the edge out of the loop, or at the end of the loop's last block, where it runs
    /// on every iteration.
    const VALUE_LEAVING_A_LOOP: &str = r#"
        define i64 @fill(i1 %flag) {
        entry:
          br i1 %flag, label %head, label %exit

        head:
          %len = phi i64 [ %len.next, %latch ], [ 0, %entry ]
          %buf = phi ptr [ %buf.next, %latch ], [ null, %entry ]
          br i1 %flag, label %append, label %latch

        append:
          %len.grown = or i64 %len, 1
          %grows = icmp slt i64 0, %len.grown
          br i1 %grows, label %reset, label %appended

        reset:
          br label %appended

        appended:
          %buf.appended = phi ptr [ null, %reset ], [ %buf, %append ]
          %slot = getelementptr i8, ptr null, i64 %len
          store i8 0, ptr %slot, align 1
          br label %latch

        latch:
          %buf.next = phi ptr [ %buf.appended, %appended ], [ %buf, %head ]
          %len.next = phi i64 [ %len.grown, %appended ], [ 0, %head ]
          br i1 %flag, label %exit, label %head

        exit:
          %result = phi i64 [ 0, %entry ], [ %len.next, %latch ]
          ret i64 %result
        }
    "#;

    /// The register-to-register `mov` instructions of `assembly` that lie inside a loop, counting
    /// as a loop the instructions from the label of a backward branch to the branch.
    fn copies_inside_loops(assembly: &str) -> usize {
        let mut labels = Map::default();
        let mut instructions = vec![];
        for line in assembly.lines() {
            if let Some(label) = line.strip_suffix(':').filter(|l| l.starts_with(".LBB")) {
                labels.insert(label.to_string(), instructions.len());
            } else if line.starts_with('\t') && !line.starts_with("\t.") {
                instructions.push(line.trim().split('#').next().unwrap().trim().to_string());
            }
        }
        let mut inside = Set::default();
        for (index, instruction) in instructions.iter().enumerate() {
            if !instruction.starts_with('j') {
                continue;
            }
            let target = instruction.split_whitespace().nth(1);
            if let Some(&start) = target.and_then(|target| labels.get(target)) {
                if start <= index {
                    inside.extend(start..=index);
                }
            }
        }
        inside
            .into_iter()
            .filter(|&index| {
                let mut parts = instructions[index].splitn(2, char::is_whitespace);
                let opcode = parts.next().unwrap();
                let operands: Vec<&str> = parts
                    .next()
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .collect();
                opcode.starts_with("mov")
                    && operands.len() == 2
                    && operands.iter().all(|operand| operand.starts_with('%'))
            })
            .count()
    }

    /// The module the textual IR `ir` holds, set to the triple and the data layout of
    /// `target_machine`, which LLVM's code generation and its cost model read off the module.
    fn module_for_target<'ctx>(
        context: &'ctx Context,
        target_machine: &TargetMachine,
        ir: &str,
    ) -> Module<'ctx> {
        let buffer = MemoryBuffer::create_from_memory_range_copy(ir.as_bytes(), "test_ir");
        let module = context
            .create_module_from_ir(buffer)
            .expect("the test's IR should parse");
        module.set_triple(&target_machine.get_triple());
        module.set_data_layout(&target_machine.get_target_data().get_data_layout());
        module
    }

    /// The copy of a value leaving a loop is made once, on the edge out of the loop: the loop of
    /// `VALUE_LEAVING_A_LOOP` keeps the two copies its `or` needs and no third. This is what
    /// `LLVM_OPTIONS_OF_EVERY_BUILD` asks of LLVM, so the test fails where LLVM renames or drops the
    /// option, which LLVM otherwise does silently.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn test_a_value_leaving_a_loop_is_copied_outside_it() {
        let config = Configuration::develop_mode();
        let target_machine = get_target_machine(OptimizationLevel::Aggressive, &config);
        let context = Context::create();
        let module = module_for_target(&context, &target_machine, VALUE_LEAVING_A_LOOP);
        let assembly = target_machine
            .write_to_memory_buffer(&module, FileType::Assembly)
            .expect("LLVM should compile the test's IR");
        let assembly = String::from_utf8_lossy(assembly.as_slice()).to_string();
        assert_eq!(
            copies_inside_loops(&assembly),
            2,
            "the loop should copy only what its `or` needs, and leave the copy of the value it \
             returns to the edge out of it:\n{}",
            assembly
        );
    }

    /// A loop counting `i` up from an unknown start while `i <u 1000000`, with a second exit in its
    /// body, the shape of a loop that skips elements until one passes a test. LLVM can count its
    /// iterations only as `umax(start, 1000000) - start`.
    const COUNTED_LOOP_WITH_A_SECOND_EXIT: &str = r#"
        define void @skip(i64 %start, i1 %c) {
        entry:
          br label %head

        head:
          %i = phi i64 [ %start, %entry ], [ %i.next, %body ]
          %in.range = icmp ult i64 %i, 1000000
          br i1 %in.range, label %body, label %exit

        body:
          %i.next = add i64 %i, 1
          br i1 %c, label %exit, label %head

        exit:
          ret void
        }
    "#;

    /// `indvars` keeps the exit test `i <u 1000000` of `COUNTED_LOOP_WITH_A_SECOND_EXIT`, where
    /// rewriting it against the expanded iteration count would bring in an `umax`. This is what the
    /// expansion budget in `LLVM_OPTIONS_OF_EVERY_BUILD` asks of LLVM, so the test fails where LLVM
    /// renames or drops the option, which LLVM otherwise does silently.
    #[test]
    fn test_indvars_keeps_an_exit_test_whose_count_needs_an_umax() {
        let config = Configuration::develop_mode();
        let target_machine = get_target_machine(OptimizationLevel::Aggressive, &config);
        let context = Context::create();
        let module = module_for_target(&context, &target_machine, COUNTED_LOOP_WITH_A_SECOND_EXIT);
        module
            .run_passes(
                "loop(indvars)",
                &target_machine,
                PassBuilderOptions::create(),
            )
            .expect("LLVM should run the pass");
        let ir = module.print_to_string().to_string();
        assert!(
            !ir.contains("llvm.umax"),
            "the exit test should stay `i <u 1000000`:\n{}",
            ir
        );
    }

    /// The loops of a sieve: for each `p` from 2, the inner one marks the multiples of `p` below
    /// 700000. The inner loop takes `p` at a step, so counting its iterations takes a division by a
    /// value known only at run time.
    const MARKING_THE_MULTIPLES_OF_EACH_NUMBER: &str = r#"
        define void @sieve(ptr %table) {
        entry:
          br label %next_number

        next_number:
          %p = phi i64 [ 2, %entry ], [ %p.next, %marked ]
          %first = shl nuw nsw i64 %p, 1
          br label %mark

        mark:
          %q = phi i64 [ %first, %next_number ], [ %q.next, %mark ]
          %slot = getelementptr inbounds nuw i8, ptr %table, i64 %q
          store i8 0, ptr %slot, align 1
          %q.next = add nuw nsw i64 %q, %p
          %past.the.end = icmp samesign ugt i64 %q.next, 699999
          br i1 %past.the.end, label %marked, label %mark

        marked:
          %p.next = add nuw nsw i64 %p, 1
          %done = icmp eq i64 %p.next, 837
          br i1 %done, label %exit, label %next_number

        exit:
          ret void
        }
    "#;

    /// `loop-unroll` unrolls the inner loop of `MARKING_THE_MULTIPLES_OF_EACH_NUMBER`, for which it
    /// expands the iteration count before the loop. The expansion budget in
    /// `LLVM_OPTIONS_OF_EVERY_BUILD` is low enough for
    /// `test_indvars_keeps_an_exit_test_whose_count_needs_an_umax` and has to stay high enough for
    /// this, so the test fails where LLVM prices the expansion beyond the budget.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn test_a_loop_whose_count_needs_a_division_is_unrolled() {
        let config = Configuration::develop_mode();
        let target_machine = get_target_machine(OptimizationLevel::Aggressive, &config);
        let context = Context::create();
        let module = module_for_target(
            &context,
            &target_machine,
            MARKING_THE_MULTIPLES_OF_EACH_NUMBER,
        );
        module
            .run_passes("loop-unroll", &target_machine, PassBuilderOptions::create())
            .expect("LLVM should run the pass");
        let most_marks_in_a_block = module
            .get_function("sieve")
            .expect("the module should define `sieve`")
            .get_basic_blocks()
            .into_iter()
            .map(|block| {
                block
                    .get_instructions()
                    .filter(|instruction| instruction.get_opcode() == InstructionOpcode::Store)
                    .count()
            })
            .max()
            .expect("`sieve` should have a block");
        assert!(
            most_marks_in_a_block > 1,
            "one iteration of the unrolled loop should mark several multiples:\n{}",
            module.print_to_string()
        );
    }

    /// Two loops that push onto a buffer and grow it on the rare iteration that finds it full. The
    /// growing arm of `push_all` works out the new capacity with a `shl` and an `add`, each costing
    /// the target something; that of `push_all_doubling` has the grown buffer work out the capacity
    /// itself, and computes nothing but an address, which costs nothing.
    const RARE_GROWTH_IN_A_LOOP: &str = r#"
        declare ptr @grow(ptr, i64)
        declare ptr @grow_doubling(ptr)

        define ptr @push_all(ptr %buf0, i64 %cap0, i64 %n) {
        entry:
          br label %head

        head:
          %i = phi i64 [ 0, %entry ], [ %i.next, %pushed ]
          %buf = phi ptr [ %buf0, %entry ], [ %buf.next, %pushed ]
          %cap = phi i64 [ %cap0, %entry ], [ %cap.next, %pushed ]
          %full = icmp eq i64 %i, %cap
          br i1 %full, label %grow, label %pushed, !prof !0

        grow:
          %doubled = shl i64 %cap, 1
          %new.cap = add i64 %doubled, 8
          %grown = call ptr @grow(ptr %buf, i64 %new.cap)
          br label %pushed

        pushed:
          %buf.next = phi ptr [ %grown, %grow ], [ %buf, %head ]
          %cap.next = phi i64 [ %new.cap, %grow ], [ %cap, %head ]
          %slot = getelementptr i64, ptr %buf.next, i64 %i
          store i64 %i, ptr %slot, align 8
          %i.next = add i64 %i, 1
          %done = icmp eq i64 %i.next, %n
          br i1 %done, label %exit, label %head

        exit:
          ret ptr %buf.next
        }

        define ptr @push_all_doubling(ptr %buf0, i64 %cap, i64 %n) {
        entry:
          br label %head

        head:
          %i = phi i64 [ 0, %entry ], [ %i.next, %pushed ]
          %buf = phi ptr [ %buf0, %entry ], [ %buf.next, %pushed ]
          %full = icmp eq i64 %i, %cap
          br i1 %full, label %grow, label %pushed, !prof !0

        grow:
          %header = getelementptr i8, ptr %buf, i64 16
          %grown = call ptr @grow_doubling(ptr %header)
          br label %pushed

        pushed:
          %buf.next = phi ptr [ %grown, %grow ], [ %buf, %head ]
          %slot = getelementptr i64, ptr %buf.next, i64 %i
          store i64 %i, ptr %slot, align 8
          %i.next = add i64 %i, 1
          %done = icmp eq i64 %i.next, %n
          br i1 %done, label %exit, label %head

        exit:
          ret ptr %buf.next
        }

        !0 = !{!"branch_weights", i32 1, i32 1000}
    "#;

    /// The opcodes of the instructions in the block `grow` of the function `function`.
    fn grow_block_opcodes(module: &Module, function: &str) -> Vec<InstructionOpcode> {
        let function_value = module
            .get_function(function)
            .unwrap_or_else(|| panic!("the module should define `{}`", function));
        let block = function_value
            .get_basic_blocks()
            .into_iter()
            .find(|block| block.get_name().to_bytes() == b"grow")
            .unwrap_or_else(|| panic!("`{}` should keep its block `grow`", function));
        block
            .get_instructions()
            .map(|instruction| instruction.get_opcode())
            .collect()
    }

    /// `speculative-execution` leaves an arm in place when hoisting it would cost anything, and
    /// still hoists an arm that costs nothing: the `shl` and the `add` of `push_all` in
    /// `RARE_GROWTH_IN_A_LOOP` stay in their block, while the `getelementptr` of
    /// `push_all_doubling` moves above the branch. This is what `LLVM_OPTIONS_OF_EVERY_BUILD` asks
    /// of LLVM, so the test fails where LLVM renames or drops the option, which LLVM otherwise does
    /// silently.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn test_speculative_execution_hoists_only_what_costs_nothing() {
        let config = Configuration::develop_mode();
        let target_machine = get_target_machine(OptimizationLevel::Aggressive, &config);
        let context = Context::create();
        let module = module_for_target(&context, &target_machine, RARE_GROWTH_IN_A_LOOP);
        module
            .run_passes(
                "speculative-execution",
                &target_machine,
                PassBuilderOptions::create(),
            )
            .expect("LLVM should run the pass");
        let costly = grow_block_opcodes(&module, "push_all");
        assert!(
            costly.contains(&InstructionOpcode::Shl) && costly.contains(&InstructionOpcode::Add),
            "the computation of the new capacity should stay in the arm that grows the buffer:\n{}",
            module.print_to_string()
        );
        assert!(
            !grow_block_opcodes(&module, "push_all_doubling")
                .contains(&InstructionOpcode::GetElementPtr),
            "the address the arm computes for free should move above the branch:\n{}",
            module.print_to_string()
        );
    }
}
