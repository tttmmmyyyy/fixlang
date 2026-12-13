//! The type-based alias analysis metadata the generated code carries.
//!
//! LLVM has no way to tell a boxed object's reference count from the value the object holds: both
//! are reached through pointers a program loaded from somewhere. A reference count written between
//! two reads of a field therefore reaches, as far as LLVM knows, the field itself, and the second
//! read has to happen again.
//!
//! A `!tbaa` tag on a load or a store names the region of memory that access reaches, and LLVM
//! takes two accesses naming different regions never to reach the same byte. That is what leaves
//! the field where the reader already has it.
//!
//! Every access the code generator emits reaches memory laid out as a Fix value, which is why each
//! one names a region. An address the program itself computed becomes such memory only through
//! `Std::FFI::boxed_from_retained_ptr` and `Std::FFI::unpack_from_thread`, and these operations
//! require the address to have been made from a value of the type it is read back as.

use inkwell::context::Context;
use inkwell::values::{InstructionValue, MetadataValue};

/// The region of memory a load or store the code generator emits reaches.
///
/// The regions partition the memory the generated code touches: every byte a tagged access reaches
/// belongs to one of them, and no byte belongs to two. LLVM reads the tags as that promise, and
/// reorders two accesses the moment their regions differ.
///
/// A bulk transfer carries no region, and so reaches every one of them: the transfer that moves an
/// `#ArrayStorage` into a new block covers the control block and the elements together, and those
/// lie in two regions at once.
///
/// A region can be no finer than the granularity at which the generated code reuses memory, since a
/// byte written again as a value of another type would belong to two regions. The regions here
/// stand under every in-place update the code makes: writing an array element or a field of a
/// unique object leaves the control block a control block. Splitting `Data` along the types of Fix
/// values meets this where a union's payload is concerned, whose variants share one byte range.
#[derive(Clone, Copy)]
pub enum MemoryRegion {
    /// The reference count of a boxed object.
    Refcnt,
    /// The `RefcntState` of a boxed object, which says how its reference count is maintained.
    RefcntState,
    /// How far a boxed object sits above the base of its allocation.
    AllocOffset,
    /// Every byte outside a boxed object's control block and an out-pointer buffer: the fields of an
    /// object, the elements of an array, a union's tag and payload, the storage of a global, any
    /// other stack slot the compiler allocated, the array of arguments the C runtime hands the
    /// program.
    ///
    /// One region covers them all, so a value written under one LLVM type and read back under
    /// another — a union's payload buffer, `Generator::bit_cast` — stays a pair of accesses that
    /// LLVM takes to reach the same byte.
    Data,
    /// The buffer a call's wide result is written through (see `Generator::out_pointer_buffer_type`),
    /// together with the argument that travels in place through it (see
    /// `Generator::in_out_param_index`).
    ///
    /// A buffer is a stack slot of the frame that makes the call, and an out-pointer an ancestor
    /// passes on names a slot of that ancestor's frame, so no buffer lies in a boxed object, an
    /// array, or a global. That is what keeps a loop writing a result field by field apart from
    /// the array elements it reads: LLVM cannot always tell the buffer from an element by tracing
    /// the two pointers, and without this region it keeps every store to the buffer inside the
    /// loop.
    OutBuffer,
}

impl MemoryRegion {
    /// The name the type tree gives this region, which is the name the generated code carries.
    pub fn name(self) -> &'static str {
        match self {
            MemoryRegion::Refcnt => "refcnt",
            MemoryRegion::RefcntState => "refcnt state",
            MemoryRegion::AllocOffset => "alloc offset",
            MemoryRegion::Data => "data",
            MemoryRegion::OutBuffer => "out buffer",
        }
    }
}

/// The name the type tree of the generated code is rooted in.
///
/// LLVM relates two access tags only when their trees share a root, and takes tags from two roots
/// to reach the same memory. A root of Fix's own is therefore what keeps these tags from being read
/// against those of the C code a program links with, which is rooted in a name of its own.
const ROOT_NAME: &str = "Fix TBAA";

/// The `!tbaa` access tag of each region, built once per LLVM context and attached to every access
/// the code generator emits into it.
pub struct TbaaTags<'c> {
    refcnt: MetadataValue<'c>,
    refcnt_state: MetadataValue<'c>,
    alloc_offset: MetadataValue<'c>,
    data: MetadataValue<'c>,
    out_buffer: MetadataValue<'c>,
    /// The id LLVM knows the metadata kind `tbaa` by, which an access carries its tag under.
    kind_id: u32,
}

impl<'c> TbaaTags<'c> {
    /// The tags of `context`: one type node per region, each under the tree's root, and the access
    /// tag naming it.
    pub fn new(context: &'c Context) -> Self {
        let root = context.metadata_node(&[context.metadata_string(ROOT_NAME).into()]);
        let region_tag = |region: MemoryRegion| {
            // A type node names the region, the node it sits under, and the offset it begins at
            // within that node. A region is a leaf of the tree, so it begins where the root does.
            let zero = context.i64_type().const_zero();
            let region_node = context.metadata_node(&[
                context.metadata_string(region.name()).into(),
                root.into(),
                zero.into(),
            ]);
            // An access tag names the region the access lands in, the region of the value it moves,
            // and the offset of that value within the first. An access to a whole region moves the
            // region itself, from its beginning.
            context.metadata_node(&[region_node.into(), region_node.into(), zero.into()])
        };
        TbaaTags {
            refcnt: region_tag(MemoryRegion::Refcnt),
            refcnt_state: region_tag(MemoryRegion::RefcntState),
            alloc_offset: region_tag(MemoryRegion::AllocOffset),
            data: region_tag(MemoryRegion::Data),
            out_buffer: region_tag(MemoryRegion::OutBuffer),
            kind_id: context.get_kind_id("tbaa"),
        }
    }

    /// State that `instruction` reaches `region`, so that LLVM can tell it from the accesses that
    /// reach the others.
    pub fn tag_access(&self, instruction: InstructionValue<'c>, region: MemoryRegion) {
        let tag = match region {
            MemoryRegion::Refcnt => self.refcnt,
            MemoryRegion::RefcntState => self.refcnt_state,
            MemoryRegion::AllocOffset => self.alloc_offset,
            MemoryRegion::Data => self.data,
            MemoryRegion::OutBuffer => self.out_buffer,
        };
        instruction
            .set_metadata(tag, self.kind_id)
            .expect("a `!tbaa` tag is a metadata node");
    }
}
