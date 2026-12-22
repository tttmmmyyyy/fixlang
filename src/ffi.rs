//! The C side of the FFI boundary: the type of a C function, and how a Fix value crosses to it.
//!
//! A program describes a C function in two ways — an `FFI_CALL` declares one it calls, and an
//! `FFI_EXPORT` defines one it offers — and the compiler describes the entry point it writes. All
//! three reach the module as one function, so `CSignature` is what they have to agree on and
//! `CSignature::get_or_declare_in_module` is where they meet.

use crate::ast::export_statement::ExportedFunctionType;
use crate::ast::name::Name;
use crate::ast::types::{tycon, TyCon, TypeNode};
use crate::constants::{
    C_CHAR_NAME, C_DOUBLE_NAME, C_FLOAT_NAME, C_INT_NAME, C_LONG_LONG_NAME, C_LONG_NAME,
    C_SHORT_NAME, C_SIZE_T_NAME, C_UNSIGNED_CHAR_NAME, C_UNSIGNED_INT_NAME,
    C_UNSIGNED_LONG_LONG_NAME, C_UNSIGNED_LONG_NAME, C_UNSIGNED_SHORT_NAME, F32_NAME, F64_NAME,
    I16_NAME, I32_NAME, I64_NAME, I8_NAME, PTR_NAME, U16_NAME, U32_NAME, U64_NAME, U8_NAME,
};
use crate::fixstd::builtin::{I32_TYPE, PTR_TYPE};
use crate::generator::Generator;
use crate::object::int_type_of_bits;
use crate::target_triple::{
    architecture_name_of_target, architecture_of_target, pointer_bits_of_target, target_is_cygwin,
    target_is_darwin, target_is_uefi, target_is_windows, Architecture,
};
use inkwell::attributes::AttributeLoc;
use inkwell::context::Context;
use inkwell::types::{BasicMetadataTypeEnum, BasicType, BasicTypeEnum};
use inkwell::values::{BasicValueEnum, FunctionValue};
use inkwell::AddressSpace;
use std::fmt;
use std::sync::Arc;

/// How C carries a value: everything the declaration of a C function exchanging it says about it.
///
/// Two types of one shape are one C type, so a signature written with either declares the same
/// function. `I64` and `U64` share a shape: a value that fills its register travels the same way
/// whichever sign the reader gives the bits. `I8` and `U8` do not, since a narrow integer is widened
/// according to its sign — by C's default argument promotions on every target, and at every call on
/// a target whose ABI extends it — so the two are different C types on every target.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CTypeShape {
    /// An integer of this width in bits, carrying the extension its width earns it.
    Integer {
        /// The width of the C integer type: 8, 16, 32 or 64.
        bits: u32,
        /// How a value of this width is widened to the unit a C signature carries an integer in, and
        /// `None` at a width that fills the unit.
        extension: Option<CIntegerExtension>,
    },
    /// C's `float`.
    Float32,
    /// C's `double`.
    Float64,
    /// A pointer, which C carries as one address whatever it points at.
    Pointer,
}

/// How the bits above an integer narrower than the 32-bit unit the ABI carries it in are filled.
///
/// An ABI that extends a narrow integer at a call has the caller fill them for an argument and the
/// callee for a result, and lets the other side read the whole unit on that promise; one that does
/// not leaves them unspecified and has the reader narrow the value itself.
/// `c_abi_extends_narrow_integers` says which of the two a target follows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CIntegerExtension {
    /// Copies of the value's sign bit fill the bits above it.
    Sign,
    /// Zeroes fill the bits above the value.
    Zero,
}

impl CIntegerExtension {
    /// The name of the LLVM attribute carrying this extension.
    pub fn attribute_name(self) -> &'static str {
        match self {
            CIntegerExtension::Sign => "signext",
            CIntegerExtension::Zero => "zeroext",
        }
    }
}

