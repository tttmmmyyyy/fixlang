use super::{
    collapse_constructions, constant_array_literals, dead_symbol_elimination,
    decapture_scope_functions, defunctionalize_fix, inline, inline_local, lambda_set, optimize_act,
    simplify_symbol_names, skip_eval, uncurry, unwrap_newtype,
};
use crate::{
    ast::{program::Program, type_agreement::validate_types},
    configuration::Configuration,
    tool::stopwatch::StopWatch,
};

/// Rewrite `prg` in place by running the optimization passes in order, each one gated by the
/// setting in `config` that turns it on. A pass sees the program the passes above it left.
///
/// With `develop_mode`, checks that the types of the program agree where its expressions meet
/// (`validate_types`) on the program the passes receive and after each pass, so that a pass that
/// breaks the types stops the build right after it, naming the pass.
pub fn run(prg: &mut Program, config: &Configuration) {
    let _sw = StopWatch::new("optimization::run", config.verbose);

    if config.develop_mode {
        validate_types(prg, "the input of the optimization passes");
    }

    if config.emit_symbols {
        prg.emit_symbols(&format!("{}", prg.optimization_step));
        prg.optimization_step += 1;
    }

    // Drop the side expressions of `eval`, before any pass looks at them. Type checking and
    // instantiation are done by now, so whether the program compiles is already settled, and every
    // pass below sees the simplified tree.
    run_pass(prg, config, config.skip_eval, "skip_eval", skip_eval::run);

    // Make each array literal of number literals a constant in the program's data, before the
    // inliner, which puts a global holding one wherever the global is read. The pass runs at every
    // level, since code generation builds the array element by element otherwise.
    run_pass(
        prg,
        config,
        true,
        "constant_array_literals",
        constant_array_literals::run,
    );

    // Specialize `act_` on the functor it is used at. It runs before the pass that unwraps
    // newtypes, which is what lets it recognize what it specializes: it finds an `act_` by asking
    // `TypeEnv::is_struct_act` about the symbol's name, and it recognizes `Std::Identity` and
    // `Std::Const` in the symbol's type. Both are one-field unboxed structs, so unwrapping
    // replaces them and leaves neither question answerable.
    run_pass(
        prg,
        config,
        config.enable_act_optimization(),
        "optimize_act",
        |prg| optimize_act::run(prg, config),
    );

    run_pass(
        prg,
        config,
        config.enable_simplify_symbol_names(),
        "simplify_symbol_names",
        simplify_symbol_names::run,
    );

    run_pass(
        prg,
        config,
        config.enable_unwrap_newtype_optimization(),
        "unwrap_newtype",
        |prg| unwrap_newtype::run(prg, config.num_worker_thread),
    );

    // Defunctionalize `Std::fix` into directly self-recursive global functions. It runs before
    // inlining and lambda set specialization, which would otherwise rewrite the `fix` argument out
    // of the literal lambda form this pass matches; uncurrying (later) then turns each self-call
    // into a direct call that LLVM folds into a loop.
    run_pass(
        prg,
        config,
        config.enable_defunctionalize_fix(),
        "defunctionalize_fix",
        |prg| defunctionalize_fix::run(prg, config.verbose),
    );

    run_pass(
        prg,
        config,
        config.enable_inline_optimization(),
        "inline",
        |prg| {
            inline::run(
                prg,
                config.develop_mode,
                config.trace_uniqueness,
                config.num_worker_thread,
            )
        },
    );

    run_pass(
        prg,
        config,
        config.enable_inline_local_optimization(),
        "inline_local",
        |prg| inline_local::run(prg, config.num_worker_thread),
    );

    run_pass(
        prg,
        config,
        config.enable_uncurry_optimization(),
        "uncurry",
        |prg| uncurry::run(prg, config.num_worker_thread),
    );

    // Specialize the program by its lambda sets. With `emit_symbols`, write the sets to a dump named
    // after the step the program is at.
    run_pass(
        prg,
        config,
        config.enable_lambda_set_specialization(),
        "lambda_set",
        |prg| {
            let dump_step = config
                .emit_symbols
                .then(|| format!("{}", prg.optimization_step));
            lambda_set::run(prg, dump_step, config.num_worker_thread)
        },
    );

    // Move the capture struct of the function given to a scope op such as
    // `Std::Array::borrow_elements` into the op's environment operand, so that the function captures
    // nothing. It runs right after lambda set specialization, which leaves every such function a
    // global function applied to its capture struct, and before inlining, which would put the body
    // of that global function in place of the application.
    run_pass(
        prg,
        config,
        config.enable_decapture_scope_functions(),
        "decapture_scope_functions",
        |prg| decapture_scope_functions::run(prg, config.num_worker_thread),
    );

    // Read the tuple the pass above builds for the function whose body it put in place of a call
    // into the pattern taking that tuple apart in the body.
    run_pass(
        prg,
        config,
        config.enable_decapture_scope_functions() && config.enable_collapse_constructions(),
        "collapse_constructions",
        |prg| collapse_constructions::run(prg, config.num_worker_thread),
    );

    // Inline again: lambda set specialization lifts lambdas to global functions, and this puts them
    // into the places that call them by name.
    run_pass(
        prg,
        config,
        config.enable_lambda_set_specialization() && config.enable_inline_optimization(),
        "inline",
        |prg| {
            inline::run(
                prg,
                config.develop_mode,
                config.trace_uniqueness,
                config.num_worker_thread,
            )
        },
    );

    // Uncurry again, since the passes after the first run make new global functions and calls
    // `g(x)(y)`. Those passes run only with lambda set specialization, and so does this one.
    run_pass(
        prg,
        config,
        config.enable_lambda_set_specialization() && config.enable_uncurry_optimization(),
        "uncurry",
        |prg| uncurry::run(prg, config.num_worker_thread),
    );

    // Inline the local functions once more. Inlining a lambda that lambda set specialization lifted
    // puts the body of the function a caller passed into the caller, so a body answering with a
    // lambda leaves an application whose function is an `if`, or a name bound to one, and the
    // lambda of the branch taken is built at run time.
    //
    // It runs below uncurrying because that is what brings the application and the `if` into one
    // scope: above it, the application sits inside a lambda the `if` is outside of. Uncurrying's eta
    // expansion closes that gap, leaving the application where the name bound to the `if` is read
    // first. `let_elimination` then moves the `if` to the application, and `application_inlining`
    // pushes the application into its branches.
    run_pass(
        prg,
        config,
        config.enable_lambda_set_specialization()
            && config.enable_uncurry_optimization()
            && config.enable_inline_local_optimization(),
        "inline_local",
        |prg| inline_local::run(prg, config.num_worker_thread),
    );

    // Drop the symbols nothing reaches, such as the uncurried functions no call uses.
    run_pass(
        prg,
        config,
        config.enable_dead_symbol_elimination(),
        "dead_symbol_elimination",
        dead_symbol_elimination::run,
    );

    if config.emit_symbols {
        let _sw = StopWatch::new("simplify_symbol_names::run", config.verbose);
        simplify_symbol_names::run(prg);
        prg.emit_symbols(&format!("{}.final", prg.optimization_step));
        prg.optimization_step += 1;
    }
}

/// Runs the pass named `pass_name` on `prg` if `enabled`, timing it, checking the types of what it
/// leaves behind under `develop_mode`, and emitting that program's symbols as one optimization step.
fn run_pass(
    prg: &mut Program,
    config: &Configuration,
    enabled: bool,
    pass_name: &str,
    pass: impl FnOnce(&mut Program),
) {
    if !enabled {
        return;
    }
    let sw = StopWatch::new(&format!("{}::run", pass_name), config.verbose);
    pass(prg);
    sw.end();
    if config.develop_mode {
        validate_types(prg, &format!("the output of `{}`", pass_name));
    }
    if config.emit_symbols {
        prg.emit_symbols(&format!("{}.{}", prg.optimization_step, pass_name));
        prg.optimization_step += 1;
    }
}
