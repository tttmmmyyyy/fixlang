use crate::ast::equality::Equality;
use crate::ast::kind_scope::{KindEnv, KindScope};
use crate::ast::name::{FullName, Name, NameSpace, NameSrc};
use crate::ast::predicate::Predicate;
use crate::ast::program::EndNode;
use crate::ast::qual_type::{scheme_parts_to_string, QualType};
use crate::ast::traits::{KindSignature, TraitEnv, TraitId};
use crate::ast::type_env::TypeEnv;
use crate::ast::typedecl::Field;
use crate::constants::{
    TraverserWorkType, GENERATED_NAME_PREFIX, I128_NAME, I16_NAME, I32_NAME, I64_NAME, I8_NAME,
    INFERENCE_TYVAR_PREFIX, PUNCHED_TYPE_SYMBOL, STD_NAME, TRAVERSER_WORK_MARK_GLOBAL,
    TRAVERSER_WORK_MARK_THREADED, TRAVERSER_WORK_RELEASE, TYPE_WILDCARD_VAR_PREFIX, U128_NAME,
    U16_NAME, U32_NAME, U64_NAME, U8_NAME, WRAP_OPAQUE_TYVAR_PREFIX,
};
use crate::elaboration::name_resolution::{NameResolutionContext, NameResolutionType};
use crate::elaboration::typecheck::{Substitution, TypeCheckContext};
use crate::error::Errors;
use crate::fixstd::builtin::{
    func_tycon_arity, get_tuple_n, make_arrow_name_abs, make_func_tycon, make_unit_ty,
    BuiltinTypeName, ARRAY_STORAGE_TYPE, ARRAY_TYPE, ARROW_TYPE, BOOL_TYPE, DESTRUCTOR_TYPE,
    DYNAMIC_OBJECT_TYPE, F32_TYPE, F64_TYPE, I128_TYPE, I16_TYPE, I32_TYPE, I64_TYPE, I8_TYPE,
    IO_TYPE, PTR_TYPE, PUNCHED_ARRAY_TYPE, STRING_TYPE, U128_TYPE, U16_TYPE, U32_TYPE, U64_TYPE,
    U8_TYPE,
};
use crate::generator::Generator;
use crate::hash::md5_hex;
use crate::misc::{collect_results, number_to_varname, Map, Set};
use crate::object::{ty_to_object_ty, ObjectType};
use crate::parse::sourcefile::{SourcePos, Span};
use crate::rc_ir::ast::RcState;
use inkwell::types::{BasicTypeEnum, StructType};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fmt::{self, Debug, Formatter};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

/// A type variable, identified by its name.
#[derive(Clone, Serialize, Deserialize)]
pub struct TyVar {
    /// The name the variable is written with, e.g. `a`.
    pub name: Name,
    /// The kind of the types this variable stands for. A variable built by the parser carries `*`
    /// until `Program::set_kinds` reads the kind signatures of the declaration it appears in.
    pub kind: Arc<Kind>,
}

impl PartialEq for TyVar {
    /// Compares the name alone, which is what decides which variable this is; see the note on
    /// `Hash`.
    ///
    /// The kind a variable carries is set later than the variable itself, so reading it here would
    /// answer a question about kinds with whichever value happened to be stored.
    fn eq(&self, other: &Self) -> bool {
        self.eq_key() == other.eq_key()
    }
}

impl Eq for TyVar {}

impl Hash for TyVar {
    /// Hashes the name alone, agreeing with the equality of `PartialEq`: the name is what decides
    /// which variable this is, and the kind is an attribute the variable carries.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.eq_key().hash(state);
    }
}

impl TyVar {
    /// The fields that equality and hashing read. `PartialEq` compares this and `Hash` hashes it,
    /// so they read the same fields.
    ///
    /// The pattern names every field, so that a field added to `TyVar` stops the build here. Before
    /// naming the new field in the pattern, read where values of `TyVar` are compared and hashed —
    /// the `==` comparisons, and the sets and maps keyed by `TyVar` — and judge from those uses
    /// whether two values differing only in the new field have to count as different. A field that
    /// records where a value was written, or that keeps a result to save computing it again, stays
    /// out; a field that tells two different values apart is returned here.
    fn eq_key(&self) -> &Name {
        let TyVar { name, kind: _ } = self;
        name
    }

    /// A copy of this type variable carrying `kind`, leaving this one as it is.
    pub fn set_kind(&self, kind: Arc<Kind>) -> Arc<TyVar> {
        let mut ret = self.clone();
        ret.kind = kind;
        Arc::new(ret)
    }

    /// A copy of this type variable named `name`, leaving this one as it is.
    pub fn set_name(&self, name: Name) -> Arc<TyVar> {
        let mut ret = self.clone();
        ret.name = name;
        Arc::new(ret)
    }
}

/// An associated type as a type names it, e.g. `Item` in `Item iter`.
#[derive(Clone, Serialize, Deserialize)]
pub struct AssocType {
    /// The name the associated type is declared under, whose namespace is the trait declaring it.
    pub name: FullName,
    /// Where the name was written, e.g. `Item` in `Item iter`. Left out of `PartialEq`, `Eq` and
    /// `Hash`.
    pub src: Option<NameSrc>,
}

impl PartialEq for AssocType {
    /// Compares the name alone, which is what decides which associated type this is; where the
    /// name was written stays out of the comparison.
    fn eq(&self, other: &Self) -> bool {
        self.eq_key() == other.eq_key()
    }
}

impl Eq for AssocType {}

impl Hash for AssocType {
    /// Hashes the name alone, agreeing with the equality of `PartialEq`.
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.eq_key().hash(state);
    }
}

impl AssocType {
    /// The fields that equality and hashing read. `PartialEq` compares this and `Hash` hashes it,
    /// so they read the same fields.
    ///
    /// The pattern names every field, so that a field added to `AssocType` stops the build here.
    /// Before naming the new field in the pattern, read where values of `AssocType` are compared
    /// and hashed — the `==` comparisons, and the sets and maps keyed by `AssocType` — and judge
    /// from those uses whether two values differing only in the new field have to count as
    /// different. A field that records where a value was written, or that keeps a result to save
    /// computing it again, stays out; a field that tells two different values apart is returned
    /// here.
    fn eq_key(&self) -> &FullName {
        let AssocType { name, src: _ } = self;
        name
    }

    /// Gives this associated type's name its full name, read in the context `ctx` carries.
    ///
    /// # Arguments
    /// * `span` — where the type this name stands in was written, which a report about a name
    ///   nothing is found for points at.
    pub fn resolve_namespace(
        &mut self,
        ctx: &mut NameResolutionContext,
        span: &Option<Span>,
    ) -> Result<(), Errors> {
        self.name = ctx.resolve(&self.name, &[NameResolutionType::AssocTy], span)?;
        Ok(())
    }

    /// The trait that declares this associated type, which is the namespace its name sits in.
    pub fn trait_id(&self) -> TraitId {
        let mut namespace = self.name.namespace.names.clone();
        let name = namespace.pop().unwrap();
        TraitId {
            name: FullName::new(&NameSpace::new(namespace), &name),
        }
    }

    /// This associated type with its name spelled as an absolute path, so that it names the same
    /// entity from any namespace.
    pub fn global_to_absolute(&self) -> AssocType {
        let mut name = self.name.clone();
        name.global_to_absolute();
        AssocType {
            name,
            src: self.src.clone(),
        }
    }
}

/// The kind of a type, which classifies types the way a type classifies values.
#[derive(Eq, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    /// `*`, the kind of a type that has values of its own.
    Star,
    /// `k -> l`, the kind of a type constructor that yields a type of kind `l` when applied to a
    /// type of kind `k`.
    Arrow(Arc<Kind>, Arc<Kind>),
}

impl Kind {
    /// Whether this is `*`, the kind of a type that has values of its own.
    pub fn is_star(&self) -> bool {
        matches!(self, Kind::Star)
    }

    /// This kind written the way Fix source writes it: `*`, `*->*`, and `(*->*)->*`, where an arrow
    /// on the left of an arrow is parenthesized because `->` associates to the right.
    pub fn to_string(&self) -> String {
        match self {
            Kind::Star => "*".to_string(),
            Kind::Arrow(src, dst) => {
                let src_braced = match **src {
                    Kind::Star => false,
                    Kind::Arrow(_, _) => true,
                };
                if src_braced {
                    format!("({})->{}", src.to_string(), dst.to_string())
                } else {
                    format!("{}->{}", src.to_string(), dst.to_string())
                }
            }
        }
    }
}

/// What kind of declaration a type constructor comes from, which settles how its values are laid out
/// and what the fields recorded for it mean.
#[derive(Eq, PartialEq, Clone, Hash)]
pub enum TyConVariant {
    /// A built-in type laid out as a single machine scalar, such as `Std::I64` or `Std::Ptr`.
    /// `Std::IOState` is one too, and carries nothing.
    Primitive,
    /// The arrow type constructor `->`, whose values are closures.
    Arrow,
    /// `Std::Array`, whose one field is the type its elements share.
    Array,
    /// A struct, whose fields are laid out one after another in the order they are declared.
    Struct,
    /// A union, whose fields are its variants, sharing one payload buffer under a tag.
    Union,
    /// A dynamic object, which a closure holds its captured values in. Boxed and nullable, laid out
    /// as a control block, the traverser that reaches the captured values, and then those values.
    DynamicObject,
    /// The internal `#ArrayStorage` object: a control block and a raw element buffer, holding an
    /// array's elements. Boxed; its element lifetime is driven by the owning `Array` value, not by
    /// its own traverser.
    ArrayStorage,
    /// The type an opaque type variable `?it` is desugared into. It declares no field, and is
    /// resolved away before code generation.
    Opaque,
}

/// The types that cross to C as a single scalar value. Every type that
/// `CNumericTypes::get_c_types` makes a C numeric type an alias of must be one of these.
const C_SCALAR_TYPES: &[BuiltinTypeName] = &[
    I8_TYPE, U8_TYPE, I16_TYPE, U16_TYPE, I32_TYPE, U32_TYPE, I64_TYPE, U64_TYPE, F32_TYPE,
    F64_TYPE, PTR_TYPE,
];

/// A type constructor, such as `Std::I64` or `Std::Array`, before any type argument is applied to
/// it. A type constructor is determined by its name.
#[derive(Clone, PartialEq, Hash, Eq, Serialize, Deserialize)]
pub struct TyCon {
    /// The name the type is declared under.
    pub name: FullName,
}

impl TyCon {
    /// The type constructor named `fullname`.
    pub fn new(fullname: FullName) -> TyCon {
        TyCon { name: fullname }
    }

    /// This type constructor written the way Fix source writes it.
    ///
    /// # Examples
    /// `Std::Array` is written `Std::Array`, and the tuple of no element is written `()`.
    pub fn to_string(&self) -> String {
        if let Some(n) = get_tuple_n(&self.name) {
            if n == 0 {
                return "()".to_string();
            }
        }
        self.name.to_string()
    }

    /// Gives this type constructor's name its full name, read in the context `ctx` carries. A name
    /// that stands for an associated type resolves here too, and the caller reads it back out of
    /// `ctx`.
    ///
    /// # Arguments
    /// * `span` — where the type this name stands in was written, which a report about a name
    ///   nothing is found for points at.
    pub fn resolve_namespace(
        &mut self,
        ctx: &mut NameResolutionContext,
        span: &Option<Span>,
    ) -> Result<(), Errors> {
        self.name = ctx.resolve(
            &self.name,
            &[NameResolutionType::TyCon, NameResolutionType::AssocTy],
            span,
        )?;
        Ok(())
    }

    /// This type constructor with its name spelled as an absolute path, so that it names the same
    /// type from any namespace.
    pub fn global_to_absolute(&self) -> Arc<Self> {
        let mut ret = self.clone();
        ret.name.global_to_absolute();
        Arc::new(ret)
    }

    /// The type of a value of this struct or union: the type constructor applied to one type
    /// variable new to `typechecker` per parameter the declaration takes.
    ///
    /// # Examples
    /// A struct declared as `type Pair a b` gives `Pair` applied to two new type variables, and
    /// one declared as `type Point` gives `Point`.
    pub fn get_struct_union_value_type(
        self: &TyCon,
        typechecker: &mut TypeCheckContext,
    ) -> Arc<TypeNode> {
        let ti = typechecker.type_env.tycon_info(self);
        assert!(ti.variant == TyConVariant::Struct || ti.variant == TyConVariant::Union);

        // Make type variables for type parameters.
        let mut new_tyvars: Vec<Arc<TypeNode>> = vec![];
        for tv in ti.tyvars.clone() {
            let tv = typechecker.new_tyvar_by(&tv);
            new_tyvars.push(type_from_tyvar(tv));
        }

        apply_tycon_args(&Arc::new(self.clone()), &new_tyvars)
    }

    /// Whether this is the unit type `()`, i.e. the tuple of no element.
    pub fn is_unit(self: &TyCon) -> bool {
        get_tuple_n(&self.name) == Some(0)
    }

    /// Whether a value of this type crosses to C as one scalar: an integer, a floating point
    /// number, or a pointer, which C and Fix lay down the same way. These are the types a C
    /// function signature can name, and the types an exported Fix function can exchange.
    pub fn is_c_scalar(self: &TyCon) -> bool {
        C_SCALAR_TYPES.iter().any(|ty| ty.is(&self.name))
    }

    /// Whether this is an integer type that carries a sign. Panics for a type that is not an
    /// integer type of `Std`.
    pub fn is_signed_integer(self: &TyCon) -> bool {
        if !self.name.namespace.is(&[STD_NAME]) {
            panic!("call is_signed_integer for {}", self.to_string())
        }
        match self.name.name.as_str() {
            U8_NAME => false,
            U16_NAME => false,
            U32_NAME => false,
            U64_NAME => false,
            U128_NAME => false,
            I8_NAME => true,
            I16_NAME => true,
            I32_NAME => true,
            I64_NAME => true,
            I128_NAME => true,
            _ => unreachable!(),
        }
    }

    /// Whether this is the type `Bool` of `Std`.
    pub fn is_boolean(&self) -> bool {
        BOOL_TYPE.is(&self.name)
    }

    /// Whether this is `I128` or `U128` of `Std`, the integer types wider than every integer type
    /// standard C has.
    pub fn is_128_bit_integer(&self) -> bool {
        I128_TYPE.is(&self.name) || U128_TYPE.is(&self.name)
    }

    /// Whether this is the type `String` of `Std`.
    pub fn is_string(&self) -> bool {
        STRING_TYPE.is(&self.name)
    }

    /// Whether this is the type constructor `IO`.
    pub fn is_io(&self) -> bool {
        IO_TYPE.is(&self.name)
    }

    /// Renames this struct's type constructor to the one that stands for the struct with one field
    /// made a hole.
    ///
    /// # Arguments
    /// * `punched_at` — the position of the field made the hole, counted from 0 in the order the
    ///   fields are declared.
    pub fn into_punched_type_name(&mut self, punched_at: usize) {
        self.name.name += &format!("{}{}", PUNCHED_TYPE_SYMBOL, punched_at);
    }

    /// Whether this is the type constructor `->` that heads an arrow type.
    pub fn is_arrow(&self) -> bool {
        ARROW_TYPE.is(&self.name)
    }
}

/// The declaration a type constructor comes from: the kind of declaration it is, the parameters it
/// takes, and what its values hold. A type alias is declared by `TyAliasInfo`.
#[derive(Clone)]
pub struct TyConInfo {
    /// The kind of the type constructor, which follows from the parameters it takes.
    pub kind: Arc<Kind>,
    /// What kind of declaration this is, which settles what `fields` holds.
    pub variant: TyConVariant,
    /// Whether a value of this type is held in place, with its fields laid out where the value
    /// sits.
    pub is_unbox: bool,
    /// The parameters the declaration takes, in the order they are declared.
    pub tyvars: Vec<Arc<TyVar>>,
    /// The fields of a struct or the variants of a union, in the order they are declared. An array
    /// declares one field, the type its elements share.
    pub fields: Vec<Field>,
    /// Where the declaration was written.
    pub source: Option<Span>,
    /// The documentation of this type, for a declaration the compiler builds itself. A declaration
    /// read from a source file carries its documentation in the comment above it, which
    /// `get_document` answers with.
    pub document: Option<String>,
    /// The struct this declaration punches a field out of, for a declaration that has one.
    ///
    /// Such a declaration stands for the values of that struct with one field moved out, so a pass
    /// that rewrites the struct rewrites this declaration the same way. The struct's own
    /// declaration is in the same table as this one, so a pass that creates a punched declaration
    /// creates the struct's as well.
    pub punched_from: Option<TyCon>,
}