/// Whether the C ABI of `triple` extends an integer narrower than `C_INTEGER_UNIT_BITS` at a call, so
/// that a declaration of a C function carries `signext` or `zeroext` on each such parameter and
/// result.
///
/// The rule is clang's. x86-64 extends, and clang puts the attributes on its declarations, except on
/// Windows, whose x64 ABI leaves the bits to the reader. AArch64 extends on Apple's operating
/// systems, and AAPCS64 on every other one leaves the bits to the reader, where clang puts none.
/// WebAssembly extends to the 32 bits of its integer values. A declaration that promises the
/// extension where the ABI does not make it reads the whole unit: a C function returning
/// `(int8_t)3000`, which is -72, hands Fix 3000.
///
/// Any other architecture gets no attribute. Fix then narrows every value it reads, which is correct
/// under either kind of ABI, but hands C an argument or a result with the bits above it unfilled,
/// which an ABI that extends reads wrong. RISC-V 64 is one such ABI, and it extends to 64 bits, wider
/// than `C_INTEGER_UNIT_BITS`; supporting it means an entry here and a wider unit.
///
/// # Examples
/// `x86_64-unknown-linux-gnu`, `arm64-apple-darwin23.0.0` and `wasm32-unknown-emscripten` extend;
/// `aarch64-unknown-linux-gnu` does not.
pub fn c_abi_extends_narrow_integers(triple: &str) -> bool {
    match architecture_of_target(triple) {
        Architecture::X86_64 => !target_is_windows(triple),
        Architecture::AArch64 => target_is_darwin(triple),
        Architecture::Wasm32 => true,
        Architecture::Other => false,
    }
}

/// The unit a C signature carries an integer in. An integer narrower than this width travels in the
/// low bits of the unit, and C's default argument promotions widen such an integer to this width on
/// the way through `...`.
///
/// The width holds for the targets Fix builds for; an ABI that extends a 32-bit integer to the width
/// of a register — RISC-V 64 does — raises it.
const C_INTEGER_UNIT_BITS: u32 = 32;

/// The C numeric types of a target: the width of each in bits, and the sign of plain `char`.
///
/// They decide which Fix type each `Std::FFI` alias such as `CInt` is, so they reach the elaborated
/// program without passing through any source; `Configuration::elaboration_hash` carries them for
/// that reason.
#[derive(Clone)]
pub struct CNumericTypes {
    /// Whether plain `char` is signed. `unsigned char` is unsigned on every target.
    pub char_is_signed: bool,
    /// The width of `char` and of `unsigned char`, which is also the unit C measures a type's size
    /// in.
    pub char_bits: usize,
    /// The width of `short` and of `unsigned short`.
    pub short_bits: usize,
    /// The width of `int` and of `unsigned int`.
    pub int_bits: usize,
    /// The width of `long` and of `unsigned long`.
    pub long_bits: usize,
    /// The width of `long long` and of `unsigned long long`.
    pub long_long_bits: usize,
    /// The width of `size_t`, which is unsigned.
    pub size_t_bits: usize,
    /// The width of `float`.
    pub float_bits: usize,
    /// The width of `double`.
    pub double_bits: usize,
}

impl CNumericTypes {
    /// The C numeric types of `triple`, by clang's rules.
    ///
    /// The C ABIs of the targets the compiler builds for differ in three places only: the width of
    /// `long` (`c_long_bits_of_target`), the width of `size_t`, which is that of a pointer, and the
    /// sign of plain `char` (`c_plain_char_is_signed`). Every other type has the same width on all
    /// of them.
    ///
    /// # Examples
    /// `x86_64-unknown-linux-gnu` has a signed `char`, a 64-bit `long` and a 64-bit `size_t`,
    /// `aarch64-unknown-linux-gnu` an unsigned `char` and 64-bit `long` and `size_t`,
    /// `x86_64-pc-windows-msvc` a signed `char` and a 32-bit `long`, and
    /// `wasm32-unknown-emscripten` a signed `char` and 32-bit `long` and `size_t`.
    pub fn of_target(triple: &str) -> Self {
        CNumericTypes {
            char_is_signed: c_plain_char_is_signed(triple),
            char_bits: 8,
            short_bits: 16,
            int_bits: 32,
            long_bits: c_long_bits_of_target(triple),
            long_long_bits: 64,
            size_t_bits: pointer_bits_of_target(triple),
            float_bits: 32,
            double_bits: 64,
        }
    }

