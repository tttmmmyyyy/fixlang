//! The parts of an LLVM target triple, `<architecture>-<vendor>-<operating system>[-<environment>]`,
//! that decide how the compiler meets a target's ABI.
//!
//! A triple is read after LLVM normalizes it. The default triple of an LLVM build is the one it was
//! configured with, as given, and a triple in the GNU form such as `aarch64-linux-gnu` leaves the
//! vendor out. Normalization puts each part at its position, filling a missing one with `unknown`.
//! It keeps each part's spelling, so the names below are the spellings LLVM's `Triple` parses into
//! one architecture or one operating system.

use crate::error::Errors;
use inkwell::targets::{TargetMachine, TargetTriple};
use std::fmt;

/// The triple of WebAssembly linked by Emscripten, which runs in a web browser and in Node. The
/// field `wasm32_unknown_emscripten` of `ProjectFileBuild` reads the section of this name.
pub const WASM32_EMSCRIPTEN_TRIPLE: &str = "wasm32-unknown-emscripten";

/// A target the compiler can build a program for. The code the compiler generates and the C
/// numeric types the program is checked against both follow its triple.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BuildTarget {
    /// The machine the compiler runs on, named by the default triple of the LLVM it links.
    #[default]
    Host,
    /// WebAssembly linked by Emscripten (`WASM32_EMSCRIPTEN_TRIPLE`).
    Wasm32Emscripten,
}

impl BuildTarget {
    /// The target a triple written by the user names. It accepts `WASM32_EMSCRIPTEN_TRIPLE` alone,
    /// spelled exactly; a build that names no triple has the host as its target.
    pub fn from_triple(triple: &str) -> Result<BuildTarget, Errors> {
        if triple == WASM32_EMSCRIPTEN_TRIPLE {
            Ok(BuildTarget::Wasm32Emscripten)
        } else {
            Err(Errors::from_msg(format!(
                "The target `{}` is not supported.\n\
                 HINT: The supported target is `{}`. Leave the target unset to build for this \
                 machine.",
                triple, WASM32_EMSCRIPTEN_TRIPLE
            )))
        }
    }

    /// The CPU model the code for this target is generated for, or `None` for the host, whose
    /// model is read from the machine (`HostCpu`).
    pub fn cpu_name(&self) -> Option<&'static str> {
        match self {
            BuildTarget::Host => None,
            BuildTarget::Wasm32Emscripten => Some("generic"),
        }
    }

    /// The features, in the form LLVM reads, the code for this target is generated with, or `None`
    /// for the host, whose features are read from the machine (`HostCpu`).
    pub fn cpu_features(&self) -> Option<&'static str> {
        match self {
            BuildTarget::Host => None,
            BuildTarget::Wasm32Emscripten => Some("+tail-call"),
        }
    }

    /// The most bytes one allocation may ask the target's `malloc` for: the widest byte count for
    /// which a `malloc` that cannot supply it is sure to end the program (`build_malloc`).
    pub fn max_allocation_bytes(&self) -> u64 {
        match self {
            // A null answer ends the program whatever the byte count was, so every byte count that
            // does not wrap is within the bound.
            BuildTarget::Host => u64::MAX,
            // The `malloc` of Emscripten aborts the program when the memory cannot grow, and answers
            // null, where the program goes on running, when the end of the memory in use plus the
            // request passes 4 GiB. The memory grows to 2 GiB, so a request that `malloc` rounds up
            // to less than 2 GiB never passes it. The 128 KiB below 2 GiB are room for that rounding,
            // which is to 64 KiB, and the memory has no more to supply: the program's stack and data
            // take part of it.
            BuildTarget::Wasm32Emscripten => (2 << 30) - (128 << 10),
        }
    }

    /// The triple of this target.
    pub fn triple(&self) -> TargetTriple {
        match self {
            BuildTarget::Host => TargetMachine::get_default_triple(),
            BuildTarget::Wasm32Emscripten => TargetTriple::create(WASM32_EMSCRIPTEN_TRIPLE),
        }
    }
}

impl fmt::Display for BuildTarget {
    /// The triple of the target.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.triple().as_str().to_string_lossy())
    }
}