impl TyConInfo {
    /// Gives every type name standing in the declared field types its full name, read in the
    /// context `ctx` carries.
    pub fn resolve_namespace(&mut self, ctx: &mut NameResolutionContext) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for field in &mut self.fields {
            errors.eat_err(field.resolve_namespace(ctx));
        }
        errors.to_result()
    }

    /// Expands every type alias standing in the declared field types.
    pub fn resolve_type_aliases(&mut self, type_env: &TypeEnv) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for field in &mut self.fields {
            errors.eat_err(field.resolve_type_aliases(type_env));
        }
        errors.to_result()
    }

    /// The documentation of this type: the comment written above the declaration in the source
    /// where the declaration was read from one, and the `document` field otherwise. Documentation
    /// with no text in it is answered as `None`.
    pub fn get_document(&self) -> Option<String> {
        Span::document_of_declaration(&self.source, &self.document)
    }

    /// Whether this is a struct declaring the field `name`.
    pub fn declares_field(&self, name: &Name) -> bool {
        self.variant == TyConVariant::Struct && self.fields.iter().any(|f| &f.name == name)
    }

    /// Whether this is a union declaring the variant `name`.
    pub fn declares_variant(&self, name: &Name) -> bool {
        self.variant == TyConVariant::Union && self.fields.iter().any(|f| &f.name == name)
    }
}

/// A declaration of a type alias: the type it stands for, and the parameters it takes.
#[derive(Clone)]
pub struct TyAliasInfo {
    /// The kind of the type constructor the alias names.
    pub kind: Arc<Kind>,
    /// The type the alias stands for, written in terms of `tyvars`.
    pub value: Arc<TypeNode>,
    /// The parameters the alias takes, in the order they are declared.
    pub tyvars: Vec<Arc<TyVar>>,
    /// Where the declaration was written.
    pub source: Option<Span>,
}

impl TyAliasInfo {
    /// The documentation comment written above this declaration.
    pub fn get_document(&self) -> Option<String> {
        self.source.as_ref().and_then(|src| src.get_document().ok())
    }

    /// Resolves the namespaces of the type names in the type the alias stands for.
    pub fn resolve_namespace(&mut self, ctx: &mut NameResolutionContext) -> Result<(), Errors> {
        self.value = self.value.resolve_namespace(ctx)?;
        Ok(())
    }
}

/// How deeply a single type may nest before the compiler calls the program endless.
///
/// This bounds one type: a chain of a thousand types that each hold the next is a thousand types of
/// depth one, and a project keeps compiling however many such types it gains. A type reached from
/// itself at a larger type argument, on the other hand, gains a level at every step and passes any
/// bound.
///
/// Over the benchmark corpus and the examples the deepest type reached is 10; a type written with
/// 25 nested tuples reaches 27. The bound also caps how deep the walks over a type go — hashing it,
/// substituting into it, printing it — so raising it costs stack on the programs it exists to
/// reject.
pub const MAX_TYPE_DEPTH: usize = 500;

/// A node of a type expression, together with the information the compiler carries alongside it.
#[derive(Serialize, Deserialize)]
pub struct TypeNode {
    /// The type expression, which is what equality and hashing of a node read.
    pub ty: Type,
    /// Where the type was written, for a type read from a source file.
    ///
    /// Left out of the serialized form, so that a node serializes to its type expression — the
    /// same thing `PartialEq` compares and `Hash` hashes. A reader that must not follow an edit
    /// shifting a position would otherwise have to take the type out of whatever holds it, and a
    /// builtin op holds its types behind a trait object no reader can reach into
    /// (`divide_program::generated_code_hash` reads one).
    #[serde(skip)]
    pub info: TypeInfo,
    /// The hash of `ty`, kept once computed.
    ///
    /// A type is a directed acyclic graph: substituting an argument that a declaration mentions
    /// twice makes both occurrences the same node. Hashing such a type by walking it costs as much
    /// as the tree it unfolds to, which doubles at every level of a type like `P (a, a)`. Keeping
    /// the hash on the node makes the walk cost one visit per node.
    ///
    /// `Clone` leaves this empty: the clone-then-replace idiom the setters use would otherwise
    /// carry the hash of the type the node held before.
    #[serde(skip)]
    hash_cache: OnceLock<u64>,
    /// Whether no type variable occurs in this type, kept once computed. Answered by walking the
    /// type, so it is kept for the same reason the hash is.
    #[serde(skip)]
    ground_cache: OnceLock<bool>,
    /// How deeply this type nests, kept once computed, for the same reason.
    #[serde(skip)]
    depth_cache: OnceLock<usize>,
}

impl PartialEq for TypeNode {
    /// Compares the type expressions; the source information a node carries stays out of the
    /// comparison.
    fn eq(&self, other: &Self) -> bool {
        self.eq_key() == other.eq_key()
    }
}

impl Eq for TypeNode {}

impl TypeNode {
    /// The fields that equality and hashing read. `PartialEq` compares this, as `type_node_eq` does
    /// for the nodes inside a type, and `type_hash` hashes it, so they read the same fields.
    ///
    /// The pattern names every field, so that a field added to `TypeNode` stops the build here.
    /// Before naming the new field in the pattern, read where values of `TypeNode` are compared and
    /// hashed — the `==` comparisons, and the sets and maps keyed by `TypeNode` — and judge from
    /// those uses whether two values differing only in the new field have to count as different. A
    /// field that records where a value was written, or that keeps a result to save computing it
    /// again, stays out; a field that tells two different values apart is returned here.
    fn eq_key(&self) -> &Type {
        let TypeNode {
            ty,
            info: _,
            hash_cache: _,
            ground_cache: _,
            depth_cache: _,
        } = self;
        ty
    }

    /// The hash of the type expression, which is what `PartialEq` compares; the source information
    /// the node carries stays out of both. The answer is kept on the node (`hash_cache`), so hashing
    /// a type that shares a subterm many times costs one visit per node rather than one per
    /// occurrence.
    pub fn type_hash(&self) -> u64 {
        *self.hash_cache.get_or_init(|| {
            let mut hasher = DefaultHasher::new();
            self.eq_key().hash(&mut hasher);
            hasher.finish()
        })
    }
}

impl Hash for TypeNode {
    /// Writes `type_hash`, so that two nodes `PartialEq` calls equal hash alike.
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.type_hash());
    }
}

impl Debug for TypeNode {
    /// Writes the type in source syntax, with its free type variables renamed `a`, `b`, ... in
    /// order of appearance, so that two types differing only in variable names print alike.
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", Arc::new(self.clone()).to_string_normalize())
    }
}