    /// The C numeric types, each paired with the sign and the bit width of the Fix type it is an
    /// alias of. Those two spell the name of a `Std` type, which must be one of `C_SCALAR_TYPES`,
    /// the types `TyCon::get_c_type` can map.
    pub fn get_c_types(&self) -> Vec<(&str, &str, usize)> {
        vec![
            (
                C_CHAR_NAME,
                if self.char_is_signed { "I" } else { "U" },
                self.char_bits,
            ),
            (C_UNSIGNED_CHAR_NAME, "U", self.char_bits),
            (C_SHORT_NAME, "I", self.short_bits),
            (C_UNSIGNED_SHORT_NAME, "U", self.short_bits),
            (C_INT_NAME, "I", self.int_bits),
            (C_UNSIGNED_INT_NAME, "U", self.int_bits),
            (C_LONG_NAME, "I", self.long_bits),
            (C_UNSIGNED_LONG_NAME, "U", self.long_bits),
            (C_LONG_LONG_NAME, "I", self.long_long_bits),
            (C_UNSIGNED_LONG_LONG_NAME, "U", self.long_long_bits),
            (C_SIZE_T_NAME, "U", self.size_t_bits),
            (C_FLOAT_NAME, "F", self.float_bits),
            (C_DOUBLE_NAME, "F", self.double_bits),
        ]
    }
}

impl fmt::Display for CNumericTypes {
    /// Each C numeric type with the Fix type it is an alias of, written out, so that types
    /// differing anywhere produce different text.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self
            .get_c_types()
            .iter()
            .map(|(name, sign, bits)| format!("{}: {}{}", name, sign, bits))
            .collect::<Vec<_>>()
            .join(", ");
        write!(f, "{}", text)
    }
}

/// Whether plain `char` is signed on `triple`, by clang's rule.
///
/// C leaves the sign to the ABI. Among the targets with 64-bit pointers, these make it unsigned:
/// AArch64 of either byte order and 64-bit big-endian PowerPC, except on Apple's operating systems
/// and, for AArch64, on Windows; and on every operating system, 64-bit little-endian PowerPC,
/// RISC-V 64 of either byte order and SystemZ. Every other one makes it signed. The one target with
/// 32-bit pointers the compiler builds for, WebAssembly, makes it signed.
///
/// # Examples
/// `x86_64-unknown-linux-gnu`, `arm64-apple-darwin23.0.0` and `wasm32-unknown-emscripten` have a
/// signed `char`; `aarch64-unknown-linux-gnu` and `powerpc64le-unknown-linux-gnu` an unsigned one.
fn c_plain_char_is_signed(triple: &str) -> bool {
    let architecture_name = architecture_name_of_target(triple);
    if architecture_of_target(triple) == Architecture::AArch64 || architecture_name == "aarch64_be"
    {
        return target_is_darwin(triple) || target_is_windows(triple);
    }
    match architecture_name.as_str() {
        "powerpc64" | "ppc64" | "ppu" => target_is_darwin(triple),
        "powerpc64le" | "ppc64le" | "riscv64" | "riscv64be" | "s390x" | "systemz" => false,
        _ => true,
    }
}

/// The width of `long` in bits on `triple`, by clang's rule.
///
/// A target with 32-bit pointers follows ILP32, where `long` is 32 bits wide. Among the targets with
/// 64-bit pointers, Windows and UEFI follow LLP64, where `long` is 32 bits wide, and every other
/// target follows LP64, where it is 64 bits wide; Cygwin on x86-64 is one of them, though LLVM names
/// its operating system `windows`.
///
/// # Examples
/// `wasm32-unknown-emscripten`, `x86_64-pc-windows-msvc` and `x86_64-unknown-uefi` give 32;
/// `x86_64-unknown-linux-gnu` and `x86_64-pc-cygwin` give 64.
fn c_long_bits_of_target(triple: &str) -> usize {
    if pointer_bits_of_target(triple) == 32 {
        return 32;
    }
    let x86_64_cygwin =
        architecture_of_target(triple) == Architecture::X86_64 && target_is_cygwin(triple);
    if (target_is_windows(triple) && !x86_64_cygwin) || target_is_uefi(triple) {
        32
    } else {
        64
    }
}