/// The architectures whose ABI the compiler knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Architecture {
    /// x86-64, which LLVM names `x86_64`, `amd64` or `x86_64h`.
    X86_64,
    /// 64-bit ARM, which LLVM names `aarch64`, `arm64`, or a variant of either: `aarch64_lfi`,
    /// `arm64e` or `arm64ec`.
    AArch64,
    /// WebAssembly with 32-bit pointers, which LLVM names `wasm32`.
    Wasm32,
    /// Any other architecture.
    Other,
}

/// The architecture a target triple names.
///
/// # Examples
/// `x86_64-unknown-linux-gnu` names `X86_64`, and both `aarch64-unknown-linux-gnu` and
/// `arm64-apple-darwin23.0.0` name `AArch64`.
pub fn architecture_of_target(triple: &str) -> Architecture {
    match normalized_part(triple, 0).as_str() {
        "x86_64" | "amd64" | "x86_64h" => Architecture::X86_64,
        "aarch64" | "aarch64_lfi" | "arm64" | "arm64e" | "arm64ec" => Architecture::AArch64,
        "wasm32" => Architecture::Wasm32,
        _ => Architecture::Other,
    }
}

/// The width of a pointer in bits on a target triple: 32 on `Wasm32`, and 64 on every other target
/// Fix builds for.
pub fn pointer_bits_of_target(triple: &str) -> usize {
    match architecture_of_target(triple) {
        Architecture::Wasm32 => 32,
        Architecture::X86_64 | Architecture::AArch64 | Architecture::Other => 64,
    }
}

/// Whether a target triple names one of Apple's operating systems, the ones LLVM calls Darwin.
///
/// # Examples
/// `arm64-apple-darwin23.0.0` and `arm64-apple-ios17.0` do; `aarch64-unknown-linux-gnu` and
/// `aarch64-apple-none-macho` do not.
pub fn target_is_darwin(triple: &str) -> bool {
    let os = normalized_part(triple, 2);
    [
        "darwin",
        "macos",
        "ios",
        "tvos",
        "watchos",
        "driverkit",
        "xros",
        "visionos",
        "bridgeos",
    ]
    .iter()
    .any(|name| os.starts_with(name))
}

/// Whether a target triple names Windows.
///
/// # Examples
/// `x86_64-pc-windows-msvc` and `x86_64-w64-windows-gnu` do; `x86_64-unknown-linux-gnu` does not.
pub fn target_is_windows(triple: &str) -> bool {
    let os = normalized_part(triple, 2);
    os.starts_with("windows") || os.starts_with("win32")
}

/// Whether a target triple names Cygwin, whose environment LLVM names `cygnus` under the operating
/// system `windows`.
///
/// # Examples
/// `x86_64-pc-cygwin` and `x86_64-pc-windows-cygnus` do; `x86_64-w64-mingw32` does not.
pub fn target_is_cygwin(triple: &str) -> bool {
    normalized_part(triple, 3).starts_with("cygnus")
}

/// Whether a target triple names UEFI firmware as its operating system.
///
/// # Examples
/// `x86_64-unknown-uefi` does; `x86_64-pc-windows-msvc` does not.
pub fn target_is_uefi(triple: &str) -> bool {
    normalized_part(triple, 2).starts_with("uefi")
}

/// The architecture part of a target triple, spelled as the triple spells it, for a rule that tells
/// apart architectures `Architecture` gathers into `Other`.
///
/// # Examples
/// `powerpc64le-linux-gnu` gives `powerpc64le`, and `arm64-apple-darwin23.0.0` gives `arm64`.
pub fn architecture_name_of_target(triple: &str) -> String {
    normalized_part(triple, 0)
}

/// The part at `index` of a target triple after LLVM normalizes it, and the empty string where the
/// triple has fewer parts, as a triple of an architecture alone does.
fn normalized_part(triple: &str, index: usize) -> String {
    let normalized = TargetMachine::normalize_triple(&TargetTriple::create(triple));
    normalized
        .as_str()
        .to_string_lossy()
        .split('-')
        .nth(index)
        .unwrap_or("")
        .to_string()
}