impl TypeNode {
    /// The smallest node of this type covering `pos`, for a type read from a source file.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        if self.info.source.is_none() {
            return None;
        }
        let src: &Span = self.info.source.as_ref().unwrap();
        if !src.includes_pos_lsp(pos) {
            return None;
        }
        match &self.ty {
            Type::TyVar(_arc) => None,
            Type::TyCon(arc) => Some(EndNode::Type(arc.as_ref().clone())),
            Type::TyApp(func, arg) => {
                // Check the argument first, then the function.
                // This prioritizes inner/more specific nodes over outer/wider nodes,
                // which matters for synthetic TyCon nodes (like Tuple2) whose span
                // covers the entire expression including all arguments.
                let node = arg.find_node_at(pos);
                if node.is_some() {
                    return node;
                }
                func.find_node_at(pos)
            }
            Type::AssocTy(ty_assoc, vec) => {
                for ty in vec {
                    let node = ty.find_node_at(pos);
                    if node.is_some() {
                        return node;
                    }
                }
                // If cursor is on the associated type name itself, return AssocType.
                if let Some(src) = &ty_assoc.src {
                    if src.whole().includes_pos_lsp(pos) {
                        return Some(EndNode::AssocType(ty_assoc.clone()));
                    }
                }
                None
            }
        }
    }

    /// The type the `_` type wildcard at `pos` was inferred to.
    ///
    /// `self` is the annotation as it was written, where each `_` stands as a type variable named
    /// with `TYPE_WILDCARD_VAR_PREFIX` carrying the `_`'s source span.
    ///
    /// # Arguments
    /// * `resolved` — the same annotation after type inference, so that the two have the same
    ///   shape with each wildcard replaced by the type it was inferred to. The walk descends both
    ///   in lockstep and answers with the node of `resolved` under the wildcard. Where the two
    ///   shapes differ, which reducing an associated type can leave them, there is nothing to
    ///   answer with.
    pub fn find_wildcard_inferred_type(
        self: &Arc<TypeNode>,
        resolved: &Arc<TypeNode>,
        pos: &SourcePos,
    ) -> Option<EndNode> {
        let src = self.info.source.as_ref()?;
        if !src.includes_pos_lsp(pos) {
            return None;
        }
        if let Type::TyVar(tv) = &self.ty {
            if is_type_wildcard_tyvar(&tv.name) {
                return Some(EndNode::InferredType(resolved.clone()));
            }
            return None;
        }
        match (&self.ty, &resolved.ty) {
            (Type::TyApp(sfun, sarg), Type::TyApp(rfun, rarg)) => sarg
                .find_wildcard_inferred_type(rarg, pos)
                .or_else(|| sfun.find_wildcard_inferred_type(rfun, pos)),
            (Type::AssocTy(_, sargs), Type::AssocTy(_, rargs)) if sargs.len() == rargs.len() => {
                sargs
                    .iter()
                    .zip(rargs)
                    .find_map(|(s, r)| s.find_wildcard_inferred_type(r, pos))
            }
            _ => None,
        }
    }

    /// Collects into `out_set` the module declaring each type constructor standing in this type.
    /// Panics for a type carrying an associated type application, which is resolved away before
    /// this is asked.
    pub fn define_modules_of_tycons(&self, out_set: &mut Set<Name>) {
        match &self.ty {
            Type::TyVar(_) => {}
            Type::TyCon(tc) => {
                out_set.insert(tc.name.module());
            }
            Type::TyApp(fun, arg) => {
                fun.define_modules_of_tycons(out_set);
                arg.define_modules_of_tycons(out_set);
            }
            Type::AssocTy(_, _) => panic!(
                "Upto this function is called, all associated types should have been resolved."
            ),
        }
    }

    /// Where this type was written; a type the compiler builds itself carries none.
    pub fn get_source(&self) -> &Option<Span> {
        &self.info.source
    }

    /// A copy of this type written at `src`, leaving this node as it is.
    pub fn set_source(&self, src: Option<Span>) -> Arc<Self> {
        let mut ret = self.clone();
        ret.info.source = src;
        Arc::new(ret)
    }

    /// A copy of this type constructor whose name is written at `name_src`.
    pub fn set_name_src(&self, name_src: NameSrc) -> Arc<Self> {
        let mut ret = self.clone();
        ret.info.name_src = Some(Arc::new(name_src));
        Arc::new(ret)
    }

    /// A copy of this type written at `src` where it carries no source of its own, and this type
    /// itself where it does.
    pub fn set_source_if_none(self: &Arc<TypeNode>, src: Option<Span>) -> Arc<TypeNode> {
        if self.info.source.is_none() {
            self.set_source(src)
        } else {
            self.clone()
        }
    }

    /// This type with each type variable carrying the kind `scope` gives its name.
    pub fn set_kinds(self: &Arc<TypeNode>, scope: &KindScope) -> Arc<TypeNode> {
        match &self.ty {
            Type::TyVar(tv) => self.set_tyvar(scope.set_tv(tv)),
            Type::TyCon(_tc) => self.clone(),
            Type::TyApp(fun, arg) => self
                .set_tyapp_fun(fun.set_kinds(scope))
                .set_tyapp_arg(arg.set_kinds(scope)),
            Type::AssocTy(_, args) => {
                let args = args
                    .iter()
                    .map(|arg| arg.set_kinds(scope))
                    .collect::<Vec<_>>();
                self.set_assocty_args(args)
            }
        }
    }

    /// Whether this type is built from type constructors and type variables alone, with no
    /// associated type application standing anywhere in it.
    pub fn is_assoc_ty_free(&self) -> bool {
        match &self.ty {
            Type::TyVar(_) => true,
            Type::TyCon(_) => true,
            Type::TyApp(head, arg) => head.is_assoc_ty_free() && arg.is_assoc_ty_free(),
            Type::AssocTy(_, _) => false,
        }
    }

    /// How deep associated type applications nest in this type: 0 for a type holding none, and, for
    /// an associated type application, one more than the deepest of its arguments.
    pub fn assoc_ty_depth(&self) -> usize {
        match &self.ty {
            Type::TyVar(_) | Type::TyCon(_) => 0,
            Type::TyApp(head, arg) => head.assoc_ty_depth().max(arg.assoc_ty_depth()),
            Type::AssocTy(_, args) => {
                1 + args
                    .iter()
                    .map(|arg| arg.assoc_ty_depth())
                    .max()
                    .expect("an associated type is applied to at least one argument")
            }
        }
    }

    /// Whether a type alias of `type_env` stands in this type.
    pub fn names_type_alias(&self, type_env: &TypeEnv) -> bool {
        match &self.ty {
            Type::TyVar(_) => false,
            Type::TyCon(tycon) => type_env.aliases.contains_key(tycon),
            Type::TyApp(head, arg) => {
                head.names_type_alias(type_env) || arg.names_type_alias(type_env)
            }
            Type::AssocTy(_, args) => args.iter().any(|arg| arg.names_type_alias(type_env)),
        }
    }

    /// Whether the head of this type is a type constructor, as `Array` heads `Array a`.
    fn is_head_tycon(&self) -> bool {
        match &self.ty {
            Type::TyVar(_) => false,
            Type::TyCon(_) => true,
            Type::TyApp(head, _) => head.is_head_tycon(),
            Type::AssocTy(_, _) => false,
        }
    }

    /// Checks that a trait implementation may be written for this type: a type constructor heads
    /// it, and no associated type application stands in it.
    pub fn is_implementable(self: &Arc<TypeNode>) -> Result<(), Errors> {
        if !self.is_head_tycon() {
            return Err(Errors::from_msg_srcs(
                        format!(
                            "Implementing trait for type `{}` is not allowed. \
                            The head (in this case, `{}`) of the type should be a type constructor.",
                            self.to_string(),
                            self.get_head_string(),
                        ),
                        &[&self.get_source()],
                    ));
        }
        if !self.is_assoc_ty_free() {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Implementing trait for type `{}` is not allowed. \
                    Associated types cannot appear in the type.",
                    self.to_string(),
                ),
                &[&self.get_source()],
            ));
        }
        return Ok(());
    }

    /// Whether this type is a type variable standing on its own.
    pub fn is_tyvar(&self) -> bool {
        matches!(&self.ty, Type::TyVar(_))
    }

    /// Whether this type is an opaque type variable, one whose name starts with `?`.
    pub fn is_opaque_tyvar(&self) -> bool {
        matches!(&self.ty, Type::TyVar(tv) if is_opaque_tyvar(&tv.name))
    }

    /// Whether this type is a type constructor standing on its own, with no argument applied.
    pub fn is_tycon(&self) -> bool {
        matches!(&self.ty, Type::TyCon(_))
    }

    /// The type constructor this type is. Panics for a type that is not a type constructor
    /// standing on its own.
    pub fn as_tycon(&self) -> &TyCon {
        match &self.ty {
            Type::TyCon(tc) => tc,
            _ => panic!(
                "`as_tycon` called for a type that is not a type constructor: {:?}",
                self
            ),
        }
    }

    /// The head of this type written out: the type constructor or the type variable being applied,
    /// or the name of the associated type.
    ///
    /// # Examples
    /// `Array I64` gives `Std::Array`, `f a` gives `f`, and `Item c` gives `Item`.
    pub fn get_head_string(self: &Arc<TypeNode>) -> String {
        match &self.ty {
            Type::TyVar(_) => self.to_string(),
            Type::TyCon(_) => self.to_string(),
            Type::TyApp(head, _) => head.get_head_string(),
            Type::AssocTy(assoc_ty, _) => assoc_ty.name.to_string(),
        }
    }

    /// A copy of this type variable carrying `kind`, leaving this node as it is. Panics for a type
    /// that is not a type variable.
    #[allow(dead_code)]
    pub fn set_tyvar_kind(&self, kind: Arc<Kind>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::TyVar(tv) => {
                ret.ty = Type::TyVar(tv.set_kind(kind));
            }
            _ => panic!(
                "`set_tyvar_kind` called for a type that is not a type variable: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// A copy of this type with `tv` as its type variable, leaving this node as it is. Panics for
    /// a type that is not a type variable.
    pub fn set_tyvar(&self, tv: Arc<TyVar>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::TyVar(_) => ret.ty = Type::TyVar(tv),
            _ => panic!(
                "`set_tyvar` called for a type that is not a type variable: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// A copy of this application with `fun` as the type being applied, keeping the argument.
    /// Panics for a type that is not a type application.
    pub fn set_tyapp_fun(&self, fun: Arc<TypeNode>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::TyApp(_, arg) => ret.ty = Type::TyApp(fun, arg.clone()),
            _ => panic!(
                "`set_tyapp_fun` called for a type that is not a type application: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// A copy of this application with `arg` as the argument, keeping the type being applied.
    /// Panics for a type that is not a type application.
    pub fn set_tyapp_arg(&self, arg: Arc<TypeNode>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::TyApp(fun, _) => ret.ty = Type::TyApp(fun.clone(), arg),
            _ => panic!(
                "`set_tyapp_arg` called for a type that is not a type application: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// A copy of this associated type application named `name`, keeping the arguments. Panics for
    /// a type that is not an associated type application.
    pub fn set_assocty_name(&self, name: AssocType) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::AssocTy(_, args) => ret.ty = Type::AssocTy(name, args.clone()),
            _ => panic!(
                "`set_assocty_name` called for a type that is not an associated type: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// A copy of this associated type application applied to `args`, keeping the name. Panics for
    /// a type that is not an associated type application.
    pub fn set_assocty_args(&self, args: Vec<Arc<TypeNode>>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::AssocTy(assoc_ty, _) => ret.ty = Type::AssocTy(assoc_ty.clone(), args),
            _ => panic!(
                "`set_assocty_args` called for a type that is not an associated type: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// The argument types of an arrow type or a func type. Panics for any other type.
    ///
    /// # Examples
    /// `a -> b` gives `[a]`, and `#Func2 a b c` gives `[a, b]`.
    pub fn get_lambda_srcs(self: &Arc<TypeNode>) -> Vec<Arc<TypeNode>> {
        if self.is_func() || self.is_arrow() {
            let mut type_args = self.collect_type_arguments();
            type_args.pop(); // Discard the destination type.
            return type_args;
        }
        panic!(
            "`get_lambda_srcs` called for non-lambda type: {}",
            self.to_string()
        );
    }

    /// The result type of an arrow type or a func type. Panics for any other type.
    ///
    /// # Examples
    /// `a -> b` gives `b`, and `#Func2 a b c` gives `c`.
    pub fn get_lambda_dst(&self) -> Arc<TypeNode> {
        if self.is_func() || self.is_arrow() {
            let mut type_args = self.collect_type_arguments();
            type_args.pop().unwrap()
        } else {
            panic!("`get_lambda_dst` called for non-lambda type: {:?}", self)
        }
    }

    /// A copy of this type with `tc` as its type constructor, leaving this node as it is. Panics
    /// for a type that is not a type constructor standing on its own.
    pub fn set_tycon_tc(&self, tc: Arc<TyCon>) -> Arc<TypeNode> {
        let mut ret = self.clone();
        match &self.ty {
            Type::TyCon(_) => ret.ty = Type::TyCon(tc),
            _ => panic!(
                "`set_tycon_tc` called for a type that is not a type constructor: {:?}",
                self
            ),
        }
        Arc::new(ret)
    }

    /// This type with every name standing in it — type constructors, type aliases and associated
    /// types — given its full name, read in the context `ctx` carries.
    ///
    /// A name that stands for an associated type becomes a `Type::AssocTy` node holding as many of
    /// the arguments it is applied to as the associated type's arity, and an occurrence given
    /// fewer arguments than that is reported as an error.
    pub fn resolve_namespace(
        self: &Arc<TypeNode>,
        ctx: &mut NameResolutionContext,
    ) -> Result<Arc<TypeNode>, Errors> {
        match &self.ty {
            Type::TyVar(_tv) => Ok(self.clone()),
            Type::TyCon(tc) => {
                let mut tc = tc.as_ref().clone();
                tc.resolve_namespace(ctx, &self.info.source)?;
                if ctx.env.candidates[&tc.name] == NameResolutionType::AssocTy {
                    let arity: usize = ctx.env.assoc_ty_to_arity[&tc.name];
                    return Err(Errors::from_msg_srcs(
                        format!(
                            "Associated type `{}` has arity {}, but supplied 0 types. All appearance of associated type has to be saturated.",
                            tc.name.to_string(),
                            arity,
                        ),
                        &[self.get_source()],
                    ));
                }
                Ok(self.set_tycon_tc(Arc::new(tc)))
            }
            Type::TyApp(fun, arg) => {
                let app_seq = self.flatten_type_application();
                match &app_seq[0].ty {
                    Type::TyCon(tc) => {
                        // In this case, replace self to associated type application if necessary.
                        let mut tc = tc.as_ref().clone();
                        tc.resolve_namespace(ctx, &app_seq[0].info.source)?;
                        if ctx.env.candidates[&tc.name] == NameResolutionType::AssocTy {
                            let assoc_ty_name = tc.name;
                            let arity: usize = ctx.env.assoc_ty_to_arity[&assoc_ty_name];
                            let (_, args) = app_seq.split_at(1);
                            if args.len() < arity {
                                return Err(Errors::from_msg_srcs(format!(
                                    "Associated type `{}` has arity {}, but supplied {} types. All appearance of associated type has to be saturated.",
                                    assoc_ty_name.to_string(),
                                    arity,
                                    args.len()
                                ), &[&app_seq[0].info.source]));
                            }
                            let (assoc_ty_args, following_args) = args.split_at(arity);
                            let last_assoc_arg_src =
                                assoc_ty_args.last().unwrap().get_source().clone();
                            let assoc_ty_span =
                                Span::unite_both(app_seq[0].get_source(), &last_assoc_arg_src);
                            let mut assoc_ty = type_assocty(
                                AssocType {
                                    name: assoc_ty_name,
                                    src: app_seq[0].info.name_src.as_deref().cloned(),
                                },
                                assoc_ty_args.iter().cloned().collect(),
                            )
                            .set_source(assoc_ty_span);
                            for arg in following_args {
                                let fun_src = assoc_ty.get_source();
                                let arg_src = arg.get_source();
                                let span = Span::unite_both(fun_src, arg_src);
                                assoc_ty = type_tyapp(assoc_ty, arg.clone()).set_source(span);
                            }
                            return assoc_ty.resolve_namespace(ctx);
                        }
                    }
                    _ => {}
                }
                Ok(self
                    .set_tyapp_fun(fun.resolve_namespace(ctx)?)
                    .set_tyapp_arg(arg.resolve_namespace(ctx)?))
            }
            Type::AssocTy(assoc_ty, args) => {
                let mut assoc_ty = assoc_ty.clone();
                assoc_ty.resolve_namespace(ctx, &self.info.source)?;
                let mut res_args: Vec<Arc<TypeNode>> = vec![];
                for arg in args {
                    res_args.push(arg.resolve_namespace(ctx)?);
                }
                Ok(self.set_assocty_name(assoc_ty).set_assocty_args(res_args))
            }
        }
    }

    /// This struct type punched at field `punched_at`: a type of the same memory layout, whose
    /// declaration marks that field as a hole the value has moved out of.
    pub fn to_punched_struct(self: &Arc<TypeNode>, punched_at: usize) -> Arc<TypeNode> {
        let mut tycon = self.expect_toplevel_tycon().as_ref().clone();
        tycon.into_punched_type_name(punched_at);
        self.set_toplevel_tycon(Arc::new(tycon))
    }

    /// The type of every field slot this type declares: one per field for a struct, one per variant
    /// for a union, and the element type alone for `Array`, whose elements all share it. This type's
    /// arguments are substituted in, so the results are the field types at this instance.
    ///
    /// A punched field's slot is among them, at the type it was declared with, so a reader that can
    /// meet a punched type wants this one only to lay the fields out or to address one by its index;
    /// `unpunched_field_types` answers which of the slots hold a value.
    pub fn field_types(&self, type_env: &TypeEnv) -> Vec<Arc<TypeNode>> {
        self.instance_field_types(self.toplevel_tycon_info(type_env), type_env)
    }

    /// `self` with every unwrapped newtype it applies saturated replaced by the type of that
    /// newtype's one field at the instance. The form of a newtype with its one field punched out
    /// holds nothing, so it becomes the unit type.
    ///
    /// With `IO` unwrapped, `IO ()` becomes `IOState -> (IOState, ())` and `Array (IO ())` becomes
    /// `Array (IOState -> (IOState, ()))`. `Foo IO` stays as it is: the `IO` there takes no
    /// arguments, and an unsaturated occurrence is not a type any value has — a type of kind `*`
    /// headed by a type constructor is saturated.
    pub fn unwrap_newtypes(self: &Arc<TypeNode>, type_env: &TypeEnv) -> Arc<TypeNode> {
        self.unwrap_newtypes_memoized(type_env, &mut Map::default())
    }

    /// `unwrap_newtypes`, answering from `unwrapped` a node the walk has already reached.
    ///
    /// A type is a directed acyclic graph: substituting an argument that a declaration mentions
    /// twice makes both occurrences the same node. Walking such a type as a tree costs as much as
    /// the tree it unfolds to, which doubles at every level of a type like `P (a, a)`. A node the
    /// walk leaves alone is answered with itself, so the graph the answer is stands as shared as the
    /// one that was walked.
    fn unwrap_newtypes_memoized(
        self: &Arc<TypeNode>,
        type_env: &TypeEnv,
        unwrapped: &mut Map<Arc<TypeNode>, Arc<TypeNode>>,
    ) -> Arc<TypeNode> {
        if let Some(ty) = unwrapped.get(self) {
            return ty.clone();
        }
        let ty = self.unwrap_newtypes_node(type_env, unwrapped);
        unwrapped.insert(self.clone(), ty.clone());
        ty
    }

    /// One node of the `unwrap_newtypes` walk, with the type this node stands for on the way out.
    fn unwrap_newtypes_node(
        self: &Arc<TypeNode>,
        type_env: &TypeEnv,
        unwrapped: &mut Map<Arc<TypeNode>, Arc<TypeNode>>,
    ) -> Arc<TypeNode> {
        if let Some(tycon) = self.toplevel_tycon() {
            if let Some(tycon_info) = type_env.unwrapped_newtype_info(&tycon) {
                if tycon_info.tyvars.len() == self.collect_type_arguments().len() {
                    if tycon_info.fields[0].is_punched {
                        return make_unit_ty();
                    }
                    let field_ty = self.declared_field_types(tycon_info)[0].clone();
                    return field_ty.unwrap_newtypes_memoized(type_env, unwrapped);
                }
            }
        }
        match &self.ty {
            Type::TyVar(_) => self.clone(),
            Type::TyCon(_) => self.clone(),
            Type::TyApp(fun_ty, arg_ty) => {
                let new_fun_ty = fun_ty.unwrap_newtypes_memoized(type_env, unwrapped);
                let new_arg_ty = arg_ty.unwrap_newtypes_memoized(type_env, unwrapped);
                if Arc::ptr_eq(&new_fun_ty, fun_ty) && Arc::ptr_eq(&new_arg_ty, arg_ty) {
                    return self.clone();
                }
                self.set_tyapp_fun(new_fun_ty).set_tyapp_arg(new_arg_ty)
            }
            Type::AssocTy(_, _) => {
                unimplemented!("AssocTy is not supported in unwrap_newtypes")
            }
        }
    }

    /// The type each field of `tycon_info` holds at this instance: the type the declaration writes,
    /// with `self`'s type arguments substituted for the declaration's type variables, and with the
    /// unwrapped newtypes the substitution saturates replaced by what they unwrap to.
    ///
    /// Substituting can saturate one: the field `data : f ()` of `Foo` becomes `IO ()` at `Foo IO`,
    /// and a value holds that field at the closure `IO ()` unwraps to. Only a declaration taking a
    /// parameter of a higher kind can saturate anything, since a parameter of kind `*` is never
    /// applied to arguments and substituting for one leaves every application spine as it stands;
    /// the field types a declaration is stored with are unwrapped once, by the pass that unwraps
    /// newtypes.
    fn instance_field_types(
        &self,
        tycon_info: &TyConInfo,
        type_env: &TypeEnv,
    ) -> Vec<Arc<TypeNode>> {
        let mut field_types = self.declared_field_types(tycon_info);
        let takes_higher_kinded_parameter = tycon_info.tyvars.iter().any(|tv| !tv.kind.is_star());
        if takes_higher_kinded_parameter {
            let mut unwrapped = Map::default();
            for field_ty in &mut field_types {
                *field_ty = field_ty.unwrap_newtypes_memoized(type_env, &mut unwrapped);
            }
        }
        field_types
    }

    /// The type each field of `tycon_info` is declared with, with `self`'s type arguments
    /// substituted for the declaration's type variables. The types are as the declaration writes
    /// them, so one can name a newtype the program has unwrapped; `instance_field_types` answers
    /// with the types values are built at.
    fn declared_field_types(&self, tycon_info: &TyConInfo) -> Vec<Arc<TypeNode>> {
        let args = self.collect_type_arguments();
        assert_eq!(args.len(), tycon_info.tyvars.len()); // Assumes fully applied
        let mut subst = Substitution::default();
        for (i, tv) in tycon_info.tyvars.iter().enumerate() {
            let merge_ok = subst.merge(&Substitution::single(&tv.name, args[i].clone()));
            assert!(merge_ok);
        }
        tycon_info
            .fields
            .iter()
            .map(|field| subst.substitute_type(&field.ty))
            .collect()
    }

    /// The types of the fields that are not punched, each with the index it sits at. A punched field
    /// is a hole: the value it held has moved out, so it holds nothing, while its slot stays in the
    /// layout and the other fields keep the indices they are addressed by.
    ///
    /// This is what a walk over the values a type holds descends: reference counting reaches a hole's
    /// slot through no path, and reading one would read a value that has moved on.
    pub fn unpunched_field_types(&self, type_env: &TypeEnv) -> Vec<(usize, Arc<TypeNode>)> {
        let tycon_info = self.toplevel_tycon_info(type_env);
        self.instance_field_types(tycon_info, type_env)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !tycon_info.fields[*i].is_punched)
            .collect()
    }

    /// Whether `indices` lists each unpunched field of this struct type exactly once, in any order.
    pub fn lists_every_unpunched_field(
        &self,
        indices: impl Iterator<Item = usize>,
        type_env: &TypeEnv,
    ) -> bool {
        let mut listed: Vec<usize> = indices.collect();
        listed.sort();
        let all: Vec<usize> = self
            .unpunched_field_types(type_env)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        listed == all
    }

    /// The index of the struct field or the union variant named `field_name`, which is the index it
    /// sits at in the layout.
    pub fn field_index(&self, type_env: &TypeEnv, field_name: &str) -> Option<usize> {
        self.toplevel_tycon_info(type_env)
            .fields
            .iter()
            .position(|f| f.name == field_name)
    }

    /// This type split into the head being applied and the arguments applied to it: `f a b` gives
    /// `vec![f, a, b]`.
    pub fn flatten_type_application(&self) -> Vec<Arc<TypeNode>> {
        /// Appends to `tys` the head of `ty`, then the arguments applied to it in order.
        fn flatten_type_application_inner(ty: &TypeNode, tys: &mut Vec<Arc<TypeNode>>) {
            match &ty.ty {
                Type::TyApp(fun, arg) => {
                    flatten_type_application_inner(fun, tys);
                    tys.push(arg.clone());
                }
                _ => {
                    assert!(tys.is_empty());
                    tys.push(Arc::new(ty.clone()));
                }
            }
        }

        let mut tys: Vec<Arc<TypeNode>> = vec![];
        flatten_type_application_inner(self, &mut tys);
        tys
    }

    /// The arguments applied to this type's head, in the order they are applied: `f a b c` gives
    /// `vec![a, b, c]`.
    pub fn collect_type_arguments(&self) -> Vec<Arc<TypeNode>> {
        let mut ret: Vec<Arc<TypeNode>> = vec![];
        match &self.ty {
            Type::TyApp(fun, arg) => {
                ret.append(&mut fun.collect_type_arguments());
                ret.push(arg.clone());
            }
            Type::TyCon(_) => {}
            _ => unreachable!(),
        }
        ret
    }

    /// This arrow type split into its argument types and the result type they lead to.
    ///
    /// # Arguments
    /// * `vars_limit` — how many argument types to take at most. The split stops before an arrow
    ///   that would carry the count past it, leaving the remaining arrows in the result type.
    ///
    /// # Examples
    /// `A -> B -> C` with a `vars_limit` of 2 gives `([A, B], C)`, and with a `vars_limit` of 1
    /// gives `([A], B -> C)`. A type that is no function gives `([], B)`.
    pub fn collect_app_src(
        self: &Arc<TypeNode>,
        vars_limit: usize,
    ) -> (Vec<Arc<TypeNode>>, Arc<TypeNode>) {
        /// Appends to `vars` the argument types of `ty` while `vars_limit` has room for them, and
        /// answers with the type reached once it has not.
        fn collect_app_src_inner(
            ty: &Arc<TypeNode>,
            vars: &mut Vec<Arc<TypeNode>>,
            vars_limit: usize,
        ) -> Arc<TypeNode> {
            if ty.is_arrow() || ty.is_func() {
                let mut vs = ty.get_lambda_srcs();
                if vars.len() + vs.len() > vars_limit {
                    return ty.clone();
                }
                vars.append(&mut vs);
                return collect_app_src_inner(&ty.get_lambda_dst(), vars, vars_limit);
            } else {
                ty.clone()
            }
        }

        let mut vars: Vec<Arc<TypeNode>> = vec![];
        let dst_ty = collect_app_src_inner(self, &mut vars, vars_limit);
        (vars, dst_ty)
    }

    /// This type with every type alias standing in it expanded to the type it stands for. An alias
    /// that leads back to itself, and one applied to fewer arguments than it takes, are reported
    /// as errors.
    pub fn resolve_type_aliases(
        self: &Arc<TypeNode>,
        env: &TypeEnv,
    ) -> Result<Arc<TypeNode>, Errors> {
        let self_src = self.get_source().clone();
        let ty = self.resolve_type_aliases_internal(env, &mut vec![], &self_src)?;
        Ok(ty)
    }

    /// One step of the `resolve_type_aliases` walk.
    ///
    /// # Arguments
    /// * `walk_path` — the types the walk has expanded on the way to this one, each with its
    ///   normal form (`normalize`). A type whose normal form is met twice is an alias leading back
    ///   to itself, and the report quotes it as written where the walk first met it. The step
    ///   pushes this type for the steps below it and pops it before returning, so the path is
    ///   left as it was given.
    /// * `entry_type_src` — where the type the walk started from was written, which a report about
    ///   such an alias points at.
    fn resolve_type_aliases_internal(
        self: &Arc<TypeNode>,
        env: &TypeEnv,
        walk_path: &mut Vec<(Arc<TypeNode>, Arc<TypeNode>)>,
        entry_type_src: &Option<Span>,
    ) -> Result<Arc<TypeNode>, Errors> {
        // Check circular aliasing.
        let normal_form = self.normalize();
        if let Some((_, first_met)) = walk_path
            .iter()
            .find(|(met_normal_form, _)| *met_normal_form == normal_form)
        {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Circular type aliasing is found in `{}`.",
                    first_met.to_string()
                ),
                &[entry_type_src],
            ));
        }
        walk_path.push((normal_form, self.clone()));
        let resolved = self.resolve_type_aliases_after_cycle_check(env, walk_path, entry_type_src);
        walk_path.pop();
        resolved
    }

    /// Expands the type alias at the head of this type, or, when the head is not an alias,
    /// resolves the aliases in the types this one is built from. The caller has checked this type
    /// for a cycle and pushed it onto `walk_path`.
    fn resolve_type_aliases_after_cycle_check(
        self: &Arc<TypeNode>,
        env: &TypeEnv,
        walk_path: &mut Vec<(Arc<TypeNode>, Arc<TypeNode>)>,
        entry_type_src: &Option<Span>,
    ) -> Result<Arc<TypeNode>, Errors> {
        // First, treat the case where top-level type constructor is a type alias.
        // As an example, consider type alias `type Lazy a = () -> a`. Then `Lazy Bool` should be resolved to `() -> Bool`.
        let app_seq = self.flatten_type_application();
        let toplevel_ty = &app_seq[0];
        if let Type::TyCon(tc) = &toplevel_ty.ty {
            if let Some(ta) = env.aliases.get(&tc) {
                // When the type alias is not fully applied, raise error.
                if app_seq.len() - 1 < ta.tyvars.len() {
                    return Err(Errors::from_msg_srcs(
                        format!(
                            "Cannot resolve type alias `{}` in `{}` because it is not fully applied.",
                            tc.to_string(),
                            self.to_string()
                        ),
                        &[toplevel_ty.get_source()],
                    ));
                }

                // Resolve alias and calculate type application.
                let mut s = Substitution::default();
                let mut src: Option<Span> = toplevel_ty.get_source().clone();
                for i in 0..ta.tyvars.len() {
                    let param = &ta.tyvars[i].name;
                    let arg = app_seq[i + 1].clone();
                    src = Span::unite_both(&src, arg.get_source());
                    let merge_ok = s.merge(&Substitution::single(&param, arg));
                    assert!(merge_ok);
                }
                let resolved = s.substitute_type(&ta.value);

                // Set source for `resolved`.
                let mut resolved = resolved.set_source(src);
                for i in (ta.tyvars.len() + 1)..app_seq.len() {
                    let arg = app_seq[i].clone();
                    let src = Span::unite_both(resolved.get_source(), arg.get_source());
                    resolved = type_tyapp(resolved, arg).set_source(src);
                }
                let resolved =
                    resolved.resolve_type_aliases_internal(env, walk_path, entry_type_src)?;
                let mut resolved = resolved.as_ref().clone();
                resolved.info.as_written = Some(self.clone());
                return Ok(Arc::new(resolved));
            }
        }
        // Treat other cases.
        match &self.ty {
            Type::TyVar(_) => Ok(self.clone()),
            Type::TyCon(_) => Ok(self.clone()),
            Type::TyApp(fun_ty, arg_ty) => Ok(self
                .set_tyapp_fun(fun_ty.resolve_type_aliases_internal(
                    env,
                    walk_path,
                    entry_type_src,
                )?)
                .set_tyapp_arg(arg_ty.resolve_type_aliases_internal(
                    env,
                    walk_path,
                    entry_type_src,
                )?)),
            Type::AssocTy(_, args) => {
                let args =
                    collect_results(args.iter().map(|arg| {
                        arg.resolve_type_aliases_internal(env, walk_path, entry_type_src)
                    }))?;
                Ok(self.set_assocty_args(args))
            }
        }
    }

    /// The type constructor at the head of this type, as `Array` heads `Array I64`. A type
    /// variable and an associated type application have none.
    pub fn toplevel_tycon(&self) -> Option<Arc<TyCon>> {
        match &self.ty {
            Type::TyVar(_) => None,
            Type::TyCon(tc) => Some(tc.clone()),
            Type::TyApp(fun, _) => fun.toplevel_tycon(),
            Type::AssocTy(_, _) => None,
        }
    }

    /// The type constructor at the head of this type, as `Array` heads `Array I64`. Panics, naming
    /// this type, where a type variable or an associated type application heads it.
    #[track_caller]
    pub fn expect_toplevel_tycon(&self) -> Arc<TyCon> {
        self.toplevel_tycon().unwrap_or_else(|| {
            panic!(
                "the type `{}` is headed by no type constructor",
                Arc::new(self.clone()).to_string()
            )
        })
    }

    /// This type with `tycon` at its head, keeping the arguments applied to it: `Array I64` with
    /// `Option` given here becomes `Option I64`. Panics for a type headed by a type variable or by
    /// an associated type application.
    pub fn set_toplevel_tycon(&self, tycon: Arc<TyCon>) -> Arc<TypeNode> {
        match &self.ty {
            Type::TyVar(_) => {
                panic!("`set_toplevel_tycon` reached to a type variable.")
            }
            Type::TyCon(_) => type_tycon(&tycon),
            Type::TyApp(fun, arg) => type_tyapp(fun.set_toplevel_tycon(tycon), arg.clone()),
            Type::AssocTy(_, _) => {
                panic!("`set_toplevel_tycon` reached to an associated type application.")
            }
        }
    }

    /// Whether the top-level type constructor of this type satisfies `pred`. A type variable and an
    /// associated type application have no such constructor, and satisfy nothing.
    fn toplevel_tycon_satisfies(&self, pred: impl FnOnce(&TyCon) -> bool) -> bool {
        match self.toplevel_tycon() {
            Some(tc) => pred(tc.as_ref()),
            None => false,
        }
    }

    /// Whether the top-level type constructor of this type is the built-in type `name`.
    fn toplevel_tycon_is(&self, name: &BuiltinTypeName) -> bool {
        self.toplevel_tycon_satisfies(|tc| name.is(&tc.name))
    }

    /// Whether this type is an arrow type `a -> b`, whose value is a closure: the code to run
    /// paired with the values it captured.
    pub fn is_arrow(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_arrow)
    }

    /// Whether this type is one of the `Std::#Func{n}` constructors, a pointer to code of `n`
    /// arguments that carries no captured value.
    pub fn is_func(&self) -> bool {
        self.toplevel_tycon_satisfies(|tc| func_tycon_arity(tc).is_some())
    }

    /// Whether this type is `Std::Array`.
    pub fn is_array(&self) -> bool {
        self.toplevel_tycon_is(&ARRAY_TYPE)
    }

    /// Whether this is the internal `#ArrayStorage` type.
    pub fn is_array_storage(&self) -> bool {
        self.toplevel_tycon_is(&ARRAY_STORAGE_TYPE)
    }

    /// Whether this type is one of the signed integer types of `Std`.
    ///
    /// Panics where this type has no top-level type constructor, and where that constructor is not
    /// one of the numeric types of `Std`: `TyCon::is_signed_integer` answers for those alone.
    pub fn is_signed_integer(&self) -> bool {
        self.expect_toplevel_tycon().is_signed_integer()
    }

    /// Whether this type is `Std::I64`.
    pub fn is_i64(&self) -> bool {
        self.toplevel_tycon_is(&I64_TYPE)
    }

    /// Whether this type is `Std::PunchedArray`, an array with one element moved out of it.
    pub fn is_punched_array(&self) -> bool {
        self.toplevel_tycon_is(&PUNCHED_ARRAY_TYPE)
    }

    /// Whether this is the unit type `()`, i.e. the tuple of no element.
    pub fn is_unit(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_unit)
    }

    /// Whether this is the type `Bool`.
    pub fn is_boolean(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_boolean)
    }

    /// Whether this is the type `String`.
    pub fn is_string(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_string)
    }

    /// Whether this is `I128` or `U128`.
    pub fn is_128_bit_integer(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_128_bit_integer)
    }

    /// Whether the top-level type constructor of this type is `IO`, i.e. whether this is `IO` or
    /// `IO a`.
    pub fn is_io(&self) -> bool {
        self.toplevel_tycon_satisfies(TyCon::is_io)
    }

    /// Whether the top-level type constructor of this type is a struct.
    /// Panics for an arrow type, a type variable, or a type constructor absent from `type_env`.
    pub fn is_struct(&self, type_env: &TypeEnv) -> bool {
        let ti = self.toplevel_tycon_info(type_env);
        matches!(ti.variant, TyConVariant::Struct)
    }

    /// Whether the top-level type constructor of this type is a union, so that a value of it
    /// carries one of the declared fields and a tag saying which.
    /// Panics for an arrow type, a type variable, or a type constructor absent from `type_env`.
    pub fn is_union(&self, type_env: &TypeEnv) -> bool {
        let ti = self.toplevel_tycon_info(type_env);
        matches!(ti.variant, TyConVariant::Union)
    }

    /// Whether this type is `#DynamicObject`, the boxed object a closure keeps its captured values
    /// in. Its fields vary with the closure, so its layout follows from the capture types passed to
    /// `ty_to_object_ty` together with the type.
    pub fn is_dynamic(&self) -> bool {
        self.toplevel_tycon_is(&DYNAMIC_OBJECT_TYPE)
    }

    /// Whether this type is `Std::FFI::Destructor`, which runs the destructor function it holds
    /// over its value as it is destroyed.
    pub fn is_destructor_object(&self) -> bool {
        self.toplevel_tycon_is(&DESTRUCTOR_TYPE)
    }

    /// The declaration of this type's outermost type constructor: its variant, boxedness, type
    /// parameters and fields. Panics for an arrow type, a type variable, or a type constructor
    /// absent from `type_env`.
    pub fn toplevel_tycon_info<'a>(&self, type_env: &'a TypeEnv) -> &'a TyConInfo {
        assert!(!self.is_arrow());
        type_env.tycon_info(&self.expect_toplevel_tycon())
    }

    /// Whether a value of this type is held in place, with its fields laid out where the value
    /// sits. A closure is unboxed: it is a function pointer beside the object its captures live in.
    pub fn is_unbox(&self, type_env: &TypeEnv) -> bool {
        self.is_arrow() || self.toplevel_tycon_info(type_env).is_unbox
    }

    /// Whether a value of this type is a pointer to a heap block that holds its fields, so that the
    /// value costs one pointer wherever it is stored and its lifetime is reference-counted.
    pub fn is_box(&self, type_env: &TypeEnv) -> bool {
        !self.is_unbox(type_env)
    }

    /// Whether a value of this type holds no boxed value, so that reference counting has nothing to
    /// do to it.
    ///
    /// Deciding this walks the fields of unboxed types, and that walk would not end on a type
    /// reaching itself that way; `Program::validate_layouts` rejects such a type before any of this
    /// runs.
    pub fn is_fully_unboxed(&self, type_env: &TypeEnv) -> bool {
        if self.is_box(type_env) {
            return false;
        }
        if self.is_arrow() {
            return false;
        }
        // `Array` is unboxed but holds its elements in a boxed storage, so it is never fully
        // unboxed. `field_types` of an array returns its element type, not the storage, so this
        // must be checked here rather than by recursing.
        if self.is_array() {
            return false;
        }
        if self.is_func() {
            return true;
        }
        self.unpunched_field_types(type_env)
            .iter()
            .all(|(_, field_ty)| field_ty.is_fully_unboxed(type_env))
    }

    /// A node holding `ty`, written nowhere.
    fn new(ty: Type) -> Self {
        Self {
            ty,
            info: TypeInfo::default(),
            hash_cache: OnceLock::new(),
            ground_cache: OnceLock::new(),
            depth_cache: OnceLock::new(),
        }
    }

    /// A shared node holding `ty`, written nowhere.
    fn new_arc(ty: Type) -> Arc<Self> {
        Arc::new(Self::new(ty))
    }

    /// A copy of this type carrying `info`, leaving this node as it is.
    #[allow(dead_code)]
    pub fn set_info(self: Arc<Self>, info: TypeInfo) -> Arc<Self> {
        let mut ret = (*self).clone();
        ret.info = info;
        Arc::new(ret)
    }

    /// A copy of this node holding the type expression `ty`, keeping the source it was written at.
    #[allow(dead_code)]
    pub fn set_ty(self: &Arc<Self>, ty: Type) -> Arc<Self> {
        let mut ret = (**self).clone();
        ret.ty = ty;
        Arc::new(ret)
    }

    /// The kind of this type, read from the kinds `kind_env` gives the type constructors and the
    /// associated types, and from the kinds the type variables carry. A type applied to an
    /// argument whose kind its own kind does not take is reported as an error.
    pub fn kind(self: &Arc<TypeNode>, kind_env: &KindEnv) -> Result<Arc<Kind>, Errors> {
        /// The error reported where `application` applies `fun` of kind `fun_kind` to `arg` of
        /// kind `arg_kind`, which `fun_kind` does not accept.
        fn kind_mismatch_error(
            application: &Arc<TypeNode>,
            fun: &Arc<TypeNode>,
            fun_kind: &Arc<Kind>,
            arg: &Arc<TypeNode>,
            arg_kind: &Arc<Kind>,
        ) -> Errors {
            Errors::from_msg_srcs(
                format!(
                    "Kind mismatch in `{}`. Type `{}` of kind `{}` cannot be applied to type `{}` of kind `{}`.",
                    application.to_string(),
                    fun.to_string(),
                    fun_kind.to_string(),
                    arg.to_string(),
                    arg_kind.to_string()
                ),
                &[application.get_source()],
            )
        }

        match &self.ty {
            Type::TyVar(tv) => Ok(tv.kind.clone()),
            Type::TyCon(tc) => Ok(kind_env.tycons.get(&tc).unwrap().clone()),
            Type::TyApp(fun, arg) => {
                let fun_kind = fun.kind(kind_env)?;
                let arg_kind = arg.kind(kind_env)?;
                match &*fun_kind {
                    Kind::Arrow(arg2, res) => {
                        if arg_kind != *arg2 {
                            return Err(kind_mismatch_error(self, fun, &fun_kind, arg, &arg_kind));
                        }
                        Ok(res.clone())
                    }
                    Kind::Star => Err(kind_mismatch_error(self, fun, &fun_kind, arg, &arg_kind)),
                }
            }
            Type::AssocTy(assoc_ty, args) => {
                let kind_info = kind_env.assoc_tys.get(&assoc_ty).unwrap().clone();
                assert_eq!(kind_info.param_kinds.len(), args.len());
                for i in 0..args.len() {
                    let expected = &kind_info.param_kinds[i];
                    let found = args[i].kind(kind_env)?;
                    if *expected != found {
                        return Err(Errors::from_msg_srcs(
                            format!(
                                "Kind mismatch in `{}`. Expected `{}`, found `{}`.",
                                self.to_string(),
                                expected.to_string(),
                                found.to_string()
                            ),
                            &[args[i].get_source()],
                        ));
                    }
                }
                Ok(kind_info.value_kind.clone())
            }
        }
    }

    /// The layout of the object a value of this type lives in: its fields, their types, and
    /// whether it is boxed.
    ///
    /// # Arguments
    /// * `capture` — the types a dynamic object holds, which are its fields. Empty for every other
    ///   type.
    pub fn get_object_type(
        self: &Arc<TypeNode>,
        capture: &Vec<Arc<TypeNode>>,
        type_env: &TypeEnv,
    ) -> ObjectType {
        ty_to_object_ty(self, capture, type_env)
    }

    /// The LLVM struct a value of this type is laid out as.
    pub fn get_struct_type<'c, 'm>(
        self: &Arc<TypeNode>,
        gc: &mut Generator<'c, 'm>,
    ) -> StructType<'c> {
        gc.struct_type_of(self)
    }

    /// The LLVM type a value of this type takes where it is embedded in another value: the struct
    /// it is laid out as when it is unboxed, a pointer when it is boxed.
    pub fn get_embedded_type<'c, 'm>(
        self: &Arc<TypeNode>,
        gc: &mut Generator<'c, 'm>,
    ) -> BasicTypeEnum<'c> {
        gc.embedded_type_of(self)
    }

    /// Checks that this type is the head of an associated type definition or implementation, which
    /// is written `{AssocTypeName} {impl_type} {tv1} ... {tvN}`: the name is a local one, the
    /// first argument is the implemented type, and the arguments after it are type variables that
    /// are distinct from one another and free from the implemented type.
    ///
    /// # Arguments
    /// * `impl_type` — the type the trait is implemented for, which the first argument names.
    /// * `src_for_err` — where to draw a report about the head.
    /// * `is_impl` — whether the head belongs to an implementation (`type Item Foo = ...;`) rather
    ///   than to a declaration in a trait (`type Item Foo;`). It decides the wording of the
    ///   reports, and whether the first argument is compared against `impl_type` here; a name
    ///   written with its namespace matches only once name resolution has run, so
    ///   `validate_trait_impl` compares an implementation's.
    ///
    /// # Returns
    /// The name, the parameters and the implemented type as written, read out of the head.
    pub fn validate_as_associated_type_impl_defn(
        &self,
        impl_type: &Arc<TypeNode>,
        src_for_err: &Option<Span>,
        is_impl: bool,
    ) -> Result<AssocTypeDefnHead, Errors> {
        /// The report that the head is not of the form a definition or an implementation is
        /// written in.
        fn general_err(
            is_impl: bool,
            imple_type: &Arc<TypeNode>,
            src_for_err: &Option<Span>,
        ) -> Errors {
            if is_impl {
                Errors::from_msg_srcs(
                    format!("The implementation of an associated type should be in the form `type {{AssocTyName}} {{impl_type}} {{type_var1}} ... {{type_varN}} = {{value_type}};`, where {{impl_type}} is `{}` here.", imple_type.to_string()),
                    &[src_for_err],
                )
            } else {
                Errors::from_msg_srcs(
                    format!("The definition of an associated type should be in the form `type {{AssocTyName}} {{impl_type}} {{type_var1}} ... {{type_varN}};`, where {{impl_type}} is `{}` here.", imple_type.to_string()),
                    &[src_for_err],
                )
            }
        }
        // Validate the type application sequence.
        let app_seq = self.flatten_type_application();
        if app_seq.len() < 2 {
            return Err(general_err(is_impl, impl_type, src_for_err));
        }
        let assoc_type_name: Name;
        match &app_seq[0].ty {
            Type::TyCon(tc) => {
                if !tc.name.is_local() {
                    return Err(Errors::from_msg_srcs(
                        "Do not specify namespace of the associated type here; the namespace of an associated type is determined by the trait name.".to_string(),
                        &[src_for_err],
                    ));
                }
                assoc_type_name = tc.name.to_string();
            }
            _ => {
                return Err(general_err(is_impl, impl_type, src_for_err));
            }
        }
        // For trait definitions (`is_impl=false`), verify the impl_type token matches
        // the expected impl_type at parse time.
        // For trait implementations (`is_impl=true`), skip this check here: the user
        // may write a namespace-qualified type (e.g., `Main::MyType`) which would not
        // match the unresolved local name in `impl_type` at this stage.  The equivalent
        // check is performed after name resolution in `validate_trait_impl`.
        if !is_impl && app_seq[1] != *impl_type {
            return Err(general_err(is_impl, impl_type, src_for_err));
        }
        let impl_type_as_written = app_seq[1].clone();
        let mut tyvars = vec![make_tyvar("#impl_type", &kind_star())];
        let impl_ty_tyvar_set: Set<Name> = impl_type
            .free_vars_vec()
            .iter()
            .map(|tv| tv.name.clone())
            .collect();
        let mut tyvars_set: Set<Name> = Set::default();
        for i in 2..app_seq.len() {
            match &app_seq[i].ty {
                Type::TyVar(tv) => {
                    if impl_ty_tyvar_set.contains(&tv.name) {
                        if is_impl {
                            return Err(Errors::from_msg_srcs(
                                format!(
                                    "In associated type implementation, each type variable should be free from the implemented type (`{}` here).",
                                    impl_type.to_string()
                                ),
                                &[src_for_err],
                            ));
                        } else {
                            return Err(Errors::from_msg_srcs(
                                format!(
                                    "In associated type definition, each type variable should be free from the implemented type (`{}` here).",
                                    impl_type.to_string()
                                ),
                                &[src_for_err],
                            ));
                        }
                    }
                    if tyvars_set.contains(&tv.name) {
                        if is_impl {
                            return Err(Errors::from_msg_srcs(
                                "In associated type implementation, each type variable should be different.".to_string(),
                                &[src_for_err],
                            ));
                        } else {
                            return Err(Errors::from_msg_srcs(
                                "In associated type definition, each type variable should be different.".to_string(),
                                &[src_for_err],
                            ));
                        }
                    }
                    tyvars.push(tv.clone());
                    tyvars_set.insert(tv.name.clone());
                }
                _ => {
                    return Err(general_err(is_impl, impl_type, src_for_err));
                }
            }
        }
        let assoc_type_src = app_seq[0].get_source().clone();
        Ok(AssocTypeDefnHead {
            name: assoc_type_name,
            name_src: assoc_type_src,
            params: tyvars,
            impl_type_as_written,
        })
    }
}

