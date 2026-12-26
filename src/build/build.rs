use crate::build::build_object_files::build_object_files;
use crate::configuration::{
    Configuration, FixOptimizationLevel, LinkType, OutputFileType, Sanitizer, WasmOutput,
};
use crate::constants::INTERMEDIATE_PATH;
use crate::elaboration::elaborate_via_config;
use crate::error::Errors;
use crate::misc::info_msg;
use crate::project_fs::remove_inside_dot_fixlang;
use crate::target_triple::BuildTarget;
use rand::{thread_rng, Rng};
use semver::Version;
use std::env::consts::OS;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The C compiler a build drives, prepared with the flags the configuration calls for.
///
/// A build for WebAssembly goes through emcc, which compiles against Emscripten's C library and
/// links the program with the JavaScript that runs it. A sanitized build goes through clang. The
/// instrumentation the code generator inserts calls into the sanitizer runtime, which ships with
/// clang, and clang is what knows where to find it and how to link it. Every other build goes
/// through gcc.
fn c_compiler_command(config: &Configuration) -> Result<Command, Errors> {
    if config.target() == BuildTarget::Wasm32Emscripten {
        check_emcc_version()?;
        return Ok(Command::new(EMCC));
    }
    match config.sanitizer {
        Sanitizer::None => Ok(Command::new("gcc")),
        Sanitizer::Thread => {
            let mut com = Command::new(clang_path()?);
            com.arg("-fsanitize=thread");
            Ok(com)
        }
    }
}

/// The command of Emscripten's C compiler, which a build for WebAssembly finds on the `PATH`.
const EMCC: &str = "emcc";

/// The oldest Emscripten release the compiler is tested with. The object files the compiler writes
/// come from its own LLVM, and Emscripten's linker reads them, so a release older than the one
/// tested may lack what those files use.
const MIN_EMCC_VERSION: Version = Version::new(7, 0, 5);