/// How a Fix type constructor crosses to C.
impl TyCon {
    /// The shape of the C type this type constructor stands for.
    /// `()` is C's `void`, which carries no value, so it has no shape.
    ///
    /// An integer narrower than 32 bits travels in the low bits of a register and is widened by the
    /// extension its sign asks for; one that fills the register needs none, which is what lets a
    /// program read the same C function's result as `I64` in one place and as `U64` in another.
    pub fn c_type_shape(self: &TyCon) -> Option<CTypeShape> {
        if self.is_unit() {
            return None;
        }
        assert!(
            self.is_c_scalar(),
            "call c_type_shape for {}",
            self.to_string()
        );
        let integer = |bits| CTypeShape::Integer {
            bits,
            extension: if bits < C_INTEGER_UNIT_BITS {
                Some(if self.is_signed_integer() {
                    CIntegerExtension::Sign
                } else {
                    CIntegerExtension::Zero
                })
            } else {
                None
            },
        };
        Some(match self.name.name.as_str() {
            I8_NAME | U8_NAME => integer(8),
            I16_NAME | U16_NAME => integer(16),
            I32_NAME | U32_NAME => integer(32),
            I64_NAME | U64_NAME => integer(64),
            F32_NAME => CTypeShape::Float32,
            F64_NAME => CTypeShape::Float64,
            PTR_NAME => CTypeShape::Pointer,
            // `C_SCALAR_TYPES` gained a type that this mapping does not cover.
            name => unreachable!("no C type for `{}`", name),
        })
    }

    /// The extension a value of this type is widened with crossing to C, and `None` for a value that
    /// needs none: a wide integer, a floating point number, a pointer, and `()`.
    pub fn c_integer_extension(self: &TyCon) -> Option<CIntegerExtension> {
        match self.c_type_shape()? {
            CTypeShape::Integer { extension, .. } => extension,
            CTypeShape::Float32 | CTypeShape::Float64 | CTypeShape::Pointer => None,
        }
    }

    /// How a C declaration spells the type this type constructor stands for.
    ///
    /// An integer is written in the fixed-width name `<stdint.h>` gives it, since the width is what
    /// the Fix type fixes and the spelling C would otherwise use — `int`, `long` — is a different
    /// width on a different target.
    ///
    /// # Examples
    /// `I32` is written `int32_t`, `U8` is `uint8_t`, `Ptr` is `void *`, and `()` is `void`.
    pub fn c_type_name(self: &TyCon) -> String {
        if self.is_unit() {
            return "void".to_string();
        }
        assert!(
            self.is_c_scalar(),
            "call c_type_name for {}",
            self.to_string()
        );
        match self.name.name.as_str() {
            I8_NAME => "int8_t",
            U8_NAME => "uint8_t",
            I16_NAME => "int16_t",
            U16_NAME => "uint16_t",
            I32_NAME => "int32_t",
            U32_NAME => "uint32_t",
            I64_NAME => "int64_t",
            U64_NAME => "uint64_t",
            F32_NAME => "float",
            F64_NAME => "double",
            PTR_NAME => "void *",
            // `C_SCALAR_TYPES` gained a type that this mapping does not cover.
            name => unreachable!("no C spelling for `{}`", name),
        }
        .to_string()
    }

    /// Convert `()`, `I8`, `Ptr`, etc. to the corresponding C type.
    /// `()` is C's `void`, which carries no value, so it maps to `None`.
    pub fn get_c_type<'c>(self: &TyCon, ctx: &'c Context) -> Option<BasicTypeEnum<'c>> {
        Some(match self.c_type_shape()? {
            CTypeShape::Integer { bits, .. } => int_type_of_bits(ctx, bits).as_basic_type_enum(),
            CTypeShape::Float32 => ctx.f32_type().as_basic_type_enum(),
            CTypeShape::Float64 => ctx.f64_type().as_basic_type_enum(),
            CTypeShape::Pointer => ctx.ptr_type(AddressSpace::from(0)).as_basic_type_enum(),
        })
    }
}