/// Parsed and validated result of the head of an associated type definition or implementation.
/// Represents the `AssocTypeName ImplType tv1 tv2 ... tvN` part of
/// `type AssocTypeName ImplType tv1 tv2 ... tvN [= ValueType]`.
pub struct AssocTypeDefnHead {
    /// Local name of the associated type (e.g., `MyElem`).
    pub name: Name,
    /// Source span of the associated type name.
    pub name_src: Option<Span>,
    /// Type parameters of the associated type equation.
    /// The first element is always the special `#impl_type` type variable;
    /// the remaining elements are the user-supplied extra type variables.
    pub params: Vec<Arc<TyVar>>,
    /// The impl_type token exactly as written in the source
    /// (e.g., `Main::MyType` in `type Item Main::MyType = ...`).
    /// Retained so that it can be compared against the resolved impl_type
    /// after name resolution, catching mismatched impl_types in trait impls.
    pub impl_type_as_written: Arc<TypeNode>,
}

impl Clone for TypeNode {
    /// Copies the type expression and where it was written, leaving the values kept on the node —
    /// its hash, whether it is ground, how deeply it nests — to be computed again.
    fn clone(&self) -> Self {
        TypeNode {
            ty: self.ty.clone(),
            info: self.info.clone(),
            hash_cache: OnceLock::new(),
            ground_cache: OnceLock::new(),
            depth_cache: OnceLock::new(),
        }
    }
}