/// Checks that `emcc` runs and is at least `MIN_EMCC_VERSION`, once per run of the compiler.
pub fn check_emcc_version() -> Result<(), Errors> {
    static CHECKED: OnceLock<Result<(), String>> = OnceLock::new();
    CHECKED
        .get_or_init(|| {
            let install_hint = format!(
                "HINT: Install Emscripten {} or later with emsdk, and run `emsdk_env.sh` so that \
                 `{}` is on the `PATH`.",
                MIN_EMCC_VERSION, EMCC
            );
            let output = Command::new(EMCC)
                .arg("--version")
                .output()
                .map_err(|e| format!("Failed to run `{}`: {}.\n{}", EMCC, e, install_hint))?;
            if !output.status.success() {
                return Err(format!(
                    "`{} --version` failed with {}:\n{}\n{}",
                    EMCC,
                    output.status,
                    String::from_utf8_lossy(&output.stderr).trim_end(),
                    install_hint
                ));
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let version = text
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .find_map(|word| Version::parse(word).ok())
                .ok_or_else(|| {
                    format!(
                        "Failed to read the version of `{}` from `{} --version`, which printed: {}",
                        EMCC, EMCC, text
                    )
                })?;
            if version < MIN_EMCC_VERSION {
                return Err(format!(
                    "`{}` is Emscripten {}, older than {}, which a build for WebAssembly needs.\n{}",
                    EMCC, version, MIN_EMCC_VERSION, install_hint
                ));
            }
            Ok(())
        })
        .clone()
        .map_err(Errors::from_msg)
}

/// The clang a sanitized build is compiled and linked by.
///
/// The instrumentation the code generator inserts calls into the sanitizer runtime, which is
/// distributed with clang. Taking the clang that sits beside the LLVM this compiler was built
/// against is what pairs the two: the instrumentation and the runtime answering it come from one
/// release.
pub(crate) fn clang_path() -> Result<PathBuf, Errors> {
    // `llvm-sys` names this after the LLVM release it links, which `Cargo.toml` pins through
    // inkwell's `llvm22-1` feature. Raising one without the other leaves this looking for a prefix
    // nothing sets, which is reported as an error.
    let Some(prefix) = option_env!("LLVM_SYS_221_PREFIX") else {
        return Err(Errors::from_msg(
            "This compiler was built without recording where its LLVM lives, so the clang a \
             sanitized build needs cannot be found. Build it with `LLVM_SYS_221_PREFIX` set."
                .to_string(),
        ));
    };
    let clang_beside_llvm = Path::new(prefix).join("bin").join("clang");
    if !clang_beside_llvm.exists() {
        return Err(Errors::from_msg(format!(
            "A sanitized build is compiled and linked by the clang beside the LLVM this compiler \
             was built against, and there is none at `{}`. The sanitizer runtime the \
             instrumentation calls into is distributed with clang, so the two have to come from \
             one release.",
            clang_beside_llvm.display()
        )));
    }
    Ok(clang_beside_llvm)
}

/// Runs a prepared C compiler command, passing on what it writes to standard error and reporting a
/// non-zero exit as a failure of `step`.
///
/// # Arguments
/// * `step` — what the invocation is for, as a verb phrase that completes "Failed to ...", so that
///   a failure says which of the build's several C compiler calls it was.
fn run_c_compiler(com: &mut Command, step: &str) -> Result<(), Errors> {
    let compiler = com.get_program().to_string_lossy().to_string();
    let output = com.output().map_err(|e| {
        Errors::from_msg(format!(
            "Failed to {}: could not run `{}`: {}.",
            step, compiler, e
        ))
    })?;
    if output.stderr.len() > 0 {
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
    }
    if !output.status.success() {
        // A process a signal ends carries no exit code, and `-1` stands for that case: the C
        // compiler crashed, or the system killed it under memory pressure.
        return Err(Errors::from_msg(format!(
            "Failed to {}: {} exited with code {}.",
            step,
            compiler,
            output.status.code().unwrap_or(-1)
        )));
    }
    Ok(())
}

/// The path `runtime.c` is written to and compiled at, which is the one it carries in the compiler's
/// tree.
const RUNTIME_SOURCE_PATH: &str = "runtime.c";

/// The text of `runtime.c`, carried in the compiler.
const RUNTIME_SOURCE: &str = include_str!("../fixstd/runtime.c");

/// Builds the runtime into an object file and answers where it is, reusing the object a previous
/// build compiled.
///
/// The object is named by the hash of the settings it is compiled under, so a setting this
/// compilation reads belongs in `Configuration::runtime_object_hash`.
///
/// The source is written into a directory of this build's own, so that builds running side by side
/// neither read nor overwrite each other's copies, and is compiled from inside it under the path it
/// carries in the compiler's tree. What the compiled object records as the file it came from is
/// therefore that path, the same in every build.
fn build_runtime_object(config: &Configuration) -> Result<PathBuf, Errors> {
    let object = PathBuf::from(INTERMEDIATE_PATH)
        .join(format!("fixruntime.{}.o", config.runtime_object_hash()));
    if object.exists() {
        return Ok(object);
    }

    let build_dir = PathBuf::from(INTERMEDIATE_PATH)
        .join(format!("runtime.{}", thread_rng().gen::<u64>().to_string()));
    fs::create_dir_all(&build_dir)
        .expect("Failed to create the directory the runtime is built in.");
    let source_path = build_dir.join(RUNTIME_SOURCE_PATH);
    fs::write(&source_path, RUNTIME_SOURCE).expect(&format!(
        "Failed to generate \"{}\"",
        source_path.to_string_lossy().to_string()
    ));

    // The compiler runs inside the build directory, so it is given the plain name of the object it
    // writes.
    let compiled_name = "runtime.o";
    let mut com = c_compiler_command(&config)?;
    com.current_dir(&build_dir);
    // The runtime is compiled optimized: it compiles in a few milliseconds, and a build reuses the
    // object a previous build of the same compiler wrote.
    com.arg("-O2")
        .arg("-ffunction-sections")
        .arg("-fdata-sections");
    // Keep frame pointers for better backtraces on macOS when backtrace is enabled
    if config.no_elim_frame_pointers() {
        com.arg("-fno-omit-frame-pointer");
    }
    com.arg("-o")
        .arg(compiled_name)
        .arg("-c")
        .arg(RUNTIME_SOURCE_PATH);
    for m in config.runtime_c_macros() {
        com.arg(format!("-D{}", m));
    }
    if matches!(config.output_file_type, OutputFileType::DynamicLibrary) {
        com.arg("-fPIC");
    }
    if let Err(errors) = run_c_compiler(&mut com, "compile the runtime") {
        // The source is this build's copy, which a failed compilation is as done with as a
        // finished one. A directory that resists removal is left where it is, since the
        // compilation's own failure is what the build reports.
        let _ = remove_inside_dot_fixlang(&build_dir);
        return Err(errors);
    }

    let compiled_path = build_dir.join(compiled_name);
    fs::rename(&compiled_path, &object).expect(&format!(
        "Failed to rename \"{}\" to \"{}\"",
        compiled_path.to_string_lossy().to_string(),
        object.to_string_lossy().to_string()
    ));
    remove_inside_dot_fixlang(&build_dir)?;
    Ok(object)
}

/// `path` written so that the C compiler reads it as the path of a file. A relative path gets `./`
/// in front, so that the compiler reads neither one starting with `-` as an option nor one starting
/// with `@` as a file of further options.
///
/// # Examples
/// `file_operand("-helper.o")` is `./-helper.o`, and `file_operand("/lib/a.o")` is `/lib/a.o`.
fn file_operand(path: &Path) -> PathBuf {
    Path::new(".").join(path)
}

/// Builds the program specified in the configuration, linking the object files and the runtime into
/// the output file.
pub fn build(config: &Configuration) -> Result<(), Errors> {
    assert!(config.subcommand.build_binary());

    let out_path = config.get_output_file_path();
    config.check_output_files_are_distinct(&out_path)?;

    let mut program = elaborate_via_config(&config)?;
    if let Some(generated_sources) = &config.generated_sources {
        program
            .deferred_errors
            .retain_warnings(|warning| generated_sources.reports_warning(warning));
    }
    program.flush_warnings_to_stderr();
    // Surface any errors that were deferred to the diagnostic stage —
    // most importantly, deprecation diagnostics promoted to errors by
    // `--deny-deprecated`.
    program.deferred_errors.to_result()?;
    program.check_multi_threading_requirement(&config)?;
    let obj_files = build_object_files(program, &config)?;

    let mut library_search_path_opts: Vec<String> = vec![];
    for path in &config.library_search_paths {
        library_search_path_opts.push(format!("-L{}", path.to_str().unwrap()));
    }
    let mut libs_opts = vec![];
    let mut has_warned_on_mac = false;
    for (lib_name, link_type) in &config.libraries_to_link() {
        if config.target() == BuildTarget::Wasm32Emscripten {
            // `emcc` links the static archive of a library whatever the link type names.
        } else if OS != "macos" {
            match link_type {
                LinkType::Static => libs_opts.push("-Wl,-Bstatic".to_string()),
                LinkType::Dynamic => libs_opts.push("-Wl,-Bdynamic".to_string()),
            }
        } else {
            if !has_warned_on_mac {
                info_msg("On MacOS, it is not possible to specify whether a library should be dynamically or statically linked. \
                If a dynamic library and a static library with the same name exist, the unintended one may be used.");
                has_warned_on_mac = true;
            }
        }
        libs_opts.push(format!("-l{}", lib_name));
    }
    for ld_flag in &config.ld_flags {
        libs_opts.push(ld_flag.clone());
    }

    let runtime_obj_path = build_runtime_object(&config)?;

    let mut com = c_compiler_command(&config)?;
    com.arg("-Wno-unused-command-line-argument");
    match config.target() {
        BuildTarget::Host => {
            if matches!(config.output_file_type, OutputFileType::DynamicLibrary) {
                com.arg("-shared");
            } else {
                com.arg("-no-pie");
            }
            if OS == "macos" {
                com.arg("-Wl,-dead_strip");
            } else {
                com.arg("-Wl,--gc-sections");
            }
        }
        BuildTarget::Wasm32Emscripten => {
            com.args(wasm_link_flags(config));
        }
    }
    com.arg("-o").arg(file_operand(&out_path));

    let mut obj_paths = obj_files.obj_paths;
    obj_paths.extend(config.object_files.iter().cloned());
    obj_paths.push(runtime_obj_path);
    for obj_path in obj_paths {
        com.arg(file_operand(&obj_path));
    }
    com.args(library_search_path_opts).args(libs_opts);
    run_c_compiler(&mut com, "link the output file").map_err(|errors| {
        let may_link_foreign_code = !config.object_files.is_empty()
            || !config.linked_libraries.is_empty()
            || !config.ld_flags.is_empty();
        if config.target() != BuildTarget::Wasm32Emscripten || !may_link_foreign_code {
            return errors;
        }
        Errors::from_msg(format!(
            "{}.\n\
             HINT: If the linker does not accept an object file or a library, compile it with \
             `{}`. See \"Settings for each target\" in Document.md.",
            errors.messages(),
            EMCC
        ))
    })
}

/// The flags emcc links a program for WebAssembly with, beside the object files and the output
/// path.
fn wasm_link_flags(config: &Configuration) -> Vec<String> {
    let wasm_output = config.wasm_output();
    let mut flags = vec![
        // The optimization of the JavaScript and of the `.wasm` file the link writes. Below
        // `-O1`, the JavaScript also checks how the program uses the runtime, which helps to debug
        // it.
        match config.fix_opt_level() {
            FixOptimizationLevel::None => "-O0",
            FixOptimizationLevel::Basic => "-O1",
            FixOptimizationLevel::Max | FixOptimizationLevel::Experimental => "-O2",
        }
        .to_string(),
        // What is written beside the `.wasm` file, named by its format, so that `-o` names the file
        // as it is given whatever its extension.
        format!(
            "--oformat={}",
            match wasm_output {
                WasmOutput::Node | WasmOutput::Js => "js",
                WasmOutput::Html => "html",
            }
        ),
        // Run by Node, the program has the environment variables of the Node process, as a native
        // program has those of its process. In a web browser, it has the values Emscripten gives.
        "-sNODE_HOST_ENV=1".to_string(),
        // The memory grows as the program allocates, as a native process's does. Without this, the
        // program has the 16 MiB it starts with.
        "-sALLOW_MEMORY_GROWTH=1".to_string(),
        // The stack a native program usually has for its main thread. Without this, the program has
        // 64 KiB.
        "-sSTACK_SIZE=8MB".to_string(),
        // An allocation the memory cannot supply aborts the program. Address 0 is memory a program
        // for WebAssembly can write, so the null `malloc` answers otherwise would not fault.
        "-sABORTING_MALLOC=1".to_string(),
        // The program ends when `main` returns, flushing standard output and handing Node the exit
        // status, as a native program does.
        "-sEXIT_RUNTIME=1".to_string(),
    ];
    if config.debug_info {
        // Without this, the link drops the debug information the object files carry.
        flags.push("-g".to_string());
    }
    if wasm_output == WasmOutput::Node {
        // The program reads and writes the files of the machine through Node.
        flags.push("-sNODERAWFS=1".to_string());
        // Without this, emcc gives a program that opens no file a standard output that writes whole
        // lines of text: it adds a newline to an unfinished line and replaces bytes that are not
        // UTF-8.
        flags.push("-sFORCE_FILESYSTEM=1".to_string());
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::{RUNTIME_SOURCE, RUNTIME_SOURCE_PATH};
    use std::fs;
    use std::process::Command;
    use tempfile::tempdir;

    /// Every name the runtime's objects define for the linker begins with `fixruntime_`, a prefix
    /// `FFI_EXPORT` rejects. So the runtime's names never meet a name a program or a library it
    /// links defines.
    #[test]
    fn test_runtime_defines_only_fixruntime_names() {
        let build_dir = tempdir().expect("failed to create a temporary directory");
        fs::write(build_dir.path().join(RUNTIME_SOURCE_PATH), RUNTIME_SOURCE).unwrap();
        let object = "runtime.o";
        let output = Command::new("gcc")
            .current_dir(build_dir.path())
            .args(["-O2", "-c", "-o", object, RUNTIME_SOURCE_PATH])
            .output()
            .expect("failed to run gcc");
        assert!(
            output.status.success(),
            "gcc failed on {}: {}",
            RUNTIME_SOURCE_PATH,
            String::from_utf8_lossy(&output.stderr)
        );
        let output = Command::new("nm")
            .current_dir(build_dir.path())
            .args(["-g", object])
            .output()
            .expect("failed to run nm");
        assert!(output.status.success(), "nm failed on {}", object);
        // Each line of `nm -g` is an address, a letter for the kind of the symbol and its name;
        // an undefined symbol has no address and the letter `U`. Mach-O puts `_` before a C name.
        let defined: Vec<String> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(
                |line| match line.split_whitespace().collect::<Vec<_>>()[..] {
                    [_, kind, name] if kind != "U" => Some(name.to_string()),
                    _ => None,
                },
            )
            .collect();
        assert!(!defined.is_empty(), "nm found no name {} defines", object);
        let foreign: Vec<&String> = defined
            .iter()
            .filter(|name| {
                let name = if cfg!(target_os = "macos") {
                    name.strip_prefix('_').unwrap_or(name)
                } else {
                    name
                };
                !name.starts_with("fixruntime_")
            })
            .collect();
        assert!(
            foreign.is_empty(),
            "{} defines names without the `fixruntime_` prefix: {:?}",
            object,
            foreign
        );
    }
}