/// The type of a C function, as the Fix type constructors standing for the C types it exchanges.
///
/// A program describes a C function in two ways: an `FFI_CALL` declares one it calls, and an
/// `FFI_EXPORT` defines one it offers. Both descriptions of one name reach the module as a single
/// function, through which every call in the program goes, so they have to give one signature.
pub struct CSignature {
    /// The type of each parameter, in the order the C function takes them.
    pub param_tys: Vec<Arc<TyCon>>,
    /// The type of the result, the unit type where the C function returns nothing.
    pub ret_tycon: Arc<TyCon>,
    /// Whether the signature ends in `...`.
    pub is_var_args: bool,
}

/// The signature of the entry point the compiler generates: `int32_t (int32_t, void *)`, taking
/// `argc` and `argv` as the C runtime passes them.
///
/// The compiler writes this function's body, so it is the one C function a program describes without
/// naming it. A program that does name it — an `FFI_CALL` of `main`, which re-runs the program —
/// gives this signature, and `Program::validate_c_function_calls` reports one that gives another.
pub fn c_entry_point_signature() -> CSignature {
    CSignature {
        param_tys: vec![tycon(I32_TYPE.to_fullname()), tycon(PTR_TYPE.to_fullname())],
        ret_tycon: tycon(I32_TYPE.to_fullname()),
        is_var_args: false,
    }
}

impl CSignature {
    /// The signature an `FFI_CALL` writes for the function it calls.
    pub fn of_ffi_call(
        ret_tycon: &Arc<TyCon>,
        param_tys: &Vec<Arc<TyCon>>,
        is_var_args: bool,
    ) -> CSignature {
        CSignature {
            param_tys: param_tys.clone(),
            ret_tycon: ret_tycon.clone(),
            is_var_args,
        }
    }

    /// The signature of the C function generated for a value exported at `exported_ty`, whose every
    /// position `ExportedFunctionType::validate` has admitted as one the C ABI can carry.
    pub fn of_ffi_export(exported_ty: &ExportedFunctionType) -> CSignature {
        let boundary_tycon = |ty: &Arc<TypeNode>| {
            c_scalar_tycon(ty)
                .unwrap_or_else(|| panic!("`{}` reached an exported signature", ty.to_string()))
        };
        CSignature {
            param_tys: exported_ty.doms.iter().map(boundary_tycon).collect(),
            ret_tycon: if exported_ty.codom.is_unit() {
                exported_ty.codom.expect_toplevel_tycon()
            } else {
                boundary_tycon(&exported_ty.codom)
            },
            is_var_args: false,
        }
    }

    /// Whether this signature and `other` declare the same C function: the two describe every
    /// position the same way, down to what a declaration of it carries — `CTypeShape` holds which
    /// differences between two Fix types that is, and which it is not.
    pub fn agrees_with(&self, other: &CSignature) -> bool {
        self.is_var_args == other.is_var_args
            && self.param_tys.len() == other.param_tys.len()
            && self.ret_tycon.c_type_shape() == other.ret_tycon.c_type_shape()
            && (self.param_tys.iter())
                .zip(other.param_tys.iter())
                .all(|(a, b)| a.c_type_shape() == b.c_type_shape())
    }