/// A type expression, which is a type variable, a type constructor, or one of these applied to
/// arguments.
#[derive(Eq, Hash, Serialize, Deserialize, Clone)]
pub enum Type {
    /// A type variable, e.g. `a`.
    TyVar(Arc<TyVar>),
    /// A type constructor with no argument applied, e.g. `Std::I64`.
    TyCon(Arc<TyCon>),
    /// A type applied to one argument, so that `Array I64` is `Array` applied to `I64`.
    TyApp(Arc<TypeNode>, Arc<TypeNode>),
    /// An associated type applied to as many arguments as its arity, e.g. `Item c`. The first
    /// argument is the type the trait is implemented for.
    AssocTy(AssocType, Vec<Arc<TypeNode>>),
}

/// Whether two nodes hold the same type expression. Two occurrences of one node are the same type
/// without looking inside, which is what keeps comparing a type that shares a subterm cheap.
fn type_node_eq(lhs: &Arc<TypeNode>, rhs: &Arc<TypeNode>) -> bool {
    Arc::ptr_eq(lhs, rhs) || lhs.eq_key() == rhs.eq_key()
}

impl PartialEq for Type {
    /// Compares the parts of the type expression, taking two occurrences of one node as equal on
    /// sight (`type_node_eq`). The derived `Hash` agrees with this, reading the expression a node
    /// holds.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Type::TyVar(lhs), Type::TyVar(rhs)) => lhs == rhs,
            (Type::TyCon(lhs), Type::TyCon(rhs)) => lhs == rhs,
            (Type::TyApp(lhs_fun, lhs_arg), Type::TyApp(rhs_fun, rhs_arg)) => {
                type_node_eq(lhs_fun, rhs_fun) && type_node_eq(lhs_arg, rhs_arg)
            }
            (Type::AssocTy(lhs_assoc_ty, lhs_args), Type::AssocTy(rhs_assoc_ty, rhs_args)) => {
                lhs_assoc_ty == rhs_assoc_ty
                    && lhs_args.len() == rhs_args.len()
                    && lhs_args
                        .iter()
                        .zip(rhs_args.iter())
                        .all(|(lhs, rhs)| type_node_eq(lhs, rhs))
            }
            // The arm names every variant, so that a variant added to `Type` stops the build here.
            (Type::TyVar(_) | Type::TyCon(_) | Type::TyApp(..) | Type::AssocTy(..), _) => false,
        }
    }
}

impl TypeNode {
    /// This type with its free type variables renamed `a`, `b`, ... in order of first appearance.
    /// Two types have normal forms equal by `==` exactly when they differ only in the names and the
    /// kinds of their type variables.
    ///
    /// # Examples
    /// `x -> Array y -> x` becomes `a -> Array b -> a`.
    pub fn normalize(self: &Arc<TypeNode>) -> Arc<TypeNode> {
        normalizing_substitution(&self.free_vars_vec()).substitute_type(self)
    }

    /// This type written in source syntax, with its free type variables renamed `a`, `b`, ... in
    /// order of first appearance.
    ///
    /// Two types give one string exactly when they differ only in the names and the kinds of their
    /// type variables. A type wildcard is renamed like any other type variable, so this string
    /// holds no `_` written for a wildcard. The property also relies on a program never giving a
    /// type and an associated type the same name, since `T a` is written the same for both. Symbol
    /// names are built from this string and rely on the property.
    pub fn to_string_normalize(self: &Arc<TypeNode>) -> String {
        self.normalize().to_string()
    }

    /// This type written in source syntax, under the names its own type variables carry, with each
    /// `_` type wildcard written `_`.
    ///
    /// Two distinct types can give one string: every wildcard is written `_`, and kinds are left
    /// out. To tell types apart, compare them with `==`.
    ///
    /// # Examples
    /// A saturated tuple is written `(a, b)`, a saturated arrow `a -> b`, and an argument that is
    /// itself an application stands in parentheses, as in `Array (Option a)`. The annotation
    /// `Array _ _` is written `Std::Array _ _`.
    pub fn to_string(self: &Arc<TypeNode>) -> String {
        /// Whether `arg`, standing as the argument of an application, is written in parentheses.
        fn should_braced_as_arg(arg: &Arc<TypeNode>) -> bool {
            match &arg.ty {
                Type::TyVar(_) => false,
                Type::TyCon(_) => false,
                Type::TyApp(fun, _) => {
                    let tycon = fun.toplevel_tycon();
                    if let Some(tycon) = tycon {
                        if let Some(tuple_n) = get_tuple_n(&tycon.name) {
                            return tuple_n as usize != arg.collect_type_arguments().len();
                        }
                    }
                    return true;
                }
                Type::AssocTy(_, _) => true,
            }
        }

        match &self.ty {
            Type::TyVar(v) if is_type_wildcard_tyvar(&v.name) => "_".to_string(),
            Type::TyVar(v) => v.name.clone(),
            Type::TyApp(fun, arg) => {
                let tycon = self.toplevel_tycon();
                if let Some(tycon) = tycon {
                    if let Some(n) = get_tuple_n(&tycon.name) {
                        // Tuple case.
                        let args = self.collect_type_arguments();
                        let arg_strs = args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();

                        // In this case, we use special notation when n = 1 or n = args.len().
                        if n == 1 {
                            return format!("({},)", arg_strs[0]);
                        }
                        if n as usize == args.len() {
                            return format!("({})", arg_strs.join(", "));
                        }
                    }
                    if tycon.is_arrow() {
                        // `->` case.
                        // In this case we use special notation when the `Arrow` type is fully applied.
                        let args = self.collect_type_arguments();
                        if args.len() == 2 {
                            if args[0].is_arrow() {
                                return format!(
                                    "({}) -> {}",
                                    args[0].to_string(),
                                    args[1].to_string()
                                );
                            } else {
                                return format!(
                                    "{} -> {}",
                                    args[0].to_string(),
                                    args[1].to_string()
                                );
                            }
                        }
                    }
                }
                let tyfun = fun.to_string();
                let arg_str = arg.to_string();
                if should_braced_as_arg(arg) {
                    format!("{} ({})", tyfun, arg_str)
                } else {
                    format!("{} {}", tyfun, arg_str)
                }
            }
            Type::TyCon(tc) => tc.to_string(),
            Type::AssocTy(assoc_ty, args) => {
                format!(
                    "{} {}",
                    assoc_ty.name.to_string(),
                    args.iter()
                        .map(|arg| {
                            let arg_str = arg.to_string();
                            if should_braced_as_arg(arg) {
                                format!("({})", arg_str)
                            } else {
                                arg_str
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
        }
    }

    /// The symbol name of the traverser function for this type. It keys the memoization of the
    /// generated traversers, so one name is minted per distinct `(type, capture, work, state)`.
    ///
    /// # Arguments
    /// * `capture` — the types a dynamic object's destructor traverses, empty for every other type.
    pub fn traverser_name(
        self: &Arc<TypeNode>,
        capture: &Vec<Arc<TypeNode>>,
        work: Option<TraverserWorkType>,
        state: RcState,
    ) -> String {
        let work_name = match work {
            None => "trav_dyn",
            Some(work) => match work.0 {
                TRAVERSER_WORK_RELEASE => "trav_release",
                TRAVERSER_WORK_MARK_GLOBAL => "trav_mark_global",
                TRAVERSER_WORK_MARK_THREADED => "trav_mark_threaded",
                _ => unreachable!(),
            },
        };
        format!(
            "{}{}_{}",
            work_name,
            state.name_suffix(),
            self.digest_with_capture(capture)
        )
    }

    /// A digest of this type together with `capture`, short enough to embed in a symbol name. Two
    /// types with the same normal form (`normalize`) and the same captures have the same digest.
    ///
    /// # Arguments
    /// * `capture` — the captured types of a dynamic object, which distinguish two dynamic objects
    ///   of the same type. Empty for every other type.
    pub fn digest_with_capture(self: &Arc<TypeNode>, capture: &Vec<Arc<TypeNode>>) -> String {
        // If the type is not dynamic, then the capturing types should be empty.
        assert!(self.is_dynamic() || capture.len() == 0);
        let mut key = "".to_string();
        key += &self.to_string_normalize();
        if capture.len() > 0 {
            key += "_capturing[";
        }
        for ty in capture {
            key += ", ";
            key += &ty.to_string_normalize();
        }
        if capture.len() > 0 {
            key += "]";
        }
        md5_hex(&key)
    }

    /// A digest of this type, short enough to embed in a symbol name. Two types with the same
    /// normal form (`normalize`) have the same digest.
    pub fn digest(self: &Arc<TypeNode>) -> String {
        let type_string = self.to_string_normalize();
        md5_hex(&type_string)
    }

    /// The trait constraints this type has to meet to be well-formed: each associated type
    /// application standing in it asks that its first argument implement the trait declaring it.
    ///
    /// # Examples
    /// `Elem c`, where `Collects` declares `Elem`, gives `c : Collects`.
    #[allow(dead_code)]
    pub fn predicates_from_associated_types(&self) -> Vec<Predicate> {
        /// Appends to `buf` the constraint of each associated type application standing in `ty`.
        fn predicates_from_associated_types_internal(ty: &TypeNode, buf: &mut Vec<Predicate>) {
            match &ty.ty {
                Type::TyVar(_) => {}
                Type::TyCon(_) => {}
                Type::TyApp(fun, arg) => {
                    predicates_from_associated_types_internal(fun, buf);
                    predicates_from_associated_types_internal(arg, buf);
                }
                Type::AssocTy(assoc_ty, args) => {
                    let pred = Predicate {
                        trait_id: assoc_ty.trait_id(),
                        ty: args[0].clone(),
                        src: ty.get_source().clone(),
                        trait_src: None,
                        required_by: None,
                    };
                    buf.push(pred);
                    for arg in args {
                        predicates_from_associated_types_internal(arg, buf);
                    }
                }
            }
        }
        let mut buf = vec![];
        predicates_from_associated_types_internal(self, &mut buf);
        buf
    }
}

/// The kind `*`, of a type that has values of its own.
pub fn kind_star() -> Arc<Kind> {
    Arc::new(Kind::Star)
}

/// The kind of a type constructor taking a type of kind `src` to a type of kind `dst`.
pub fn kind_arrow(src: Arc<Kind>, dst: Arc<Kind>) -> Arc<Kind> {
    Arc::new(Kind::Arrow(src, dst))
}

/// A type variable named `var_name`, standing for types of kind `kind`.
pub fn make_tyvar(var_name: &str, kind: &Arc<Kind>) -> Arc<TyVar> {
    Arc::new(TyVar {
        name: String::from(var_name),
        kind: kind.clone(),
    })
}

/// The type that is the type variable named `var_name`, standing for types of kind `kind`.
pub fn type_tyvar(var_name: &str, kind: &Arc<Kind>) -> Arc<TypeNode> {
    TypeNode::new_arc(Type::TyVar(make_tyvar(var_name, kind)))
}

/// The type that is the type variable named `var_name`, standing for types of kind `*`.
pub fn type_tyvar_star(var_name: &str) -> Arc<TypeNode> {
    TypeNode::new_arc(Type::TyVar(make_tyvar(var_name, &kind_star())))
}

/// The type that is the type variable `tyvar`.
pub fn type_from_tyvar(tyvar: Arc<TyVar>) -> Arc<TypeNode> {
    let ty = TypeNode::new(Type::TyVar(tyvar.clone()));
    Arc::new(ty)
}

/// The arrow type `src -> dst`.
pub fn type_arrow(src: Arc<TypeNode>, dst: Arc<TypeNode>) -> Arc<TypeNode> {
    type_arrow_with_arrow_src(src, dst, None)
}

/// The arrow type `src -> dst`, with the `->` itself written at `arrow_src`.
///
/// # Arguments
/// * `arrow_src` — where the `->` itself was written, which a report drawn on the arrow points
///   at.
pub fn type_arrow_with_arrow_src(
    src: Arc<TypeNode>,
    dst: Arc<TypeNode>,
    arrow_src: Option<Span>,
) -> Arc<TypeNode> {
    let src_span = src.get_source().clone();
    let partial = type_tyapp(
        type_tycon(&tycon(make_arrow_name_abs())).set_source(arrow_src),
        src,
    )
    .set_source_if_none(src_span);
    type_tyapp(partial, dst)
}

/// The func type taking `srcs` to `dst`, i.e. `Std::#Func{n}` applied to them,
/// where `n` is the number of arguments.
pub fn type_func(srcs: Vec<Arc<TypeNode>>, dst: Arc<TypeNode>) -> Arc<TypeNode> {
    let mut ty = TypeNode::new_arc(Type::TyCon(Arc::new(make_func_tycon(srcs.len() as u32))));
    for src in srcs {
        ty = type_tyapp(ty, src);
    }
    ty = type_tyapp(ty, dst);
    ty
}

/// The type `tyfun` applied to `param`.
pub fn type_tyapp(tyfun: Arc<TypeNode>, param: Arc<TypeNode>) -> Arc<TypeNode> {
    TypeNode::new_arc(Type::TyApp(tyfun, param))
}

/// The associated type `assoc_ty` applied to `args`, the first of which is the type the trait is
/// implemented for.
pub fn type_assocty(assoc_ty: AssocType, args: Vec<Arc<TypeNode>>) -> Arc<TypeNode> {
    TypeNode::new_arc(Type::AssocTy(assoc_ty, args))
}

/// The type that is the type constructor `tycon`, with no argument applied.
pub fn type_tycon(tycon: &Arc<TyCon>) -> Arc<TypeNode> {
    TypeNode::new_arc(Type::TyCon(tycon.clone()))
}

/// The type constructor named `name`.
pub fn tycon(name: FullName) -> Arc<TyCon> {
    Arc::new(TyCon { name })
}

/// `tycon` applied to the given type arguments, in order.
///
/// # Examples
/// `apply_tycon_args(Array, [I64])` is `Array I64`, and `apply_tycon_args(Array, [])` is `Array`.
pub fn apply_tycon_args(tycon: &Arc<TyCon>, args: &[Arc<TypeNode>]) -> Arc<TypeNode> {
    apply_type_args(type_tycon(tycon), args)
}

/// `head` applied to the given type arguments, in order.
///
/// # Examples
/// `apply_type_args(m, [I64])` is `m I64` for the type variable `m`.
pub fn apply_type_args(head: Arc<TypeNode>, args: &[Arc<TypeNode>]) -> Arc<TypeNode> {
    args.iter()
        .fold(head, |applied, arg| type_tyapp(applied, arg.clone()))
}

/// What a type node carries beside the type itself.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct TypeInfo {
    /// The span of the source text the type was written at. A type the compiler builds itself has
    /// none.
    source: Option<Span>,
    /// For a type constructor written by its name: where the name is written. `None` for a type
    /// constructor written as other syntax, such as a tuple or an arrow, and for one the compiler
    /// builds itself.
    pub name_src: Option<Arc<NameSrc>>,
    /// For a type that expanding a type alias produced: the type as it was written, with its names
    /// resolved and the alias standing in it. The language server finds the names written in a type
    /// there.
    pub as_written: Option<Arc<TypeNode>>,
}

impl TypeNode {
    /// Whether no type variable occurs in this type.
    ///
    /// `free_vars` answers the same question by collecting the variables, which walks a type that
    /// shares a subterm once per occurrence rather than once per node. Every type reaching code
    /// generation is asked this, so it is answered here and kept on the node.
    pub fn is_ground(&self) -> bool {
        *self.ground_cache.get_or_init(|| match &self.ty {
            Type::TyVar(_) => false,
            Type::TyCon(_) => true,
            Type::TyApp(fun, arg) => fun.is_ground() && arg.is_ground(),
            Type::AssocTy(_, args) => args.iter().all(|arg| arg.is_ground()),
        })
    }

    /// How deeply this type nests: a name is one, and an application or an associated type is one
    /// more than the deepest part it is made of.
    ///
    /// This measures the type expression the program wrote or the compiler built: a chain of a
    /// thousand types that each hold the next is a thousand types of depth one. What grows this is
    /// a type reached from itself at a larger type argument.
    pub fn depth(&self) -> usize {
        *self.depth_cache.get_or_init(|| match &self.ty {
            Type::TyVar(_) | Type::TyCon(_) => 1,
            Type::TyApp(fun, arg) => 1 + fun.depth().max(arg.depth()),
            Type::AssocTy(_, args) => {
                1 + args
                    .iter()
                    .map(|arg| arg.depth())
                    .max()
                    .expect("an associated type is applied to at least its implementing type")
            }
        })
    }

    /// The type variables standing in this type, under their names.
    pub fn free_vars(self: &Arc<TypeNode>) -> Map<Name, Arc<TyVar>> {
        let mut free_vars: Map<String, Arc<TyVar>> = Map::default();
        match &self.ty {
            Type::TyVar(tv) => {
                free_vars.insert(tv.name.clone(), tv.clone());
            }
            Type::TyApp(tyfun, arg) => {
                free_vars.extend(tyfun.free_vars());
                free_vars.extend(arg.free_vars());
            }
            Type::TyCon(_) => {}
            Type::AssocTy(_, args) => {
                for arg in args {
                    free_vars.extend(arg.free_vars());
                }
            }
        };
        free_vars
    }

    /// Appends to `buf` each type variable standing in this type that `buf` lacks, so that every
    /// variable is held once, under the first occurrence met.
    pub fn free_vars_to_vec(self: &Arc<TypeNode>, buf: &mut Vec<Arc<TyVar>>) {
        match &self.ty {
            Type::TyVar(tv) => {
                if buf.contains(tv) {
                    return;
                }
                buf.push(tv.clone())
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.free_vars_to_vec(buf);
                arg.free_vars_to_vec(buf);
            }
            Type::TyCon(_) => {}
            Type::AssocTy(_, args) => {
                for arg in args {
                    arg.free_vars_to_vec(buf);
                }
            }
        };
    }

    /// Appends to `buf` each type variable standing in this type that `buf` lacks, together with
    /// the source it stands at, so that a report about a variable can point at it.
    pub fn free_vars_to_vec_with_span(
        self: &Arc<TypeNode>,
        buf: &mut Vec<(Arc<TyVar>, Option<Span>)>,
    ) {
        match &self.ty {
            Type::TyVar(tv) => {
                if buf.iter().any(|(tv0, _)| tv0 == tv) {
                    return;
                }
                buf.push((tv.clone(), self.get_source().clone()))
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.free_vars_to_vec_with_span(buf);
                arg.free_vars_to_vec_with_span(buf);
            }
            Type::TyCon(_) => {}
            Type::AssocTy(_, args) => {
                for arg in args {
                    arg.free_vars_to_vec_with_span(buf);
                }
            }
        };
    }

    /// The type variables standing in this type, each one once.
    pub fn free_vars_vec(self: &Arc<TypeNode>) -> Vec<Arc<TyVar>> {
        let mut buf = vec![];
        self.free_vars_to_vec(&mut buf);
        buf
    }

    /// Collect into `out` the type variables that are "fixed" in this type, in the sense of `Fixv`
    /// from the section "Well-formed programs" of "Associated Type Synonyms" (Chakravarty, Keller,
    /// Peyton Jones, ICFP '05).
    ///
    /// A type variable is fixed if unifying the type with a ground type would determine it.
    /// Associated type applications are not injective, so their arguments are not fixed; this
    /// function stops recursing into them.
    pub fn fixed_vars_to_set(self: &Arc<TypeNode>, out: &mut Set<Name>) {
        match &self.ty {
            Type::TyVar(tv) => {
                out.insert(tv.name.clone());
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.fixed_vars_to_set(out);
                arg.fixed_vars_to_set(out);
            }
            Type::TyCon(_) => {}
            Type::AssocTy(_, _) => {}
        };
    }

    /// Collect into `tycons` all type constructors that appear in this type.
    pub fn collect_tycons(&self, tycons: &mut Set<TyCon>) {
        match &self.ty {
            Type::TyVar(_) => {
                // Type variables don't contain TyCons
            }
            Type::TyCon(tycon) => {
                tycons.insert(tycon.as_ref().clone());
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.collect_tycons(tycons);
                arg.collect_tycons(tycons);
            }
            Type::AssocTy(_, args) => {
                for arg in args {
                    arg.collect_tycons(tycons);
                }
            }
        }
    }

    /// Adds to `names` the names of the types and the associated types standing in this type.
    pub fn collect_global_names(&self, names: &mut Set<FullName>) {
        match &self.ty {
            Type::TyVar(_) => {}
            Type::TyCon(tycon) => {
                names.insert(tycon.name.clone());
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.collect_global_names(names);
                arg.collect_global_names(names);
            }
            Type::AssocTy(assoc_type, args) => {
                names.insert(assoc_type.name.clone());
                for arg in args {
                    arg.collect_global_names(names);
                }
            }
        }
    }

    /// Collect into `tyvar_names` the names of all type variables that appear in this type,
    /// arguments of an associated type application included.
    pub fn collect_tyvar_names(&self, tyvar_names: &mut Set<Name>) {
        match &self.ty {
            Type::TyVar(tv) => {
                tyvar_names.insert(tv.name.clone());
            }
            Type::TyCon(_) => {
                // Type constructors don't contain type variables
            }
            Type::TyApp(tyfun, arg) => {
                tyfun.collect_tyvar_names(tyvar_names);
                arg.collect_tyvar_names(tyvar_names);
            }
            Type::AssocTy(_, args) => {
                for arg in args {
                    arg.collect_tyvar_names(tyvar_names);
                }
            }
        }
    }

    /// This type with every name standing in it spelled as an absolute path, so that it names the
    /// same entity from any namespace.
    pub fn global_to_absolute(&self) -> Arc<TypeNode> {
        match &self.ty {
            Type::TyVar(_) => Arc::new(self.clone()),
            Type::TyCon(tycon) => {
                let new_tycon = tycon.global_to_absolute();
                self.set_tycon_tc(new_tycon)
            }
            Type::TyApp(tyfun, arg) => {
                let new_fun = tyfun.global_to_absolute();
                let new_arg = arg.global_to_absolute();
                self.set_tyapp_fun(new_fun).set_tyapp_arg(new_arg)
            }
            Type::AssocTy(assoc_ty, args) => {
                let mut new_assoc_ty = assoc_ty.clone();
                new_assoc_ty.name.global_to_absolute();
                let new_args = args.iter().map(|arg| arg.global_to_absolute()).collect();
                self.set_assocty_name(new_assoc_ty)
                    .set_assocty_args(new_args)
            }
        }
    }
}

/// A type with the constraints it carries, generalized over a set of type variables: the type a
/// global value, a trait member or a trait method implementation is checked against.
#[derive(Clone, Serialize, Deserialize)]
pub struct Scheme {
    /// The type variables the scheme is generalized over; a use site chooses a type for each.
    ///
    /// In the scheme of a global value, they are the variables `Scheme::generalize` takes from the
    /// constraints and the type. This holds until `desugar_opaque` removes the constraints on
    /// opaque type variables.
    pub gen_vars: Vec<Arc<TyVar>>,
    /// Kind annotations on type variables, as the signature writes them, e.g. `f : *->*`.
    #[serde(default)]
    pub kind_signs: Vec<KindSignature>,
    /// Trait constraints, e.g. `a : Show`.
    pub predicates: Vec<Predicate>,
    /// Equality constraints on associated types, e.g. `Item c = e`.
    pub equalities: Vec<Equality>,
    /// The type the constraints qualify.
    pub ty: Arc<TypeNode>,
}

impl Scheme {
    /// Reject a scheme whose constraints are in a form the type checker cannot work with, or whose
    /// generalized variables a use site would be left unable to determine.
    ///
    /// The first thing found decides the report.
    pub fn validate_constraints(&self, trait_env: &TraitEnv) -> Result<(), Errors> {
        // Validate constraints.
        // NOTE:
        // This validation is too restrictive.
        // We should allow more general constraints in a future by converting user-specified constraints to a form where the following restrictions are satisfied.
        for pred in &self.predicates {
            // Each predicate constraint should be in the form of `type_var : Trait`.
            // This ensures that the predicate constraint is on the "terminal" type, i.e., a type which cannot be reduced further.
            // For example, if a user is writing `Elem c = e, Elem c : ToString`, then the typechecker may fail to prove `Elem c : ToString`.
            // Writing `Elem c = e, e : ToString` instead is ok.
            if !pred.ty.is_tyvar() {
                return Err(Errors::from_msg_srcs(
                    "Trait constraint should be in the form of `{type_var} : {Trait}`.\n\
                     HINT: If you want to put a constraint on an associated type application, e.g., `Elem c : ToString`, you should write `Elem c = e, e : ToString` instead.\n\
                     NOTE: We will support more general constraints by implementing such conversion in a future.".to_string(),
                    &[&pred.src],
                ));
            }
        }
        let mut preds = vec![];
        for pred in &self.predicates {
            let mut pred = pred.resolve_trait_aliases(&trait_env.aliases)?;
            preds.append(&mut pred);
        }
        for eq in &self.equalities {
            if !eq.on_opaque_tyvar() {
                // Right hand side of an equality should be free from associated type.
                // This ensures that the reduction of a type terminates in a finite number of steps.
                if !eq.value.is_assoc_ty_free() {
                    return Err(Errors::from_msg_srcs(
                        "Right side of an equality constraint cannot contain an associated type.\n\
                         HINT: Instead of using associated type in the right side, e.g., `Elem c1 = Elem c2`, you can write `Elem c1 = e, Elem c2 = e`.\n\
                         NOTE: We will support more general constraints by implementing such conversion in a future.".to_string(),
                        &[&eq.src],
                    ));
                }
                // The first argument of the left side of an equality constraint should be a type variable.
                // If this condition is not satisified, then a type can be reduced in two ways, by this equality and by an instance of the associated type,
                // which implies that there is no "normal form" of the type.
                // An opaque type variable stands there too; an equality on one is checked where
                // `on_opaque_tyvar` holds.
                if !eq.args[0].is_tyvar() {
                    return Err(Errors::from_msg_srcs(
                        "The first argument of the left side of an equality constraint should be a type variable or an opaque type.".to_string(),
                        &[&eq.src],
                    ));
                }
                // The left side of an equality constraint should be free from associated type.
                // This ensures that this equality constraint can be applied without reducing the left side of the equality.
                for arg in &eq.args[1..] {
                    if !arg.is_assoc_ty_free() {
                        return Err(Errors::from_msg_srcs(
                            "In left side of an equality constraint, arguments of an associated type cannot contain an associated type.\n\
                             HINT: Instead of using associated type in the argument, e.g., `Elem (Elem c) = I64`, you can write `Elem c = e, Elem e = I64`.\n\
                             NOTE: We will support more general constraints by implementing such conversion in a future.".to_string(),
                            &[&eq.src],
                        ));
                    }
                }
            }
            // An equality on an associated type, e.g., `Elem c = I64`, needs the constraint that
            // its first argument implements the trait, e.g., `c : Collects`.
            let required = Predicate::make(eq.assoc_type.trait_id(), eq.args[0].clone());
            if !preds.contains(&required) {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "The equality constraint `{}` is invalid here because `{}` is not assumed.",
                        eq.to_string(),
                        required.to_string()
                    ),
                    &[&eq.src],
                ));
            }
        }
        // An opaque type variable stands for a type this signature hides from the use site. So an
        // equality naming one has to have an opaque type variable as `args[0]`: such an equality
        // states what a hidden type is like and is given to the use site. An equality on another
        // type states a condition the use site has to meet, and a use site can meet only
        // conditions about types it sees.
        for eq in &self.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let mut vars = vec![];
            eq.free_vars_to_vec(&mut vars);
            if vars.iter().any(|tv| is_opaque_tyvar(&tv.name)) {
                return Err(Errors::from_msg_srcs(
                    "The first argument of the left side of an equality constraint involving an \
                     opaque type should be an opaque type."
                        .to_string(),
                    &[&eq.src],
                ));
            }
        }
        // For an equality on an opaque type variable, the extra arguments (args[1..]) must be
        // mutually distinct type variables, and they must not appear elsewhere in the scheme
        // (other equalities, predicates, or the main type).
        // First, collect free variables appearing in everything except opaque equality.
        let mut outside_vars = Set::<Name>::default();
        for v in self.ty.free_vars_vec() {
            outside_vars.insert(v.name.clone());
        }
        for p in &self.predicates {
            let mut vars = vec![];
            p.free_vars_to_vec(&mut vars);
            for v in vars {
                outside_vars.insert(v.name.clone());
            }
        }
        for eq in &self.equalities {
            if eq.on_opaque_tyvar() {
                continue;
            }
            let mut vars = vec![];
            eq.free_vars_to_vec(&mut vars);
            for v in vars {
                outside_vars.insert(v.name.clone());
            }
        }
        // Validate args[1..] of each opaque equality.
        for eq in &self.equalities {
            if !eq.on_opaque_tyvar() {
                continue;
            }
            let mut param_set = Set::<Name>::default();
            for arg in &eq.args[1..] {
                let is_non_opaque_tyvar = match &arg.ty {
                    Type::TyVar(tv) => !is_opaque_tyvar(&tv.name),
                    _ => false,
                };
                if !is_non_opaque_tyvar {
                    return Err(Errors::from_msg_srcs(
                        "Extra arguments on the left side of an equality constraint involving an opaque type must be type variables.".to_string(),
                        &[&eq.src],
                    ));
                }
                let Type::TyVar(tv) = &arg.ty else {
                    unreachable!()
                };
                param_set.insert(tv.name.clone());
            }
            if param_set.len() != eq.args[1..].len() {
                return Err(Errors::from_msg_srcs(
                    "Extra arguments on the left side of an equality constraint involving an opaque type must be mutually distinct type variables.".to_string(),
                    &[&eq.src],
                ));
            }
            for name in &param_set {
                if outside_vars.contains(name) {
                    return Err(Errors::from_msg_srcs(
                        "Extra arguments on the left side of an equality constraint involving an opaque type must not appear elsewhere in the type signature.".to_string(),
                        &[&eq.src],
                    ));
                }
            }
            outside_vars.extend(param_set);
        }
        // Two equality constraints with the same left side are rejected.
        //
        // We should check if two left sides are not unifiable, but this syntactic check is sufficient for now.
        // Since type variables in the type scheme of a global value are fixed during type checking,
        // being unifiable is equivalent to being syntactically equal.
        //
        // This restriction is necessary to ensure that type reduction by equalities is deterministic.
        for i in 0..self.equalities.len() {
            for j in i + 1..self.equalities.len() {
                if self.equalities[i].lhs() == self.equalities[j].lhs() {
                    return Err(Errors::from_msg_srcs(
                        "Multiple equality constraints with the same left side are not allowed."
                            .to_string(),
                        &[&self.equalities[i].src, &self.equalities[j].src],
                    ));
                }
            }
        }

        // Each generalized type variable and each opaque type variable must be "fixed" in the
        // sense of `Fixv` from the section "Well-formed programs" of "Associated Type Synonyms". A
        // variable is fixed iff it appears outside of any associated type application, either in
        // the main type or on the right-hand side of an equality constraint. A generalized variable
        // that only appears under an associated type application (or only in a class predicate)
        // would not be determined by unification at a use site, which would make the scheme
        // ambiguous. An opaque one would not be determined by the body either: the body determines
        // the type it hides by unifying it with the type of a subexpression, which reaches the
        // variable only at a position where it is fixed.
        let fixed_vars = self.fixed_vars();
        // First occurrence wins, which gives a useful span pointing at the
        // offending position.
        let occurrences = self.all_tyvar_occurrences_with_span();
        for var in self.gen_vars.iter().chain(&self.opaque_vars()) {
            if fixed_vars.contains(&var.name) {
                continue;
            }
            let (_, span) = occurrences
                .iter()
                .find(|(tv, _)| tv.name == var.name)
                .unwrap();
            return Err(unfixed_type_variable_error(
                &var.name,
                "outside of any associated type application",
                span,
            ));
        }

        Ok(())
    }