    /// The function `name` of this signature in the module, declaring it where nothing declares it
    /// yet. Every description of one C name goes through here, which is what puts the calls a
    /// program makes and the definition it exports on one function.
    pub fn get_or_declare_in_module<'c, 'm>(
        &self,
        name: &Name,
        gc: &Generator<'c, 'm>,
    ) -> FunctionValue<'c> {
        if let Some(declared) = gc.module.get_function(name) {
            return declared;
        }
        let param_c_tys = self
            .param_tys
            .iter()
            .map(|param_ty| {
                // A parameter of type `()` is rejected where the signature is written: `void` is a
                // result alone.
                param_ty.get_c_type(gc.context).unwrap().into()
            })
            .collect::<Vec<BasicMetadataTypeEnum>>();
        let fn_ty = match self.ret_tycon.get_c_type(gc.context) {
            None => gc
                .context
                .void_type()
                .fn_type(&param_c_tys, self.is_var_args),
            Some(ret_c_ty) => ret_c_ty.fn_type(&param_c_tys, self.is_var_args),
        };
        let func = gc.module.add_function(name, fn_ty, None);
        assert_eq!(
            func.get_name().to_str().unwrap(),
            name,
            "the C function enters the module under the name it was given"
        );
        gc.add_c_integer_extension_attribute(func, AttributeLoc::Return, &self.ret_tycon);
        for (i, param_ty) in self.param_tys.iter().enumerate() {
            gc.add_c_integer_extension_attribute(func, AttributeLoc::Param(i as u32), param_ty);
        }
        func
    }

    /// The signature as a C declaration of the function `name` reads.
    ///
    /// # Examples
    /// A function of two arguments reads `int32_t c_pick(int32_t, int32_t)`, one of none
    /// `void c_now(void)`, and a variadic one `int32_t c_report(void *, ...)`.
    pub fn declaration_of(&self, name: &Name) -> String {
        let mut params = self
            .param_tys
            .iter()
            .map(|param_ty| param_ty.c_type_name())
            .collect::<Vec<_>>();
        if self.is_var_args {
            params.push("...".to_string());
        }
        // C writes the empty parameter list of a declaration as `(void)`.
        if params.is_empty() {
            params.push("void".to_string());
        }
        format!(
            "{} {}({})",
            self.ret_tycon.c_type_name(),
            name,
            params.join(", ")
        )
    }
}

/// The head of `ty` when a value of `ty` is a C scalar, and `None` otherwise.
///
/// A value with one scalar — an integer, a floating point number, or a pointer — is laid down
/// identically by Fix and by C. An aggregate is laid down differently: the C ABI classifies a
/// structure by its size and by the class of each of its eightbytes (System V AMD64), or by whether
/// it is a homogeneous floating-point aggregate (AAPCS64), and the shapes on which that agrees with
/// Fix's element-wise layout differ from target to target.
///
/// A boxed value is refused, although it is one pointer. In an exported signature, crossing as that
/// pointer would hand over a reference count that the signature does not show; a program converts
/// it with `Std::FFI::boxed_to_retained_ptr` and `boxed_from_retained_ptr`, which name the
/// transfer. Through the `...`, the call would hand C the first word of the heap block instead of
/// the address of it.
pub fn c_scalar_tycon(ty: &Arc<TypeNode>) -> Option<Arc<TyCon>> {
    ty.toplevel_tycon().filter(|head| head.is_c_scalar())
}

/// The message reporting that a value of `ty`, which is not a C scalar, cannot be exchanged with C at
/// the place `msg_head` names. For `Bool` and the 128-bit integers, the message says which type to
/// use instead, and leaves `advice` out.
///
/// # Arguments
/// * `msg_head` — the sentence naming the type and the place, without its closing period.
/// * `advice` — the sentences saying how to exchange a boxed value or an aggregate at that place.
pub fn non_c_scalar_msg(ty: &Arc<TypeNode>, msg_head: String, advice: &str) -> String {
    if ty.is_boolean() {
        return msg_head + ". Use `U8` or `CInt`, and convert it on the Fix side.";
    }
    if ty.is_128_bit_integer() {
        return unsupported_128_bit_integer_msg(&ty.to_string());
    }
    msg_head
        + ". FFI exchanges a value as an integer (`I8` to `I64`, `U8` to `U64`), a floating point number (`F32`, `F64`), or a pointer (`Ptr`). The C types in `Std::FFI` such as `CInt` are aliases of these. "
        + advice
}

/// The message reporting that `ty_name`, `I128` or `U128`, is written where FFI exchanges a value.
pub fn unsupported_128_bit_integer_msg(ty_name: &str) -> String {
    format!(
        "FFI does not support the 128-bit integer type `{}`.\n\
         HINT: pass the value as two `U64`s, its low and its high 64 bits.",
        ty_name
    )
}