    /// This scheme written in the forms a type signature accepts. Each associated type application
    /// in the type, in an argument or the right side of an equality, or in a trait constraint is
    /// replaced by the type an equality of the scheme gives it, or else by a new generalized
    /// variable that a new equality gives it.
    ///
    /// An associated type application on an opaque type variable that no equality gives a type
    /// stays as it is: the opaque type variable hides that type, so no type variable chosen at a
    /// use site can stand for it.
    ///
    /// # Examples
    /// `[Item a : ToString, a : Iterator] a -> Option String` gives
    /// `[b : ToString, a : Iterator, Item a = b] a -> Option String`, and
    /// `[a : Iterator, b : Iterator, Item (Item a) = I64, Item a = b] a -> Item (Item a)` gives
    /// `[a : Iterator, b : Iterator, Item a = b, Item b = I64] a -> I64`.
    pub fn with_assoc_types_named_by_tyvars(&self) -> Arc<Scheme> {
        let mut namer = AssocTypeNamer {
            gen_vars: self.gen_vars.clone(),
            equalities: vec![],
        };
        // Name the arguments of the left sides first, shallowest first, so that an application
        // inside an argument finds the equality that gives it a type. Then name the right sides,
        // which can find every left side.
        let mut equalities = self.equalities.clone();
        equalities.sort_by_key(|eq| eq.args.iter().map(|arg| arg.assoc_ty_depth()).max());
        for mut eq in equalities {
            eq.args = eq.args.iter().map(|arg| namer.name_inside(arg)).collect();
            namer.equalities.push(eq);
        }
        for i in 0..namer.equalities.len() {
            let value = namer.equalities[i].value.clone();
            namer.equalities[i].value = namer.name_inside(&value);
        }
        let mut predicates = vec![];
        for pred in &self.predicates {
            let mut pred = pred.clone();
            pred.ty = namer.name_inside(&pred.ty);
            predicates.push(pred);
        }
        let ty = namer.name_inside(&self.ty);
        Scheme::new_arc(
            namer.gen_vars,
            self.kind_signs.clone(),
            predicates,
            namer.equalities,
            ty,
        )
    }

    /// The scheme written out with its generalized variables renamed `a`, `b`, ... in the order
    /// `gen_vars` lists them, so that the names the source happened to use stay out of the text.
    ///
    /// The scheme of a declared value holds no type wildcard, so this string holds no `_` written
    /// for a wildcard. Two such schemes give one string only when they differ at most in the names
    /// and kinds of their type variables and in the order and repetition of their constraints.
    pub fn to_string_normalize(&self) -> String {
        scheme_parts_to_string(
            &self.predicates,
            &self.equalities,
            &self.ty,
            &normalizing_substitution(&self.gen_vars),
        )
    }

    /// The scheme written out under the names its own variables carry.
    pub fn to_string(&self) -> String {
        scheme_parts_to_string(
            &self.predicates,
            &self.equalities,
            &self.ty,
            &Substitution::default(),
        )
    }

    /// Appends to `buf` the type variables standing in the constraints and in the type that the
    /// scheme leaves free, that is, all but the generalized ones.
    pub fn free_vars_to_vec(&self, buf: &mut Vec<Arc<TyVar>>) {
        for tv in self.all_vars() {
            if !self.generalizes(&tv.name) {
                buf.push(tv);
            }
        }
    }

    /// Whether this scheme carries a trait constraint or an equality constraint.
    pub fn has_constraints(&self) -> bool {
        !self.predicates.is_empty() || !self.equalities.is_empty()
    }

    /// Whether this scheme generalizes the type variable `name`.
    pub fn generalizes(&self, name: &Name) -> bool {
        self.gen_vars.iter().any(|tv| &tv.name == name)
    }

    /// The opaque type variables standing in the constraints and in the type, each one once.
    pub fn opaque_vars(&self) -> Vec<Arc<TyVar>> {
        let mut vars = self.all_vars();
        vars.retain(|tv| is_opaque_tyvar(&tv.name));
        vars
    }

    /// The type variables standing in the constraints and in the type, each one once: the
    /// generalized ones and the ones the scheme leaves free alike.
    pub fn all_vars(&self) -> Vec<Arc<TyVar>> {
        collect_free_vars(&self.predicates, &self.equalities, &self.ty)
    }

    /// The type variables this scheme's body fixes, in the sense of `Fixv` from the section
    /// "Well-formed programs" of "Associated Type Synonyms".
    ///
    /// The main type `self.ty` contributes, and so does the right-hand side of each equality
    /// constraint; class predicates contribute nothing, per `Fixv (D τ ⇒ ρ) = Fixv ρ`.
    pub fn fixed_vars(&self) -> Set<Name> {
        let mut out = Set::default();
        self.ty.fixed_vars_to_set(&mut out);
        for eq in &self.equalities {
            eq.fixed_vars_to_set(&mut out);
        }
        out
    }

    /// Each type variable standing in the scheme body — in the predicates, in the equalities and in
    /// the main type — with the source of its first occurrence, generalized variables included.
    ///
    /// A report about one variable of a signature reads the place to point at from here.
    pub fn all_tyvar_occurrences_with_span(&self) -> Vec<(Arc<TyVar>, Option<Span>)> {
        let mut out = vec![];
        for pred in &self.predicates {
            pred.ty.free_vars_to_vec_with_span(&mut out);
        }
        for eq in &self.equalities {
            for arg in &eq.args {
                arg.free_vars_to_vec_with_span(&mut out);
            }
            eq.value.free_vars_to_vec_with_span(&mut out);
        }
        self.ty.free_vars_to_vec_with_span(&mut out);
        out
    }

    /// The same scheme with every type variable carrying its kind, taken from the scheme's own kind
    /// signatures and from the kinds the traits its predicates and equalities name demand.
    pub fn set_kinds(&self, kind_env: &KindEnv) -> Result<Arc<Scheme>, Errors> {
        let mut ret = self.clone();
        let mut kind_scope = KindScope::new();
        // Insert user-specified kind annotations from kind_signs.
        for ks in &self.kind_signs {
            kind_scope
                .insert(ks.tyvar.clone(), ks.kind.clone())
                .map_err(|msg| Errors::from_msg_srcs(msg, &[&ret.ty.get_source()]))?;
        }
        let extend_result = kind_scope.extend(&ret.predicates, &ret.equalities, &vec![], kind_env);
        if let Err(msg) = extend_result {
            let mut span = ret.predicates[0].src.clone();
            for i in 1..ret.predicates.len() {
                span = Span::unite_both(&span, &ret.predicates[i].src);
            }
            return Err(Errors::from_msg_srcs(msg, &[&span]));
        }
        for p in &mut ret.predicates {
            p.set_kinds(&kind_scope);
        }
        for eq in &mut ret.equalities {
            eq.set_kinds(&kind_scope);
        }
        ret.ty = ret.ty.set_kinds(&kind_scope);
        for tv in &mut ret.gen_vars {
            *tv = kind_scope.set_tv(tv);
        }
        Ok(Arc::new(ret))
    }

    /// Check that the kinds the constraints and the type demand of each type variable agree.
    pub fn check_kinds(&self, kind_env: &KindEnv) -> Result<(), Errors> {
        for p in &self.predicates {
            p.check_kinds(kind_env)?;
        }
        for eq in &self.equalities {
            eq.check_kinds(kind_env)?;
        }
        self.ty.kind(kind_env)?;
        Ok(())
    }

    /// The scheme generalized over exactly `vars`.
    pub fn new_arc(
        vars: Vec<Arc<TyVar>>,
        kind_signs: Vec<KindSignature>,
        preds: Vec<Predicate>,
        eqs: Vec<Equality>,
        ty: Arc<TypeNode>,
    ) -> Arc<Scheme> {
        Arc::new(Scheme {
            gen_vars: vars,
            kind_signs,
            predicates: preds,
            equalities: eqs,
            ty,
        })
    }

    /// The scheme of `qual_ty`, generalized over the type variables standing in the constraints and
    /// in the type.
    ///
    /// An opaque type variable stays free, and so does a variable serving as a formal parameter of
    /// an equality on one: the definition determines those, and a use site chooses nothing for
    /// them.
    ///
    /// The type aliases of `qual_ty` have to be expanded, because expanding one can change which
    /// variables are to be generalized. With `type Ignore a = I64;`, `type Id x = x;` and
    /// `type Konst a b = a;`:
    /// - `Ignore a -> I64` expands to `I64 -> I64`, so `a` is left out.
    /// - `Rebuild (Id ?c) b = Array b` expands to `Rebuild ?c b = Array b`, so `b` stays free as a
    ///   formal parameter.
    /// - `Rebuild ?c (Konst b x) = Array x` expands to `Rebuild ?c b = Array x`, so `x` is
    ///   generalized while `b` stays free.
    pub fn generalize(qual_ty: QualType) -> Arc<Scheme> {
        let vars = vars_to_generalize(&qual_ty.preds, &qual_ty.eqs, &qual_ty.ty);
        Scheme::new_arc(
            vars,
            qual_ty.kind_signs,
            qual_ty.preds,
            qual_ty.eqs,
            qual_ty.ty,
        )
    }

    /// Whether a type alias of `type_env` stands in the constraints or in the type.
    pub fn names_type_alias(&self, type_env: &TypeEnv) -> bool {
        self.predicates
            .iter()
            .any(|p| p.ty.names_type_alias(type_env))
            || self.equalities.iter().any(|eq| {
                eq.args.iter().any(|arg| arg.names_type_alias(type_env))
                    || eq.value.names_type_alias(type_env)
            })
            || self.ty.names_type_alias(type_env)
    }

    /// The scheme of `ty` alone, carrying no constraint and generalized over nothing.
    pub fn from_type(ty: Arc<TypeNode>) -> Arc<Scheme> {
        Scheme::new_arc(vec![], vec![], vec![], vec![], ty)
    }