/// The message reporting that a value of `ty` cannot be passed through the `...` of an `FFI_CALL`,
/// and `None` for a type that can.
///
/// A call hands a variadic argument to C as the one scalar the value is, and C's default argument
/// promotions are stated over C types, so the argument has to be a value C carries as one scalar. A
/// declared parameter is written as such a type; past the `...` the type comes from inference alone,
/// which is why this checks the type the argument was inferred to.
pub fn unpassable_variadic_type_msg(ty: &Arc<TypeNode>) -> Option<String> {
    if c_scalar_tycon(ty).is_some() {
        return None;
    }
    let msg_head = format!(
        "`{}` cannot be passed through the `...` of an `FFI_CALL`",
        ty.to_string()
    );
    if ty.is_string() {
        return Some(
            msg_head
                + ". Use `Std::String::borrow_c_str` to get a `Ptr` to its bytes, and pass that.",
        );
    }
    Some(non_c_scalar_msg(
        ty,
        msg_head,
        "To pass a boxed value, take a `Ptr` to it with `Std::FFI::boxed_to_retained_ptr` or `borrow_boxed`.",
    ))
}

/// Widen `val`, the value of Fix type `ty` a call has marshalled, the way C widens an argument going
/// through the `...`.
///
/// C's default argument promotions turn a `float` into a `double`, and widen an integer narrower
/// than `C_INTEGER_UNIT_BITS` to that width, filling the bits above the value the way its sign asks.
/// This is why a C function reads its variadic arguments as `double` and `int`: a narrower value
/// never arrives, so a call has to write the value the function reads. A value that already fills
/// that width is handed over as it stands.
pub fn promote_through_ellipsis<'c, 'm>(
    val: BasicValueEnum<'c>,
    ty: &Arc<TypeNode>,
    gc: &Generator<'c, 'm>,
) -> BasicValueEnum<'c> {
    let head = c_scalar_tycon(ty).unwrap_or_else(|| {
        panic!(
            "`{}` reached a variadic argument, which `Program::validate_c_function_calls` \
                 admits only as a C scalar",
            ty.to_string()
        )
    });
    match head
        .c_type_shape()
        .expect("a C scalar is carried by a C type")
    {
        CTypeShape::Integer {
            extension: Some(extension),
            ..
        } => {
            let unit_ty = int_type_of_bits(gc.context, C_INTEGER_UNIT_BITS);
            let val = val.into_int_value();
            let builder = gc.builder();
            match extension {
                CIntegerExtension::Sign => builder.build_int_s_extend(val, unit_ty, "promoted"),
                CIntegerExtension::Zero => builder.build_int_z_extend(val, unit_ty, "promoted"),
            }
            .unwrap()
            .into()
        }
        CTypeShape::Float32 => gc
            .builder()
            .build_float_ext(val.into_float_value(), gc.context.f64_type(), "promoted")
            .unwrap()
            .into(),
        CTypeShape::Integer {
            extension: None, ..
        }
        | CTypeShape::Float64
        | CTypeShape::Pointer => val,
    }
}

/// Assert that a value of Fix type `ty` travels as the one scalar the C type `c_ty` names, which is
/// what lets the generated function hand it to C as it stands.
///
/// Counting the parts alone would let an aggregate through, since a value too wide to split is
/// carried as one part holding the whole of it, and C would then be handed a structure whose layout
/// it classifies by its own rules. `c_scalar_tycon` admits nothing with either shape.
pub fn assert_crosses_as_c_type<'c, 'm>(
    c_ty: &Arc<TyCon>,
    ty: &Arc<TypeNode>,
    gc: &mut Generator<'c, 'm>,
) {
    let embedded_ty = ty.get_embedded_type(gc);
    let parts = gc.type_parts(embedded_ty);
    assert_eq!(
        parts.len(),
        1,
        "`{}` reached an exported signature, where a value has to be one scalar",
        ty.to_string()
    );
    assert_eq!(
        parts[0],
        c_ty.get_c_type(gc.context).unwrap(),
        "`{}` crosses as the C type `{}`, so the two lay it down alike",
        ty.to_string(),
        c_ty.to_string()
    );
}