    /// The constraints, the kind annotations and the type of this scheme.
    pub fn to_qual_type(&self) -> QualType {
        QualType {
            preds: self.predicates.clone(),
            eqs: self.equalities.clone(),
            kind_signs: self.kind_signs.clone(),
            ty: self.ty.clone(),
        }
    }
}

/// The state of replacing the associated type applications of a scheme by the types its equalities
/// give them.
struct AssocTypeNamer {
    /// The generalized variables of the scheme, including those made for an application.
    gen_vars: Vec<Arc<TyVar>>,
    /// The equalities written so far, each giving an application its type.
    equalities: Vec<Equality>,
}

impl AssocTypeNamer {
    /// `ty` with each associated type application in it, innermost first, replaced by the type an
    /// equality gives it. An application that no equality gives a type gets a new generalized
    /// variable and an equality, except on an opaque type variable, where it stays as it is.
    fn name_inside(&mut self, ty: &Arc<TypeNode>) -> Arc<TypeNode> {
        match &ty.ty {
            Type::TyVar(_) | Type::TyCon(_) => ty.clone(),
            Type::TyApp(fun, arg) => type_tyapp(self.name_inside(fun), self.name_inside(arg)),
            Type::AssocTy(assoc_type, args) => {
                let args = args.iter().map(|arg| self.name_inside(arg)).collect();
                self.name(&type_assocty(assoc_type.clone(), args))
            }
        }
    }

    /// The type an equality gives `application`. Where no equality gives it a type, a new
    /// generalized variable is made and a new equality gives it to `application`; an application on
    /// an opaque type variable stays as it is instead (see
    /// `Scheme::with_assoc_types_named_by_tyvars`).
    ///
    /// # Arguments
    /// * `application` — an associated type applied to arguments that hold no associated type.
    fn name(&mut self, application: &Arc<TypeNode>) -> Arc<TypeNode> {
        if let Some(value) = self.value_of(application) {
            return value;
        }
        let Type::AssocTy(assoc_type, args) = &application.ty else {
            unreachable!("only an associated type application is named")
        };
        if args[0].is_opaque_tyvar() {
            return application.clone();
        }
        let name = (self.gen_vars.len()..)
            .map(|number| format!("#{}", number_to_varname(number)))
            .find(|name| self.gen_vars.iter().all(|var| &var.name != name))
            .unwrap();
        let var = make_tyvar(&name, &kind_star());
        self.gen_vars.push(var.clone());
        let value = type_from_tyvar(var);
        self.equalities.push(Equality {
            assoc_type: assoc_type.clone(),
            args: args.clone(),
            value: value.clone(),
            src: None,
        });
        value
    }

    /// The type an equality written so far gives `application`.
    fn value_of(&self, application: &Arc<TypeNode>) -> Option<Arc<TypeNode>> {
        self.equalities
            .iter()
            .find(|eq| &eq.lhs() == application)
            .map(|eq| eq.value.clone())
    }
}

/// The report that a type signature leaves `tyvar_name` undetermined, so that a use site cannot
/// tell which types the signature is instantiated at.
///
/// # Arguments
/// * `where_it_must_appear` — the places the variable may stand in for that signature to determine
///   it, as a phrase completing "`x` must appear ...".
/// * `src` — where to draw the report; the variable's own occurrence where the signature has one.
pub fn unfixed_type_variable_error(
    tyvar_name: &Name,
    where_it_must_appear: &str,
    src: &Option<Span>,
) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "Type variable `{}` is not fixed by this type signature, which makes it ambiguous. \
             NOTE: `{}` must appear {}.",
            tyvar_name, tyvar_name, where_it_must_appear,
        ),
        &[src],
    )
}

/// Whether a type variable name represents an opaque type variable, which a source line writes
/// with a leading `?`.
pub fn is_opaque_tyvar(name: &str) -> bool {
    name.starts_with('?')
}

/// Whether a type variable name represents a `_` type wildcard, which carries
/// `TYPE_WILDCARD_VAR_PREFIX` in front of it.
pub fn is_type_wildcard_tyvar(name: &str) -> bool {
    name.starts_with(TYPE_WILDCARD_VAR_PREFIX)
}

/// Whether the compiler generated this type variable name, which starts with
/// `GENERATED_NAME_PREFIX`.
pub fn is_generated_tyvar(name: &str) -> bool {
    name.starts_with(GENERATED_NAME_PREFIX)
}

/// Whether a type variable name is one that stands for the concrete type behind an opaque type,
/// which carries `WRAP_OPAQUE_TYVAR_PREFIX` in front of the opaque type's name.
pub fn is_wrap_opaque_tyvar(name: &str) -> bool {
    name.starts_with(WRAP_OPAQUE_TYVAR_PREFIX)
}

/// Whether a type variable name is one the inference created: `INFERENCE_TYVAR_PREFIX` followed by
/// a number, as `#a3` is.
pub fn is_inference_tyvar(name: &str) -> bool {
    inference_tyvar_id(name).is_some()
}

/// The name of the type variable the inference creates as its `id`-th, which
/// `inference_tyvar_id` reads back.
///
/// # Examples
/// `inference_tyvar_name(3)` is `"#a3"`.
pub fn inference_tyvar_name(id: u32) -> Name {
    INFERENCE_TYVAR_PREFIX.to_string() + &id.to_string()
}

/// The number `inference_tyvar_name` writes in the name of a type variable the inference created:
/// how many variables its context created before it.
///
/// # Examples
/// `inference_tyvar_id("#a3")` is `Some(3)`, and `inference_tyvar_id("a")` is `None`.
pub fn inference_tyvar_id(name: &str) -> Option<u32> {
    let id = name.strip_prefix(INFERENCE_TYVAR_PREFIX)?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

/// Gives each variable of `vars` that `kind_signs` names the kind the signature gives it.
pub fn apply_kind_signs(vars: &mut [Arc<TyVar>], kind_signs: &[KindSignature]) {
    for tv in vars {
        for kind_sign in kind_signs {
            if tv.name == kind_sign.tyvar {
                *tv = tv.set_kind(kind_sign.kind.clone());
            }
        }
    }
}

/// Appends to `vars` each variable that `kind_signs` names and `vars` lacks, with the kind the
/// signature gives it.
pub fn add_kind_signed_vars(vars: &mut Vec<Arc<TyVar>>, kind_signs: &[KindSignature]) {
    for kind_sign in kind_signs {
        if !vars.iter().any(|tv| tv.name == kind_sign.tyvar) {
            vars.push(make_tyvar(&kind_sign.tyvar, &kind_sign.kind));
        }
    }
}

/// The type variables standing in `preds`, `eqs` and `ty`, each one once.
pub fn collect_free_vars(
    preds: &[Predicate],
    eqs: &[Equality],
    ty: &Arc<TypeNode>,
) -> Vec<Arc<TyVar>> {
    let mut vars = vec![];
    for pred in preds {
        pred.free_vars_to_vec(&mut vars);
    }
    for eq in eqs {
        eq.free_vars_to_vec(&mut vars);
    }
    ty.free_vars_to_vec(&mut vars);
    vars
}

/// The type variables a scheme of these constraints and this type is generalized over: the ones
/// standing in them, except the opaque type variables and the formal parameters of the equalities
/// on opaque type variables.
///
/// # Examples
/// `[?c : Rebuildable, Elem ?c = a, Rebuild ?c b = Array b] Array a -> ?c` yields `[a]`.
pub fn vars_to_generalize(
    preds: &[Predicate],
    eqs: &[Equality],
    ty: &Arc<TypeNode>,
) -> Vec<Arc<TyVar>> {
    let mut vars = collect_free_vars(preds, eqs, ty);
    // The formal parameters (args[1..]) of the equalities on opaque type variables.
    let mut opaque_eq_params = Set::<Name>::default();
    for eq in eqs {
        if eq.on_opaque_tyvar() {
            for arg in &eq.args[1..] {
                for tv in arg.free_vars_vec() {
                    opaque_eq_params.insert(tv.name.clone());
                }
            }
        }
    }
    vars.retain(|tv| !is_opaque_tyvar(&tv.name) && !opaque_eq_params.contains(&tv.name));
    vars
}

/// The substitution renaming the type variables `vars` to `a`, `b`, ... in that order.
pub fn normalizing_substitution(vars: &[Arc<TyVar>]) -> Substitution {
    let mut s = Substitution::default();
    for (i, tyvar) in vars.iter().enumerate() {
        let merge_ok = s.merge(&Substitution::single(
            &tyvar.name,
            type_tyvar(&number_to_varname(i), &tyvar.kind),
        ));
        assert!(merge_ok, "`{}` is renamed twice.", tyvar.name);
    }
    s
}

/// Mapping from an opaque TyCon application to the concrete type inferred by type-checking.
///
/// Example: for `repeat : [?it : Iterator, Item ?it = a] a -> I64 -> ?it`,
/// after desugaring and type-checking:
///   lhs = `?it a`
///   rhs = `MapIterator (RangeIterator I64) a`
///
/// For a trait impl like `impl Array a : ToIter`:
///   lhs = `?it (Array a)`
///   rhs = `ArrayIterator a`
#[derive(Clone, Serialize, Deserialize)]
pub struct OpaqueTyConResolution {
    /// Opaque TyCon applied to type arguments.
    /// E.g., `?it a` for a simple value, `?it (Array a)` for a trait impl.
    pub lhs: Arc<TypeNode>,
    /// The concrete type. E.g., `MapIterator (RangeIterator I64) a`.
    /// None until type-checking resolves it.
    pub rhs: Option<Arc<TypeNode>>,
    /// The source of the definition whose type-checking fills in `rhs`: the declaration of a
    /// simple value, and the member's name in the implementation for a trait member.
    pub src: Option<Span>,
}

#[cfg(test)]
mod tests {
    use super::{
        kind_arrow, kind_star, make_tyvar, type_func, type_tyapp, type_tyvar_star, AssocType,
        TypeNode,
    };
    use crate::ast::name::{FullName, NameSrc};
    use crate::constants::TYPE_WILDCARD_VAR_PREFIX;
    use crate::fixstd::builtin::{make_array_ty, make_bool_ty, make_i64_ty, make_tuple_ty};
    use crate::misc::Set;
    use crate::parse::sourcefile::{SourceFile, Span};
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A span over a source file held in memory, at `start`.
    fn span_at(start: usize) -> Option<Span> {
        let source = SourceFile::from_file_path_and_content(
            PathBuf::from("written_here.fix"),
            "type T = I64;\n".to_string(),
        );
        Some(Span {
            input: source,
            start,
            end: start + 3,
        })
    }

    /// `Array I64` with the element node written at `start`.
    fn array_of_i64_written_at(start: usize) -> Arc<TypeNode> {
        type_tyapp(make_array_ty(), make_i64_ty().set_source(span_at(start)))
    }

    /// A type serializes to its type expression, which is what `PartialEq` compares and `Hash`
    /// hashes: two nodes for one type written at different places serialize alike.
    ///
    /// The digest naming a compilation unit's object file serializes the RC IR
    /// (`divide_program::generated_code_hash`), and a type reaches it inside values that give no
    /// way to take the type out — a builtin op holds the types of a closure's captures behind a
    /// trait object. So a position in the serialized form of a type makes an edit that shifts it
    /// regenerate a unit whose code that edit leaves as it was.
    #[test]
    fn test_a_type_serializes_to_its_expression() {
        let bytes = |ty: &Arc<TypeNode>| postcard::to_allocvec(ty).unwrap();

        let nowhere = type_tyapp(make_array_ty(), make_i64_ty());
        let here = array_of_i64_written_at(0);
        let further_down = array_of_i64_written_at(7);

        assert_eq!(
            bytes(&here),
            bytes(&further_down),
            "a type written further down its file serialized differently"
        );
        assert_eq!(
            bytes(&here),
            bytes(&nowhere),
            "a type written in a source file serialized differently from one the compiler built"
        );
    }

    /// Two type variables of one name are one variable whatever kinds they carry, and hashing agrees
    /// with that.
    ///
    /// The kind a variable carries is set later than the variable itself, so a container keyed by a
    /// type would otherwise hold one variable under two keys, one of them stale.
    #[test]
    fn a_type_variable_is_identified_by_its_name_alone() {
        let star = make_tyvar("a", &kind_star());
        let higher = make_tyvar("a", &kind_arrow(kind_star(), kind_star()));
        let other_name = make_tyvar("b", &kind_star());

        assert!(star == higher, "`a : *` and `a : *->*` are one variable.");
        assert!(star != other_name, "`a` and `b` are two variables.");

        let mut set = Set::default();
        set.insert(star.clone());
        set.insert(higher.clone());
        set.insert(other_name.clone());
        assert_eq!(set.len(), 2);
    }

    /// Each type wildcard is written `_`, whichever wildcard it is: `(#typewildcard0,
    /// #typewildcard1)` and `(#typewildcard0, #typewildcard0)` are both written `(_, _)`.
    #[test]
    fn test_to_string_writes_each_type_wildcard_as_an_underscore() {
        let wildcard = |n: u32| type_tyvar_star(&format!("{}{}", TYPE_WILDCARD_VAR_PREFIX, n));
        let two_wildcards = make_tuple_ty(vec![wildcard(0), wildcard(1)]);
        let one_wildcard_twice = make_tuple_ty(vec![wildcard(0), wildcard(0)]);

        assert_eq!(two_wildcards.to_string(), "(_, _)");
        assert_eq!(one_wildcard_twice.to_string(), "(_, _)");
    }

    /// `normalize` renames the free type variables `a`, `b`, ... in order of first appearance, so
    /// two types differing only in the names of their variables have one normal form, and two
    /// types differing in which positions share a variable have two.
    #[test]
    fn test_normalize_identifies_types_differing_only_in_the_names_of_their_variables() {
        let tv = type_tyvar_star;
        let x_array_y_x = type_func(vec![tv("x"), type_tyapp(make_array_ty(), tv("y"))], tv("x"));
        let a_array_b_a = type_func(vec![tv("a"), type_tyapp(make_array_ty(), tv("b"))], tv("a"));
        let p_array_q_q = type_func(vec![tv("p"), type_tyapp(make_array_ty(), tv("q"))], tv("q"));

        assert!(
            x_array_y_x.normalize() == a_array_b_a,
            "`x -> Array y -> x` normalized to `{}`",
            x_array_y_x.normalize().to_string()
        );
        assert!(
            x_array_y_x.normalize() != p_array_q_q.normalize(),
            "`x -> Array y -> x` and `p -> Array q -> q` have one normal form"
        );
    }

    /// `to_string_normalize` renames a type wildcard like any other type variable, so
    /// `(#typewildcard0, #typewildcard1)` and `(#typewildcard0, #typewildcard0)` give two strings.
    #[test]
    fn test_to_string_normalize_tells_apart_types_that_differ_in_their_wildcards() {
        let wildcard = |n: u32| type_tyvar_star(&format!("{}{}", TYPE_WILDCARD_VAR_PREFIX, n));
        let two_wildcards = make_tuple_ty(vec![wildcard(0), wildcard(1)]);
        let one_wildcard_twice = make_tuple_ty(vec![wildcard(0), wildcard(0)]);

        assert_ne!(
            two_wildcards.to_string_normalize(),
            one_wildcard_twice.to_string_normalize()
        );
    }

    /// Where a type was written stays out of which type it is: `Array I64` with its element
    /// written at two places is one type, and a set of types holds it once.
    #[test]
    fn test_a_type_written_at_two_places_is_one_type() {
        let here = array_of_i64_written_at(0);
        let further_down = array_of_i64_written_at(7);
        let array_of_bool = type_tyapp(make_array_ty(), make_bool_ty());

        assert!(
            here == further_down,
            "`Array I64` written twice is one type"
        );
        assert!(
            here != array_of_bool,
            "`Array I64` and `Array Bool` are two types"
        );
        let set: Set<_> = [here, further_down, array_of_bool].into_iter().collect();
        assert_eq!(set.len(), 2);
    }

    /// Where an associated type's name was written stays out of which associated type it is.
    #[test]
    fn test_an_associated_type_written_at_two_places_is_one() {
        let item = FullName::from_strs(&["Std", "Iterator"], "Item");
        let here = AssocType {
            name: item.clone(),
            src: span_at(0).map(NameSrc::bare),
        };
        let further_down = AssocType {
            name: item,
            src: span_at(7).map(NameSrc::bare),
        };
        let other = AssocType {
            name: FullName::from_strs(&["Std", "Functor"], "Item"),
            src: span_at(0).map(NameSrc::bare),
        };

        assert!(
            here == further_down,
            "`Item` written twice is one associated type"
        );
        assert!(
            here != other,
            "`Item` of two traits are two associated types"
        );
        let set: Set<_> = [here, further_down, other].into_iter().collect();
        assert_eq!(set.len(), 2);
    }
}
