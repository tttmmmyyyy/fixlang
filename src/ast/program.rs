use crate::ast::deprecation::{DeprecationInfo, DeprecationStatement};
use crate::ast::equality::Equality;
use crate::ast::export_statement::{ExportStatement, ExportedFunctionType, IOType};
use crate::ast::expr::{expr_var_typed, Expr, ExprNode, Var};
use crate::ast::import::{ImportItem, ImportOrigin, ImportStatement};
use crate::ast::kind_scope::KindEnv;
use crate::ast::name::{is_private_name, FullName, Name, NameSpace, NameSrc};
use crate::ast::pattern::PatternNode;
use crate::ast::pragma_target::PragmaTarget;
use crate::ast::qual_type::QualType;
use crate::ast::test_statement::TestStatement;
use crate::ast::traits::{TraitAlias, TraitDefn, TraitEnv, TraitId, TraitImpl};
use crate::ast::type_env::TypeEnv;
use crate::ast::typedecl::{describe_field_names, Field, TypeDeclValue, TypeDefn};
use crate::ast::types::{
    is_opaque_tyvar, type_from_tyvar, AssocType, OpaqueTyConResolution, Scheme, TyAliasInfo, TyCon,
    TyConVariant, TypeNode,
};
use crate::configuration::{
    Configuration, DeprecationMode, OutputFileType, ProjectSources, SubCommand, UserSourceFiles,
};
use crate::constants::{
    C_ENTRY_POINT_NAME, DOT_FIXLANG, FFI_NAME, INSTANCIATED_NAME_SEPARATOR, MARK_THREADED_NAME,
    MAX_UNION_VARIANTS, PACK_FOR_THREAD_IOS_NAME, PACK_FOR_THREAD_NAME, STD_NAME,
    STRUCT_ACCESSOR_PREFIXES, STRUCT_ACT_SYMBOL, STRUCT_GETTER_SYMBOL, STRUCT_MODIFIER_SYMBOL,
    STRUCT_PLUG_IN_FORCE_UNIQUE_SYMBOL, STRUCT_PLUG_IN_SYMBOL, STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL,
    STRUCT_PUNCH_SYMBOL, STRUCT_SETTER_SYMBOL, TUPLE_SIZE_BASE, UNION_ACCESSOR_PREFIXES,
    UNION_AS_SYMBOL, UNION_IS_SYMBOL, UNION_MOD_SYMBOL,
};
use crate::elaboration::desugar_opaque::{
    remove_opaque_wrapper_func, resolve_opaque_tycon_in_expr, resolve_opaque_type_in_type,
};
use crate::elaboration::name_resolution::{NameResolutionContext, NameResolutionEnv};
use crate::elaboration::typecheck::{
    cannot_infer_type_error, Substitution, TypeCheckContext, UnifOrOtherErr,
};
use crate::elaboration::typecheckcache::{entity_identity, EntityIdentity, SharedTypeCheckCache};
use crate::elaboration::typed_modules::{warning_facts, TypedModules, WarningFact};
use crate::error::{
    Error, Errors, WARN_DEPRECATED, WARN_MISSING_PATTERN_FIELD, WARN_UNDECLARED_DEPENDENCY,
};
use crate::ffi::{c_entry_point_signature, unpassable_variadic_type_msg, CSignature};
use crate::fixstd::builtin::{
    boxed_trait_instance, builtin_tycons, make_io_unit_ty, make_unit_ty, struct_act,
    struct_act_const, struct_act_identity, struct_act_tuple2, struct_get, struct_mod,
    struct_plug_in, struct_punch, struct_set, tuple_defn, union_as, union_is, union_mod_function,
    union_new,
};
use crate::graph::Graph;
use crate::hash::HashSource;
use crate::metafiles::project_file::ProjectName;
use crate::misc::{
    collect_results, insert_to_map_vec_many, map_on_compiler_threads, to_absolute_path, Map, Set,
};
use crate::parse::sourcefile::{SourcePos, Span};
use crate::printer::Text;
use crate::type_size::{no_size_reason, LayoutWalk};
use build_time::build_time_utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::File;
use std::io::Write;
use std::mem::{replace, take};
use std::path::{Path, PathBuf};
use std::slice;
use std::sync::Arc;
use std::vec;

/// A Fix value at one concrete type, under a name of its own. A generic definition becomes one
/// symbol per type it is used at, and the program that reaches code generation is made of these.
#[derive(Clone)]
pub struct Symbol {
    /// The name this symbol is known by, unique across the program. Instantiation builds it from
    /// `generic_name` and `TypeNode::digest` of `ty` (`determine_symbol_name`); a pass that mints a
    /// symbol appends a segment of its own.
    pub name: FullName,
    /// The name of the global value this symbol is an instantiation of, shared by the instantiations
    /// of it at every type.
    pub generic_name: FullName,
    /// The type this symbol stands at. It holds no type variable: a value whose type is still open
    /// after instantiation is an error.
    pub ty: Arc<TypeNode>,
    /// The expression computing the value, specialized to `ty`. `None` where instantiating it
    /// failed, which `instantiate_symbols` reports as an error, so that no such symbol reaches code
    /// generation.
    pub expr: Option<Arc<ExprNode>>,
    /// Whether the back end is asked to inline every call of this global. Everything that builds a
    /// symbol leaves it `false`, so no request reaches the back end; the field and the path that
    /// carries it to code generation are here for a pass that decides to make one.
    pub inline_into_callers: bool,
}

/// A global value required at a type, whose symbol `instantiate_symbols` has yet to build.
#[derive(Clone)]
struct InstantiationRequest {
    /// The name the symbol is known by (`Symbol::name`).
    name: FullName,
    /// The global value the symbol is an instantiation of (`Symbol::generic_name`).
    generic_name: FullName,
    /// The type the symbol stands at (`Symbol::ty`): `ty_before_resolution` with its opaque types
    /// resolved and the associated types that the resolution exposes reduced.
    ty: Arc<TypeNode>,
    /// The type of the reference that required the value, before its opaque types are resolved:
    /// the value's declared type with each of its type variables given the type the referring
    /// code decided.
    ///
    /// It keeps the types the declared type variables are given, which the resolution can lose.
    /// For `h : [a : Inner, ?x : Iterator, Item ?x = a] I64 -> ?x` whose body returns a trait
    /// member's opaque type at `a`, a reference has the type `I64 -> Main::h::?x Leaf`, which
    /// gives `a` the type `Leaf`. In `ty`, the iterator type that `Inner`'s implementation for
    /// `Leaf` returns stands in place of `Main::h::?x Leaf`, and `a` is given no type there.
    ty_before_resolution: Arc<TypeNode>,
}

/// Declaration (name and its type) of global value.
/// e.g., `main : IO()`
pub struct GlobalValueDecl {
    /// The declared name.
    pub name: FullName,
    /// The declared type.
    pub qual_ty: QualType,
    /// The left hand side of the declaration of this value,
    /// e.g., `main` in `main : IO ()`.
    pub src: Option<Span>,
}

/// Definition (name and its value) of global value.
/// e.g., `main = println("Hello World")`
pub struct GlobalValueDefn {
    /// The defined name.
    pub name: FullName,
    /// The expression the name is bound to.
    pub expr: Arc<ExprNode>,
    /// The left hand side of the definition of this value,
    /// e.g., `main` in `main = println("Hello World")`.
    pub src: Option<Span>,
}

/// The global value, which is either a value or trait method.
#[derive(Clone)]
pub struct GlobalValue {
    /// The type of this value, with its type aliases expanded. For a declared value it is `None`
    /// until `GlobalValue::make_scheme_from_declaration` makes it.
    ///
    /// For example, in case `trait a : Show { show : a -> String; }`, the type of method `show` is
    /// `[a : Show] a -> String`.
    scm: Option<Arc<Scheme>>,
    /// The type of this value as it was written, with its type aliases retained. A value that stands
    /// in no source holds here the type `scm` was made from, or the constraints and the type of `scm`.
    pub syn_qual_ty: QualType,
    /// The expression or implementation of this value.
    pub expr: SymbolExpr,
    /// Source code where this value is declared.
    ///
    /// This is the left hand side of the declaration of this value,
    /// e.g., `main` in `main : IO ()`.
    ///
    /// For a trait method, this is the source code of the member declaration in the trait
    /// definition.
    pub decl_src: Option<Span>,
    /// The source code position of the left hand side of the definition of this value.
    /// For example, if there is a definition `main = println("Hello World")`, this is the position of `main`.
    /// If the definition is written together with the declaration, e.g., `main : IO () = println("Hello World")`,
    /// this is the same as `decl_src`.
    /// For trait members, this is also the same as `decl_src`.
    pub defn_src: Option<Span>,
    /// The document of this value.
    /// This field carries the document of a value whose `decl_src` is unavailable; otherwise the
    /// document is read from the source code.
    pub document: Option<String>,
    /// Is this value compiler-defined method?
    /// True for methods such as `@{field}`, `set_{field}`, etc.
    /// Such a value is omitted from the document generated by `fix docs`.
    pub compiler_defined_method: bool,
    /// Deprecation metadata, set during elaboration when a matching
    /// `DEPRECATED[...]` pragma exists.
    pub deprecation: Option<DeprecationInfo>,
}

impl GlobalValue {
    /// Resolves the namespaces written in this value's declared type, so that every name in it
    /// becomes a full name.
    ///
    /// The value has to be a simple one: the types of a trait member are resolved on the trait
    /// environment, and the global value of a member is built from that environment afterwards.
    pub fn resolve_namespace_in_declaration(
        &mut self,
        ctx: &mut NameResolutionContext,
    ) -> Result<(), Errors> {
        assert!(matches!(self.expr, SymbolExpr::Simple(_)));
        self.syn_qual_ty.resolve_namespace(ctx)
    }

    /// The type of this value, with its type aliases expanded. Panics before
    /// `make_scheme_from_declaration` has made it.
    pub fn scm(&self) -> &Arc<Scheme> {
        self.scm
            .as_ref()
            .expect("a declared value has no scheme until its type aliases are expanded")
    }

    /// Replaces the type of this value by `scm`.
    pub fn set_scm(&mut self, scm: Arc<Scheme>) {
        self.scm = Some(scm);
    }

    /// The global value of the type `scm` and the body `expr` that the compiler adds to the program
    /// for its own use.
    pub fn internal(scm: Arc<Scheme>, expr: Arc<ExprNode>) -> GlobalValue {
        GlobalValue {
            scm: Some(scm.clone()),
            ..GlobalValue::simple(scm.to_qual_type(), expr)
        }
    }

    /// The global value declared with the type `qual_ty` and bound to `expr`, which has no scheme and
    /// no place in a source yet.
    fn simple(qual_ty: QualType, expr: Arc<ExprNode>) -> GlobalValue {
        GlobalValue {
            scm: None,
            syn_qual_ty: qual_ty,
            expr: SymbolExpr::Simple(TypedExpr::from_expr(expr)),
            decl_src: None,
            defn_src: None,
            document: None,
            compiler_defined_method: false,
            deprecation: None,
        }
    }

    /// Makes the scheme of this value from its declaration, by expanding the type aliases written
    /// there and generalizing the result. The declaration itself keeps its aliases, so that a report
    /// can name them.
    ///
    /// The value has to be a simple one: the aliases in the types of a trait member are expanded on
    /// the trait environment, and the global value of a member is built from that environment
    /// afterwards.
    pub fn make_scheme_from_declaration(&mut self, type_env: &TypeEnv) -> Result<(), Errors> {
        assert!(matches!(self.expr, SymbolExpr::Simple(_)));
        let mut qual_ty = self.syn_qual_ty.clone();
        qual_ty.resolve_type_aliases(type_env)?;
        self.set_scm(Scheme::generalize(qual_ty));
        Ok(())
    }

    /// Gives each type variable of this value's schemes the kind `kind_env` implies for it, and
    /// checks that the schemes are well-kinded.
    pub fn set_kinds(&mut self, kind_env: &KindEnv) -> Result<(), Errors> {
        let scm = self.scm().set_kinds(kind_env)?;
        scm.check_kinds(kind_env)?;
        self.set_scm(scm);
        match &mut self.expr {
            SymbolExpr::Simple(_) => {}
            SymbolExpr::Method(ms) => {
                for m in ms {
                    m.scm = m.scm.set_kinds(kind_env)?;
                    m.scm.check_kinds(kind_env)?;
                    m.scm_via_defn = m.scm_via_defn.set_kinds(kind_env)?;
                    m.scm_via_defn.check_kinds(kind_env)?;
                }
            }
        }
        Ok(())
    }

    /// Whether this value is defined by a single expression.
    pub fn is_simple_value(&self) -> bool {
        matches!(self.expr, SymbolExpr::Simple(_))
    }

    /// The documentation written for this value: the comment above the declaration in the source,
    /// where the declaration was written in one, and the `document` field otherwise. Documentation
    /// with no text in it is answered as `None`.
    pub fn get_document(&self) -> Option<String> {
        Span::document_of_declaration(&self.decl_src, &self.document)
    }

    /// The smallest node of this value covering `pos`: a node of the defining expression, a node of
    /// the type as it was written, or the name on the left-hand side of the declaration or
    /// of the definition.
    ///
    /// # Arguments
    /// * `name` — the name of this global value, the key it is held under in
    ///   `Program::global_values`.
    pub fn find_node_at(&self, name: &FullName, pos: &SourcePos) -> Option<EndNode> {
        let node = self.expr.find_node_at(name, pos);
        if node.is_some() {
            return node;
        }
        // `syn_qual_ty` holds the type as the source writes it, so a type alias written there is
        // found under the name of the alias. `scm` holds the type the alias stands for.
        let node = self.syn_qual_ty.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        if let Some(ref span) = self.decl_src {
            if span.includes_pos_lsp(pos) {
                return Some(EndNode::ValueDecl(name.clone()));
            }
        }
        if let Some(ref span) = self.defn_src {
            if span.includes_pos_lsp(pos) {
                return Some(EndNode::ValueDecl(name.clone()));
            }
        }
        None
    }
}

/// What a global value is defined by.
#[derive(Clone)]
pub enum SymbolExpr {
    /// The expression the name is bound to, as in `id : a -> a; id = |x| x`.
    Simple(TypedExpr),
    /// The implementations of a trait member, one for each `impl` giving the member a definition.
    Method(Vec<TraitMemberImpl>),
}

impl SymbolExpr {
    /// Where the defining expression is written: for a trait member, where the expression of the
    /// first of its implementations is written.
    #[allow(dead_code)]
    pub fn source(&self) -> Option<Span> {
        match self {
            SymbolExpr::Simple(e) => e.expr.source.clone(),
            SymbolExpr::Method(ms) => ms.first().map(|m| m.expr.expr.source.clone()).flatten(),
        }
    }

    /// The smallest node of this definition covering `pos`.
    ///
    /// # Arguments
    /// * `name` — the name of the global value, e.g. `Std::ToString::to_string`, answered as
    ///   `EndNode::ValueDecl` where `pos` is on the left-hand side of a trait member implementation.
    pub fn find_node_at(&self, name: &FullName, pos: &SourcePos) -> Option<EndNode> {
        match self {
            SymbolExpr::Simple(e) => e.find_node_at(pos),
            SymbolExpr::Method(ms) => ms.iter().filter_map(|m| m.find_node_at(name, pos)).next(),
        }
    }

    /// The expressions that define this symbol: the one expression of a value, or the expression
    /// of each implementation of a trait member.
    pub fn exprs(&self) -> Vec<&Arc<ExprNode>> {
        match self {
            SymbolExpr::Simple(te) => vec![&te.expr],
            SymbolExpr::Method(impls) => impls.iter().map(|m| &m.expr.expr).collect(),
        }
    }

    /// Visit every `Expr::Var` occurrence inside this symbol's expressions.
    pub fn walk_var_uses<F: FnMut(&Var, &ExprNode)>(&self, f: &mut F) {
        for expr in self.exprs() {
            expr.walk_var_uses(f);
        }
    }

    /// Visit every node inside this symbol's expressions.
    pub fn walk_nodes<F: FnMut(&ExprNode)>(&self, f: &mut F) {
        for expr in self.exprs() {
            expr.walk_nodes(f);
        }
    }

    /// Visit every pattern (in `Let` / `Match` arms) inside this symbol's expressions.
    pub fn walk_patterns<F: FnMut(&Arc<PatternNode>)>(&self, f: &mut F) {
        for expr in self.exprs() {
            expr.walk_patterns(f);
        }
    }
}

/// Where a body lies in `Program::global_values`: the body of a simple value, or of one
/// implementation of a trait member.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BodyLocation {
    /// The global value.
    pub val_name: FullName,
    /// Which implementation of the trait member, an index into `SymbolExpr::Method`; `None` for a
    /// simple value.
    pub impl_idx: Option<usize>,
}

/// What checking one body produced.
pub struct CheckedBody {
    /// The body, with namespaces resolved and types assigned. Its `opaque_types` is empty; they
    /// are in `opaque_types` here.
    pub te: TypedExpr,
    /// The concrete type each opaque type constructor of the body stands for.
    pub opaque_types: Map<FullName, Vec<OpaqueTyConResolution>>,
    /// The names the body referred to that the module it is defined in has to import, keyed by
    /// that module.
    pub import_required: Map<Name, Vec<FullName>>,
    /// The tolerated diagnostics the check produced. See `check_type` for the rules on what counts
    /// as "tolerated".
    pub diagnostics: Errors,
    /// Whether the check swallowed type errors (`TypeCheckContext::error_tolerant`).
    pub error_tolerant: bool,
}

impl CheckedBody {
    /// Whether a cache may record the body, so that a later run takes it back without checking it.
    ///
    /// A later run reports nothing about a body it takes back, so a cache records only what a strict
    /// check accepted. Two things disqualify a result:
    ///
    /// - a tolerated diagnostic, which the next run owes the user and would not produce again;
    /// - an `error_tolerant` check, which swallows every type error and reports none, so its
    ///   result would enter as a clean entry and the value would be published as type-correct.
    pub fn passed(&self) -> bool {
        !self.error_tolerant && !self.diagnostics.has_diagnostics()
    }
}

/// An expression with all of its subexpressions typed, which is what a type check produces and what
/// the type-check cache holds.
#[derive(Clone, Serialize, Deserialize)]
pub struct TypedExpr {
    /// The expression.
    ///
    /// It and all of its subexpressions have their types resolved, and those types hold only the
    /// type variables that appear in the type signature of this expression.
    pub expr: Arc<ExprNode>,
    /// Equalities to be assumed in the context of this expression.
    ///
    /// For example, consider the following expression:
    /// ```text
    /// extend : [c1 : Collects, c2 : Collects, Elem c1 = e, Elem c2 = e] c1 -> c2 -> c2;
    /// extend = |xs, ys| xs.to_iter.fold(ys, |ys, x| ys.insert(x));
    /// ```
    /// In this case, the `equalities` field consists of two equalities: `Elem c1 = e` and
    /// `Elem c2 = e`.
    ///
    /// This information is what instantiating the typed expression at a concrete type takes: above,
    /// the subexpression `x` has type `e`, so instantiating at
    /// `extend : Array I64 -> Array I64 -> Array I64` proves `x` to have type `I64` through the
    /// equality `Elem c1 = e`.
    pub equalities: Vec<Equality>,
    /// The concrete type each opaque type constructor written in this expression stands for.
    #[serde(default)]
    pub opaque_types: Map<FullName, Vec<OpaqueTyConResolution>>,
}

impl TypedExpr {
    /// `expr` with no equality assumed and no opaque type resolved, as an expression stands before
    /// it is checked.
    pub fn from_expr(expr: Arc<ExprNode>) -> Self {
        TypedExpr {
            expr,
            equalities: vec![],
            opaque_types: Map::default(),
        }
    }

    /// The smallest node of the expression covering `pos`.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        let node = self.expr.find_node_at(pos);
        if node.is_none() {
            return None;
        }
        let node = node.unwrap();
        Some(node)
    }
}

/// One `impl`'s definition of one trait member.
#[derive(Clone)]
pub struct TraitMemberImpl {
    /// The type of this member at the type the trait is implemented for.
    ///
    /// For example, given `impl [a : ToString, b : ToString] (a, b) : ToString {...}`, the type of
    /// the member `to_string` is `[a : ToString, b : ToString] (a, b) -> String`.
    ///
    /// A user may write a type signature in the member implementation, and that signature is what
    /// this field then holds.
    pub scm: Arc<Scheme>,
    /// The type of this member as the trait definition gives it, which is what the signature the
    /// user wrote has to be equivalent to.
    pub scm_via_defn: Arc<Scheme>,
    /// The expression this implementation defines the member as.
    pub expr: TypedExpr,
    /// The module the `impl` is written in.
    ///
    /// This may differ from the first component of the member's namespace: where the `Main` module
    /// implements `SomeType : Eq`, the implementation of `eq` for `SomeType` is defined in `Main`,
    /// while its name as a function is `Std::Eq::eq`.
    pub define_module: Name,
    /// Where each left-hand side name of the member implementation is written. In
    /// `impl MyType : ToString { to_string : MyType -> String; to_string = ...; }` these are the two
    /// occurrences of `to_string`, in the type signature and in the definition.
    pub lhs_srcs: Vec<Span>,
}

impl TraitMemberImpl {
    /// Where this implementation first writes the member's name: in the type signature it writes,
    /// and otherwise in the definition.
    pub fn first_lhs_src(&self) -> Option<Span> {
        self.lhs_srcs.first().cloned()
    }

    /// The smallest node of this implementation covering `pos`.
    ///
    /// # Arguments
    /// * `name` — the name of the global value, e.g. `Std::ToString::to_string`, answered as
    ///   `EndNode::ValueDecl` where `pos` is on a left-hand side name of this implementation.
    pub fn find_node_at(&self, name: &FullName, pos: &SourcePos) -> Option<EndNode> {
        let node = self.expr.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        for span in &self.lhs_srcs {
            if span.includes_pos_lsp(pos) {
                return Some(EndNode::ValueDecl(name.clone()));
            }
        }
        None
    }
}

/// The error reported where the type signature an implementation writes for a trait member is not
/// equivalent to the type the trait's declaration gives that member.
///
/// # Arguments
/// * `scm` — the type the implementation writes for the member.
/// * `scm_via_defn` — the type the declaration gives the member at the type the trait is
///   implemented for.
/// * `impl_src` — where the implementation writes the member.
/// * `decl_src` — where the trait declares the member.
pub fn impl_signature_mismatch_error(
    scm: &Arc<Scheme>,
    scm_via_defn: &Arc<Scheme>,
    impl_src: &Option<Span>,
    decl_src: &Option<Span>,
) -> Errors {
    Errors::from_msg_srcs(
        format!(
            "Type signature in implementation does not match trait definition.\nExpected: `{}`\nFound: `{}`",
            scm_via_defn.unflattened().to_string(),
            scm.unflattened().to_string(),
        ),
        &[impl_src, decl_src],
    )
}

/// The field of a struct or the variant of a union an accessor the compiler defines accesses, as
/// `Program::field_of_accessor` answers it.
pub struct AccessedField {
    /// The struct or the union.
    pub tycon: TyCon,
    /// The name of the field or the variant.
    pub field: Name,
    /// Whether `field` is a variant of a union. Otherwise it is a field of a struct.
    pub is_variant: bool,
    /// What the accessor's name writes before `field`: `set_` for `set_x`, the empty string for a
    /// union's constructor.
    pub prefix: &'static str,
}

/// A module of the program, and the sources it is made of.
#[derive(Clone)]
pub struct ModuleInfo {
    /// The name of the module.
    pub name: Name,
    /// The `module` declaration the module is defined by.
    pub source: Span,
    /// The path of the file the module is declared in, canonicalized when the module was parsed,
    /// or the error canonicalizing it gave. It stays valid when the file is renamed or removed after
    /// the parse, so a program kept parsed still names the file it was read from.
    absolute_source_path: Result<PathBuf, Errors>,
}

impl ModuleInfo {
    /// The module `name` declared by the `module` declaration at `source`.
    pub fn new(name: Name, source: Span) -> ModuleInfo {
        let absolute_source_path = to_absolute_path(&source.input.file_path);
        ModuleInfo {
            name,
            source,
            absolute_source_path,
        }
    }

    /// The path of the file the module is declared in, canonicalized so that two paths leading to
    /// that file give one path.
    pub fn absolute_source_path(&self) -> Result<PathBuf, Errors> {
        self.absolute_source_path.clone()
    }
}

/// A Fix program: the modules linked into it, everything they declare, and the symbols the linked
/// whole is instantiated into.
///
/// A program of a single module is what parsing one source produces, and `link` joins such a program
/// into the one being built.
#[derive(Clone)]
pub struct Program {
    /* AST */
    /// Every global value the program declares, by its full name. A value is defined either by one
    /// expression or by the implementations of a trait member (`SymbolExpr`).
    pub global_values: Map<FullName, GlobalValue>,
    /// The type definitions the program declares, those written in the sources and those the
    /// compiler adds itself.
    pub type_defns: Vec<TypeDefn>,
    /// What the program declares about its types, computed from `type_defns` by
    /// `calculate_type_env` and held from then on.
    pub type_env: TypeEnv,
    /// The traits the program declares, with their aliases and their implementations.
    pub trait_env: TraitEnv,
    /// The value the built program runs: the instantiation of the value
    /// `Configuration::entry_io_value_name` names, or `None` in library mode.
    pub entry_io_value: Option<Arc<ExprNode>>,
    /// The `FFI_EXPORT` statements, each naming a Fix value to publish under a C symbol.
    pub export_statements: Vec<ExportStatement>,
    /// `DEPRECATED[...]` pragmas, accumulated at parse time and consumed in
    /// elaboration to set per-symbol `deprecation` fields.
    pub deprecation_statements: Vec<DeprecationStatement>,
    /// The `TEST[...]` pragmas, each declaring a global value as a test `fix test` runs.
    pub test_statements: Vec<TestStatement>,
    /// The sizes of the tuples the program uses. The type `Std::Tuple{n}` and the trait
    /// implementations a tuple carries are generated for each size here, so two programs using
    /// different sets of sizes are elaborated with different sources of `Std`.
    pub used_tuple_sizes: Vec<u32>,
    /// The import statements of each module, keyed by the importing module. Every module imports
    /// itself, so its own definitions are in scope in it, and a module is linked into the program
    /// exactly when it has an entry here (`is_linked`).
    pub mod_to_import_stmts: Map<Name, Vec<ImportStatement>>,

    /* Instantiated symbols */
    /// The concrete types each opaque type constructor of the program stands for, by the name of
    /// that constructor.
    pub opaque_types: Map<FullName, Vec<OpaqueTyConResolution>>,
    /// Every global value at every type it is used at, by the name that instantiation is known
    /// under. This is what code generation reads.
    pub symbols: Map<FullName, Symbol>,
    /// The instantiations required so far whose expression is yet to be built, which is where
    /// instantiation keeps the work it has left.
    deferred_instantiation: Vec<InstantiationRequest>,

    /* Dependency information */
    /// Every module linked into the program, each with the sources it is made of.
    pub modules: Vec<ModuleInfo>,

    /* Diagnostic */
    /// The errors the compiler carries on past, to report as diagnostics once the work that can
    /// still be done is done.
    pub deferred_errors: Errors,
    /// The bodies whose typed expressions lie in the files of `TYPED_MODULES_PATH`, which
    /// `global_values` holds as they were parsed.
    pub typed_modules: TypedModules,
    /// The names each module refers to and therefore has to import, keyed by that module. The
    /// names of every body are added when the bodies are checked through
    /// `check_bodies_through_memory_cache`; `check_bodies_through_typed_modules` adds those of the
    /// bodies that do not pass.
    pub import_required: Map<Name, Set<FullName>>,

    /* Optimization */
    /// How many optimization steps have run, which numbers the symbol files each step writes.
    pub optimization_step: usize,
}

impl Program {
    /// Adds each name of `other` to the names its module has to import, keeping the ones already
    /// recorded there.
    pub fn merge_import_required(&mut self, other: Map<Name, Vec<FullName>>) {
        for (mod_name, names) in other {
            let entry = self
                .import_required
                .entry(mod_name)
                .or_insert_with(Set::default);
            for name in names {
                entry.insert(name);
            }
        }
    }

    /// The module named `mod_name`, with the sources it is made of.
    pub fn find_mod(&self, mod_name: &Name) -> Option<ModuleInfo> {
        for mod_info in &self.modules {
            if &mod_info.name == mod_name {
                return Some(mod_info.clone());
            }
        }
        None
    }

    /// The expressions the entry point and the exported functions were instantiated as: the entry
    /// point's first, if the program has one, then one for each export statement, in order.
    ///
    /// Panics where an export statement has not been instantiated yet.
    pub fn root_value_exprs(&self) -> Vec<&Arc<ExprNode>> {
        self.entry_io_value
            .iter()
            .chain(
                self.export_statements
                    .iter()
                    .map(|stmt| stmt.instantiated_value()),
            )
            .collect()
    }

    /// The module defined by the source file at `path`, compared by
    /// absolute path.
    pub fn module_of_file(&self, path: &Path) -> Option<&ModuleInfo> {
        let path = to_absolute_path(path).ok()?;
        self.modules
            .iter()
            .find(|mi| mi.absolute_source_path().ok().as_ref() == Some(&path))
    }

    /// The names of the entry point and the exported functions.
    pub fn root_value_names(&self) -> Vec<FullName> {
        self.root_value_exprs()
            .iter()
            .map(|expr| expr.get_var().name.clone())
            .collect()
    }

    /// The symbols the root values reach: the root values themselves, and every symbol the body of
    /// a reached symbol refers to.
    pub fn reached_symbol_names(&self) -> Set<FullName> {
        let mut reached: Set<FullName> = Set::default();
        let mut stack = self.root_value_names();
        while let Some(name) = stack.pop() {
            if reached.insert(name.clone()) {
                stack.extend(self.symbols[&name].expr.as_ref().unwrap().free_vars());
            }
        }
        reached
    }

    /// Whether the entity named `name` is private: its name, or the name of its namespace or module,
    /// starts with `_` (`FullName::is_private`), or it is an accessor the compiler defines for a
    /// field or a variant whose name starts with `_`.
    ///
    /// # Examples
    /// For `type S = struct { _x : I64 }` in `Lib`, `Lib::S::@_x` and `Lib::S::set__x` are private.
    pub fn is_private_entity(&self, name: &FullName) -> bool {
        name.is_private() || self.is_private_field_accessor(name)
    }

    /// Whether `name` is an accessor the compiler defines for a field of a struct or a variant of a
    /// union whose name starts with `_`.
    fn is_private_field_accessor(&self, name: &FullName) -> bool {
        self.field_of_accessor(name)
            .is_some_and(|accessed| is_private_name(&accessed.field))
    }

    /// Whether `name` is a global value the compiler defines for a struct or a union: an accessor of
    /// a field or a variant, or one the compiler uses itself.
    pub fn is_compiler_defined_method(&self, name: &FullName) -> bool {
        self.global_values
            .get(name)
            .is_some_and(|gv| gv.compiler_defined_method)
    }

    /// The trait `name` is a member of, where it is one: `Std::ToString` for
    /// `Std::ToString::to_string`.
    pub fn trait_of_member(&self, name: &FullName) -> Option<TraitId> {
        let (trait_id, member) = TraitId::split_member_fullname(name)?;
        self.trait_env
            .traits
            .get(&trait_id)?
            .declares_member(&member)
            .then_some(trait_id)
    }

    /// The trait that declares the associated type `name`, where one does: `Std::Iterator` for
    /// `Std::Iterator::Item`.
    pub fn trait_of_assoc_type(&self, name: &FullName) -> Option<TraitId> {
        let (trait_id, assoc_name) = TraitId::split_member_fullname(name)?;
        self.trait_env
            .traits
            .get(&trait_id)?
            .declares_assoc_type(&assoc_name)
            .then_some(trait_id)
    }

    /// Whether `tc` is a struct declaring the field `name`.
    pub fn struct_declares_field(&self, tc: &TyCon, name: &Name) -> bool {
        self.type_env
            .tycons()
            .get(tc)
            .is_some_and(|ti| ti.declares_field(name))
    }

    /// Whether `tc` is a union declaring the variant `name`.
    pub fn union_declares_variant(&self, tc: &TyCon, name: &Name) -> bool {
        self.type_env
            .tycons()
            .get(tc)
            .is_some_and(|ti| ti.declares_variant(name))
    }

    /// Whether `tc` is a struct or a union.
    pub fn is_struct_or_union(&self, tc: &TyCon) -> bool {
        self.type_env
            .tycons()
            .get(tc)
            .is_some_and(|ti| matches!(ti.variant, TyConVariant::Struct | TyConVariant::Union))
    }

    /// For the name of an accessor the compiler defines for a field of a struct or a variant of a
    /// union, the field or the variant it accesses. A name lying in the namespace of a struct or a
    /// union is an accessor where it is a field's or a variant's name written after one of the
    /// prefixes of `STRUCT_ACCESSOR_PREFIXES` or `UNION_ACCESSOR_PREFIXES`.
    ///
    /// # Examples
    /// `Lib::Point::set_x` accesses the field `x` of `Lib::Point`, written after `set_`.
    pub fn field_of_accessor(&self, name: &FullName) -> Option<AccessedField> {
        if name.namespace.is_local() {
            return None;
        }
        // The namespace of an accessor is the full name of the struct or the union.
        let tycon = TyCon::new(name.namespace.clone().to_fullname());
        let ty_info = self.type_env.tycons().get(&tycon)?;
        let prefixes: &[&'static str] = match ty_info.variant {
            TyConVariant::Struct => &STRUCT_ACCESSOR_PREFIXES,
            TyConVariant::Union => &UNION_ACCESSOR_PREFIXES,
            TyConVariant::Primitive
            | TyConVariant::Arrow
            | TyConVariant::Array
            | TyConVariant::DynamicObject
            | TyConVariant::ArrayStorage
            | TyConVariant::Opaque => return None,
        };
        prefixes.iter().find_map(|prefix| {
            let field = name.name.strip_prefix(prefix)?;
            ty_info
                .fields
                .iter()
                .any(|f| f.name == field)
                .then(|| AccessedField {
                    is_variant: ty_info.variant == TyConVariant::Union,
                    tycon: tycon.clone(),
                    field: field.to_string(),
                    prefix,
                })
        })
    }

    /// The modules declared in `files`, compared by absolute path, in the order of
    /// `self.modules`. A file that declares no module of this program contributes no module.
    pub fn modules_in_files(&self, files: &[PathBuf]) -> Result<Vec<&ModuleInfo>, Errors> {
        let files = files
            .iter()
            .map(|file| to_absolute_path(file))
            .collect::<Result<Set<_>, _>>()?;
        let mut modules = vec![];
        for module in &self.modules {
            if files.contains(&module.absolute_source_path()?) {
                modules.push(module);
            }
        }
        Ok(modules)
    }

    /// The names of the modules declared in `files`, as `modules_in_files` finds them.
    pub fn modules_from_files(&self, files: &[PathBuf]) -> Result<Vec<Name>, Errors> {
        Ok(self
            .modules_in_files(files)?
            .into_iter()
            .map(|module| module.name.clone())
            .collect())
    }

    /// A program made of the one module `mod_info`, which declares nothing yet and imports itself
    /// and `Std`.
    pub fn single_module(mod_info: ModuleInfo) -> Program {
        let mut fix_mod = Program {
            mod_to_import_stmts: Default::default(),
            type_defns: Default::default(),
            global_values: Default::default(),
            symbols: Default::default(),
            deferred_instantiation: Default::default(),
            trait_env: Default::default(),
            type_env: Default::default(),
            used_tuple_sizes: (0..=TUPLE_SIZE_BASE).collect(),
            modules: Default::default(),
            entry_io_value: None,
            export_statements: vec![],
            deprecation_statements: vec![],
            test_statements: vec![],
            deferred_errors: Errors::empty(),
            typed_modules: TypedModules::default(),
            import_required: Default::default(),
            optimization_step: 0,
            opaque_types: Map::default(),
        };
        fix_mod.add_import_statement_no_verify(ImportStatement::default_self_import(
            mod_info.name.clone(),
        ));
        fix_mod.add_import_statement_no_verify(ImportStatement::default_std_import(
            mod_info.name.clone(),
        ));
        fix_mod.modules.push(mod_info);
        fix_mod
    }

    /// Declares the type `Std::Tuple{tuple_size}`.
    fn add_tuple_defn(&mut self, tuple_size: u32) {
        self.type_defns.push(tuple_defn(tuple_size));
    }

    /// Declares the tuple type of each size the program uses, once per size.
    pub fn add_tuple_defns(&mut self) {
        // Make elements of used_tuple_sizes unique.
        self.used_tuple_sizes.sort();
        self.used_tuple_sizes.dedup();
        let used_tuple_sizes = replace(&mut self.used_tuple_sizes, vec![]);
        for tuple_size in &used_tuple_sizes {
            self.add_tuple_defn(*tuple_size);
        }
        self.used_tuple_sizes = used_tuple_sizes;
    }

    /// The name of the module this program is made of. A program of any other number of modules
    /// panics here.
    pub fn get_name_if_single_module(&self) -> Name {
        let linked_mods = self.linked_mods();
        if linked_mods.len() == 1 {
            return linked_mods.into_iter().next().unwrap();
        }
        panic!("")
    }

    /// Whether the module named `mod_name` is linked into the program.
    pub fn is_linked(&self, mod_name: &Name) -> bool {
        self.mod_to_import_stmts.contains_key(mod_name)
    }

    /// Records each statement of `imports` under the module importing it, rejecting a module that
    /// imports itself and letting an explicit `Std` import take the place of the default one. Every
    /// statement is looked at, so a rejected one leaves the rest recorded.
    pub fn add_import_statements(&mut self, imports: Vec<ImportStatement>) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for stmt in imports {
            errors.eat_err(self.add_import_statement(stmt));
        }
        errors.to_result()
    }

    /// Records `import_statement` under the module importing it. A module importing itself is
    /// rejected, and an explicit `Std` import takes the place of the default `Std` import that
    /// module was given.
    pub fn add_import_statement(
        &mut self,
        import_statement: ImportStatement,
    ) -> Result<(), Errors> {
        // Refuse importing the module itself.
        if import_statement.module_name == import_statement.importer {
            return Err(Errors::from_msg_srcs(
                format!(
                    "Module `{}` cannot import itself.",
                    import_statement.module_name.to_string()
                ),
                &[&import_statement.source],
            ));
        }

        // When user imports `Std` explicitly, remove the default `Std` import statement.
        if import_statement.module_name == STD_NAME {
            let stmts = self
                .mod_to_import_stmts
                .get_mut(&import_statement.importer)
                .unwrap();
            *stmts = replace(stmts, vec![])
                .into_iter()
                .filter(|stmt| {
                    !(stmt.module_name == STD_NAME && stmt.origin == ImportOrigin::Default)
                })
                .collect();
        }

        self.add_import_statement_no_verify(import_statement);

        Ok(())
    }

    /// Records `import_statement` under the module importing it, as it stands.
    /// `add_import_statement` is where a statement a source writes goes: it rejects a module
    /// importing itself, and lets an explicit `Std` import replace the default one.
    pub fn add_import_statement_no_verify(&mut self, import_statement: ImportStatement) {
        let importer = &import_statement.importer;
        if let Some(stmts) = self.mod_to_import_stmts.get_mut(importer) {
            stmts.push(import_statement);
        } else {
            self.mod_to_import_stmts
                .insert(importer.clone(), vec![import_statement]);
        }
    }

    /// Records an import of `ImportOrigin::AbsolutePath` for every absolute path — `::Mod::Ns::name`,
    /// in a value or in a type position — that `abs_path_uses` carries, so that writing the path is
    /// what makes the module it names a dependency of `current_module`.
    ///
    /// Each import takes the shape a written `import Mod::Ns::name;` gives, with the span of every
    /// token of the path. A path into `current_module`, and one a statement of the module already
    /// takes in, is left as it stands.
    pub fn inject_abs_path_imports(
        &mut self,
        current_module: &Name,
        abs_path_uses: Vec<(FullName, Vec<Span>)>,
    ) {
        for (abs_path, path_spans) in abs_path_uses {
            if abs_path.module() == *current_module {
                // Self-imports are already added unconditionally.
                continue;
            }
            // `Program::single_module` gives `current_module` its entry, holding the default
            // imports of the module itself and of `Std`, so the entry is there to read.
            let existing = self.mod_to_import_stmts.get(current_module).unwrap();
            if existing.iter().any(|stmt| stmt.covers(&abs_path)) {
                continue;
            }
            self.add_import_statement_no_verify(ImportStatement::for_absolute_path(
                current_module.clone(),
                abs_path,
                &path_spans,
            ));
        }
    }

    /// Every import statement of the program, the ones the compiler adds included, over all the modules
    /// linked into it.
    pub fn import_statements(&self) -> Vec<ImportStatement> {
        self.mod_to_import_stmts
            .values()
            .flat_map(|stmts| stmts.iter())
            .cloned()
            .collect()
    }

    /// Adds the trait definitions, the trait implementations and the trait aliases to what the
    /// program declares about its traits.
    pub fn add_traits(
        &mut self,
        trait_infos: Vec<TraitDefn>,
        trait_impls: Vec<TraitImpl>,
        trait_aliases: Vec<TraitAlias>,
    ) -> Result<(), Errors> {
        self.trait_env.add(trait_infos, trait_impls, trait_aliases)
    }

    /// Adds `type_defns` to the type definitions the program declares, keeping the ones it already
    /// holds.
    pub fn add_type_defns(&mut self, mut type_defns: Vec<TypeDefn>) {
        self.type_defns.append(&mut type_defns);
    }

    /// Builds `type_env` from the program's type definitions and the built-in type constructors,
    /// giving each type variable written on the right-hand side of a definition its kind. A name
    /// two definitions declare is reported as an error, and the second definition is left out of
    /// the environment.
    pub fn calculate_type_env(&mut self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        let mut tycons = builtin_tycons();
        let mut aliases: Map<TyCon, TyAliasInfo> = Map::default();
        for type_decl in &mut self.type_defns {
            // Set kinds of type variables in the right hand side of type definition.
            type_decl.set_kinds_in_value()?;

            // Check duplicate type definition.
            let tycon = type_decl.tycon();
            if tycons.contains_key(&tycon) || aliases.contains_key(&tycon) {
                let other_src = if tycons.contains_key(&tycon) {
                    let ti = tycons.get(&tycon).unwrap();
                    ti.source.clone()
                } else {
                    let ta = aliases.get(&tycon).unwrap();
                    ta.source.clone()
                };
                errors.append(Errors::from_msg_srcs(
                    format!("Duplicate definitions of type `{}`.", tycon.to_string()),
                    &[
                        &type_decl.source.as_ref().map(|s| s.to_head_character()),
                        &other_src.as_ref().map(|s| s.to_head_character()),
                    ],
                ));
                continue;
            }
            if type_decl.is_alias() {
                aliases.insert(tycon.clone(), type_decl.alias_info());
            } else {
                tycons.insert(tycon.clone(), type_decl.tycon_info(&[]));
            }
            // A struct also gets, per field, the type constructor of the struct with that field
            // punched out, which is what `act_` and `mod_` hold the rest of the struct in while the
            // field is out.
            if let TypeDeclValue::Struct(s) = &type_decl.value {
                for i in 0..s.fields.len() {
                    let mut punched_tycon = tycon.clone();
                    punched_tycon.into_punched_type_name(i);
                    tycons.insert(punched_tycon, type_decl.tycon_info(&[i]));
                }
            }
        }
        // Create type environment.
        self.type_env = TypeEnv::new(tycons, aliases);

        errors.to_result()
    }

    /// What the program declares about its types. A `TypeEnv` holds its tables behind shared
    /// pointers, so the copy this hands out reads the tables the program holds.
    pub fn type_env(&self) -> TypeEnv {
        self.type_env.clone()
    }

    /// The type of every top-level symbol of the program, by name. Compiling one unit needs the
    /// types of the symbols the other units define as well, since this unit's code refers to them,
    /// so this covers the whole program rather than any one unit.
    pub fn global_types(&self) -> Map<FullName, Arc<TypeNode>> {
        self.symbols
            .iter()
            .map(|(name, symbol)| (name.clone(), symbol.ty.clone()))
            .collect()
    }

    /// The name of every type constructor and of every type alias the program declares, which are
    /// the names a type written in a source can resolve to.
    pub fn tycon_names_with_aliases(&self) -> Set<FullName> {
        self.tycon_sources_with_aliases().into_keys().collect()
    }

    /// The name of every type constructor and every type alias, each with the declaration that
    /// declares it.
    pub fn tycon_sources_with_aliases(&self) -> Map<FullName, Option<Span>> {
        let type_env = self.type_env();
        let tycons = type_env
            .tycons()
            .iter()
            .map(|(tycon, info)| (tycon.name.clone(), info.source.clone()));
        let aliases = type_env
            .aliases
            .iter()
            .map(|(tycon, info)| (tycon.name.clone(), info.source.clone()));
        tycons.chain(aliases).collect()
    }

    /// How many type parameters each associated type declared in the program takes, by the full
    /// name it is written under: the namespace of the trait declaring it, and its own name.
    pub fn assoc_ty_to_arity(&self) -> Map<FullName, usize> {
        self.trait_env.assoc_ty_to_arity()
    }

    /// The name of every trait and of every trait alias the program declares, which are the names a
    /// constraint written in a source can resolve to.
    pub fn trait_names_with_aliases(&self) -> Set<FullName> {
        self.trait_env.trait_names()
    }

    /// Every trait the program declares, the trait aliases among them.
    pub fn traits_with_aliases(&self) -> Vec<TraitId> {
        self.trait_env.traits_with_aliases()
    }

    /// Registers a global value a source defines, whose body is `expr` and whose type is `qual_ty`.
    ///
    /// # Arguments
    /// * `decl_src` — where the value's type signature is written.
    /// * `defn_src` — where the left hand side of the value's definition is written.
    /// * `document` — the documentation of the value, for a value whose `decl_src` is unavailable;
    ///   otherwise the documentation is read from the source code.
    pub fn add_global_value(
        &mut self,
        name: FullName,
        (expr, qual_ty): (Arc<ExprNode>, QualType),
        decl_src: Option<Span>,
        defn_src: Option<Span>,
        document: Option<String>,
    ) -> Result<(), Errors> {
        self.add_global_value_gv(
            name,
            GlobalValue {
                decl_src,
                defn_src,
                document,
                ..GlobalValue::simple(qual_ty, expr)
            },
        )
    }

    /// Programmatically register a `DEPRECATED[...]` pragma for a global
    /// value, attaching the given user-facing message to `target`. The pragma
    /// is processed during elaboration just like a source-level pragma.
    pub fn add_deprecation(&mut self, target: FullName, message: String) {
        self.deprecation_statements.push(DeprecationStatement {
            target: PragmaTarget {
                name: target,
                name_src: None,
                origin_namespace: NameSpace::local(),
            },
            message,
            src: None,
        });
    }

    /// Registers a method the compiler defines for a type, such as `@{field}` or `set_{field}`,
    /// whose body is `expr` and whose type is `qual_ty`. Such a method is left out of the documentation
    /// `fix docs` writes.
    ///
    /// The type aliases of `qual_ty` have to be expanded.
    ///
    /// # Arguments
    /// * `document` — the documentation shown for the method, which has no declaration in a source
    ///   to carry one.
    pub fn add_compiler_defined_method(
        &mut self,
        name: FullName,
        (expr, qual_ty): (Arc<ExprNode>, QualType),
        document: Option<String>,
    ) -> Result<(), Errors> {
        // When the compiler automatically adds functions to user-defined modules,
        // the symbol names and type names used in those functions should not require the user to import them.
        // Therefore, convert all global names to absolute names before registering.
        let expr = expr.global_to_absolute();
        let qual_ty = qual_ty.global_to_absolute();
        self.add_global_value_gv(
            name,
            GlobalValue {
                scm: Some(Scheme::generalize(qual_ty.clone())),
                document,
                compiler_defined_method: true,
                ..GlobalValue::simple(qual_ty, expr)
            },
        )
    }

    /// Registers an already-built global value under `name`, reporting an error that points at
    /// both declarations when the name is taken.
    pub fn add_global_value_gv(&mut self, name: FullName, gv: GlobalValue) -> Result<(), Errors> {
        // Check duplicate definition.
        if self.global_values.contains_key(&name) {
            let this = gv.decl_src.map(|s| s.to_head_character());
            let other = self
                .global_values
                .get(&name)
                .unwrap()
                .decl_src
                .as_ref()
                .map(|s| s.to_head_character());
            return Err(Errors::from_msg_srcs(
                format!(
                    "Duplicate definition for global value: `{}`.",
                    name.to_string()
                ),
                &[&this, &other],
            ));
        }
        self.global_values.insert(name, gv);
        Ok(())
    }

    /// Pairs each definition with the type signature carrying the same name and registers the
    /// pairs as global values. A name that carries two definitions, two signatures, a definition
    /// without a signature, or a signature without a definition is reported as an error.
    pub fn add_global_values(
        &mut self,
        defns: Vec<GlobalValueDefn>,
        decls: Vec<GlobalValueDecl>,
    ) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        /// The two halves of one global value, collected while pairing them up by name. A half
        /// stays `None` until it is met.
        struct GlobalValue {
            /// The definition, e.g. `main = println("Hello World");`.
            defn: Option<GlobalValueDefn>,
            /// The type signature, e.g. `main : IO ();`.
            decl: Option<GlobalValueDecl>,
        }
        let mut global_values: Map<FullName, GlobalValue> = Default::default();

        // Register definitions checking duplication.
        for defn in defns {
            if !global_values.contains_key(&defn.name) {
                global_values.insert(
                    defn.name.clone(),
                    GlobalValue {
                        defn: Some(defn),
                        decl: None,
                    },
                );
            } else {
                let gv = global_values.get_mut(&defn.name).unwrap();
                if gv.defn.is_some() {
                    errors.append(Errors::from_msg_srcs(
                        format!(
                            "Duplicate definition for global value: `{}`.",
                            defn.name.to_string()
                        ),
                        &[
                            &defn.src.map(|s| s.to_head_character()),
                            &gv.defn
                                .as_ref()
                                .unwrap()
                                .src
                                .as_ref()
                                .map(|s| s.to_head_character()),
                        ],
                    ));
                } else {
                    gv.defn = Some(defn);
                }
            }
        }

        // Register definitions checking duplication.
        for decl in decls {
            if !global_values.contains_key(&decl.name) {
                global_values.insert(
                    decl.name.clone(),
                    GlobalValue {
                        decl: Some(decl),
                        defn: None,
                    },
                );
            } else {
                let gv = global_values.get_mut(&decl.name).unwrap();
                if gv.decl.is_some() {
                    errors.append(Errors::from_msg_srcs(
                        format!("Duplicate declaration for `{}`.", decl.name.to_string()),
                        &[
                            &decl.src.map(|s| s.to_head_character()),
                            &gv.decl
                                .as_ref()
                                .unwrap()
                                .src
                                .as_ref()
                                .map(|s| s.to_head_character()),
                        ],
                    ));
                } else {
                    gv.decl = Some(decl);
                }
            }
        }

        // Check that declarations and definitions are paired.
        for (name, gv) in global_values {
            if gv.defn.is_none() {
                errors.append(Errors::from_msg_srcs(
                    format!("Global value `{}` lacks its definition.", name.to_string()),
                    &[&gv.decl.unwrap().src.as_ref().map(|s| s.to_head_character())],
                ));
            } else if gv.decl.is_none() {
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "Global value `{}` lacks its type signature.",
                        name.to_string()
                    ),
                    &[&gv.defn.unwrap().src.as_ref().map(|s| s.to_head_character())],
                ));
            } else {
                let decl_src = gv.decl.as_ref().unwrap().src.clone();
                let defn_src = gv.defn.as_ref().unwrap().src.clone();
                errors.eat_err(self.add_global_value(
                    name,
                    (gv.defn.unwrap().expr, gv.decl.unwrap().qual_ty),
                    decl_src,
                    defn_src,
                    None,
                ));
            }
        }

        errors.to_result()
    }

    /// The body at `loc`: the expression, the type scheme it is checked against, and the module it
    /// is defined in.
    pub fn body_at(&self, loc: &BodyLocation) -> (&TypedExpr, &Arc<Scheme>, Name) {
        let gv = &self.global_values[&loc.val_name];
        match (&gv.expr, loc.impl_idx) {
            (SymbolExpr::Simple(te), None) => (te, gv.scm(), loc.val_name.module()),
            (SymbolExpr::Method(impls), Some(i)) => {
                let impl_ = &impls[i];
                (&impl_.expr, &impl_.scm, impl_.define_module.clone())
            }
            _ => panic!(
                "`{}` is not the kind of value its location says",
                loc.val_name.to_string()
            ),
        }
    }

    /// The identity under which the body at `loc` is cached: the name of the value and the type the
    /// body is checked against.
    pub fn entity_identity_at(&self, loc: &BodyLocation) -> EntityIdentity {
        let (_te, scm, _def_mod) = self.body_at(loc);
        entity_identity(&loc.val_name, scm)
    }

    /// Every body of the global values named in `val_names`: a simple value's body, and each
    /// implementation of a trait member that `method_impl_filter` accepts.
    pub fn body_locations(
        &self,
        val_names: &[FullName],
        method_impl_filter: impl Fn(&TraitMemberImpl) -> bool,
    ) -> Vec<BodyLocation> {
        let mut locs = vec![];
        for val_name in val_names {
            match &self.global_values[val_name].expr {
                SymbolExpr::Simple(_) => locs.push(BodyLocation {
                    val_name: val_name.clone(),
                    impl_idx: None,
                }),
                SymbolExpr::Method(impls) => {
                    for (i, impl_) in impls.iter().enumerate() {
                        if method_impl_filter(impl_) {
                            locs.push(BodyLocation {
                                val_name: val_name.clone(),
                                impl_idx: Some(i),
                            });
                        }
                    }
                }
            }
        }
        locs
    }

    /// Every body defined in `modules`: a simple value whose name is in one of them, and each
    /// implementation of a trait member defined in one of them.
    ///
    /// # Arguments
    /// * `target_symbols` — when `Some`, restrict the bodies to those of the global values whose
    ///   name is in the slice.
    pub fn body_locations_in_modules(
        &self,
        modules: &[Name],
        target_symbols: Option<&[FullName]>,
    ) -> Vec<BodyLocation> {
        let target_set: Option<Set<&FullName>> = target_symbols.map(|s| s.iter().collect());
        let names: Vec<FullName> = self
            .global_values
            .iter()
            .filter(|(name, _)| target_set.as_ref().map_or(true, |set| set.contains(name)))
            .filter(|(name, gv)| match gv.expr {
                SymbolExpr::Simple(_) => modules.contains(&name.module()),
                // Methods are filtered by the module their implementations are defined in.
                SymbolExpr::Method(_) => true,
            })
            .map(|(name, _)| name.clone())
            .collect();
        self.body_locations(&names, |method| modules.contains(&method.define_module))
    }

    /// Resolves namespaces in the body at `loc` and type-checks it. For a trait method
    /// implementation, first checks that its signature agrees with the trait member definition.
    ///
    /// # Arguments
    /// * `nrenv` — the environment `create_name_resolution_env` gives.
    ///
    /// # Returns
    /// * `Ok(checked)` — the body was checked; `checked.diagnostics` may still carry tolerated
    ///   diagnostics from `check_type` (holes, cannot-infer, unsatisfied predicates, disjoint
    ///   equalities). The caller should always install `checked` (so the LSP can hover on it) and
    ///   propagate its diagnostics.
    /// * `Err(errs)` — the check stopped before it produced a typed expression, as when the
    ///   signature of a trait method implementation disagrees with the trait member.
    pub fn check_body(
        &self,
        loc: &BodyLocation,
        nrenv: &Arc<NameResolutionEnv>,
        tc: &TypeCheckContext,
    ) -> Result<CheckedBody, Errors> {
        let (body, req_scm, def_mod) = self.body_at(loc);
        if let Some(impl_idx) = loc.impl_idx {
            let gv = &self.global_values[&loc.val_name];
            let SymbolExpr::Method(impls) = &gv.expr else {
                unreachable!()
            };
            let impl_ = &impls[impl_idx];
            // Check that the type signature given by implementor is equivalent to the type scheme
            // obtained from the trait member definition.
            if UnifOrOtherErr::extract_others(tc.check_scheme_equivalent(
                req_scm,
                &impl_.scm_via_defn,
                &[],
            ))?
            .is_err()
            {
                return Err(impl_signature_mismatch_error(
                    req_scm,
                    &impl_.scm_via_defn,
                    &body.expr.source.as_ref().map(|s| s.to_head_character()),
                    &gv.decl_src.as_ref().map(|s| s.to_head_character()),
                ));
            }
        }

        let (mut te, mut nrctx, mut tc) = self.resolve_body(body, &def_mod, nrenv, tc)?;
        let (typed_expr, diagnostics) = tc.check_type(te.expr.clone(), req_scm.clone())?;
        te.expr = typed_expr;
        // Fill in the concrete rhs for opaque type resolutions set up during desugaring.
        tc.fill_opaque_concrete_types(&mut te.opaque_types);
        te.equalities = tc.local_assumed_eqs;

        // The names the expression refers to that its module has to import.
        nrctx.add_import_required(tc.import_required);

        Ok(CheckedBody {
            opaque_types: take(&mut te.opaque_types),
            te,
            import_required: nrctx.import_required,
            diagnostics,
            error_tolerant: tc.error_tolerant,
        })
    }

    /// The scheme the body at `loc` has, inferred with no regard to the type the value is declared
    /// with, as the body of `itself` where it is given (see `TypeCheckContext::infer_scheme`).
    ///
    /// # Arguments
    /// * `nrenv` — the environment `create_name_resolution_env` gives.
    pub fn infer_body_scheme(
        &self,
        loc: &BodyLocation,
        itself: Option<&FullName>,
        nrenv: &Arc<NameResolutionEnv>,
        tc: &TypeCheckContext,
    ) -> Result<Arc<Scheme>, Errors> {
        let (body, mut tc) = self.body_to_infer(loc, nrenv, tc)?;
        let (_typed_expr, scheme) = tc.infer_scheme(body, itself)?;
        Ok(scheme)
    }

    /// The body at `loc` with the names and the type aliases in it resolved, and a copy of `tc`
    /// that infers its scheme.
    fn body_to_infer(
        &self,
        loc: &BodyLocation,
        nrenv: &Arc<NameResolutionEnv>,
        tc: &TypeCheckContext,
    ) -> Result<(Arc<ExprNode>, TypeCheckContext), Errors> {
        let (body, _req_scm, def_mod) = self.body_at(loc);
        let (te, _nrctx, tc) = self.resolve_body(body, &def_mod, nrenv, tc)?;
        Ok((te.expr, tc))
    }

    /// The body `te` of the module `def_mod` with the names and the type aliases in it resolved in
    /// that module, the context the names were resolved in, and a copy of `tc` that checks a body
    /// of that module.
    fn resolve_body(
        &self,
        te: &TypedExpr,
        def_mod: &Name,
        nrenv: &Arc<NameResolutionEnv>,
        tc: &TypeCheckContext,
    ) -> Result<(TypedExpr, NameResolutionContext, TypeCheckContext), Errors> {
        let mut nrctx = NameResolutionContext::new(def_mod.clone(), nrenv.clone());
        let mut te = te.clone();
        te.expr = te.expr.resolve_namespace(&mut nrctx)?;
        te.expr = te.expr.resolve_type_aliases(&tc.type_env)?;
        Ok((te, nrctx, self.context_for_module(tc, def_mod)))
    }

    /// A copy of `tc` that checks a body of the module `def_mod`.
    fn context_for_module(&self, tc: &TypeCheckContext, def_mod: &Name) -> TypeCheckContext {
        let mut tc = tc.clone();
        tc.current_module = Some(self.find_mod(def_mod).unwrap());
        tc
    }

    /// Checks the bodies at `locs` on the compiler threads, answering with the result of each in
    /// the order of `locs`.
    pub fn check_bodies(
        &self,
        locs: Vec<BodyLocation>,
        tc: &TypeCheckContext,
    ) -> Vec<(BodyLocation, Result<CheckedBody, Errors>)> {
        let nrenv = self.create_name_resolution_env();
        // The cost of checking one value is highly uneven, so each thread takes the next task as
        // soon as it finishes one.
        map_on_compiler_threads(locs, tc.num_worker_threads, |loc| {
            let checked = self.check_body(&loc, &nrenv, tc);
            (loc, checked)
        })
    }

    /// Puts what checking the body at `loc` produced into `self`: the typed expression in place of
    /// the body, the concrete types of its opaque types, and the names its module has to import.
    /// Answers with the tolerated diagnostics the check produced.
    pub fn install_checked_body(&mut self, loc: &BodyLocation, checked: CheckedBody) -> Errors {
        self.add_opaque_types(checked.opaque_types);
        self.merge_import_required(checked.import_required);
        self.replace_body(loc, checked.te);
        checked.diagnostics
    }

    /// Puts `te` in place of the body at `loc`.
    fn replace_body(&mut self, loc: &BodyLocation, te: TypedExpr) {
        let gv = self.global_values.get_mut(&loc.val_name).unwrap();
        match (&mut gv.expr, loc.impl_idx) {
            (SymbolExpr::Simple(e), None) => *e = te,
            (SymbolExpr::Method(impls), Some(i)) => impls[i].expr = te,
            _ => unreachable!(),
        }
    }

    /// The body at `loc` with its names resolved as far as that goes without a type check. The
    /// names of its types are resolved and its type aliases expanded, or, where either fails, the
    /// body is kept as written. Then each variable and union variant that one entity alone in scope
    /// can stand for is resolved to it.
    fn body_with_names_resolved(
        &self,
        loc: &BodyLocation,
        nrenv: &Arc<NameResolutionEnv>,
        tc: &TypeCheckContext,
    ) -> TypedExpr {
        let (body, _req_scm, def_mod) = self.body_at(loc);
        let (mut te, tc) = match self.resolve_body(body, &def_mod, nrenv, tc) {
            Ok((te, _nrctx, tc)) => (te, tc),
            Err(_) => (body.clone(), self.context_for_module(tc, &def_mod)),
        };
        te.expr = tc.resolve_names_by_scope(&te.expr);
        te
    }

    /// Adds the concrete types the opaque type constructors of one body stand for to
    /// `self.opaque_types`.
    pub fn add_opaque_types(&mut self, opaque_types: Map<FullName, Vec<OpaqueTyConResolution>>) {
        for (k, mut v) in opaque_types {
            self.opaque_types.entry(k).or_default().append(&mut v);
        }
    }

    /// Builds the program-wide table that name resolution reads: every type constructor, trait
    /// and associated type a capitalized name can resolve to, plus each module's import
    /// statements. A `NameResolutionContext` fixes the module a name is written in and shares
    /// this table.
    pub fn create_name_resolution_env(&self) -> Arc<NameResolutionEnv> {
        Arc::new(NameResolutionEnv::new(
            &self.tycon_names_with_aliases(),
            &self.trait_names_with_aliases(),
            self.assoc_ty_to_arity(),
            self.mod_to_import_stmts.clone(),
            self.modules.clone(),
        ))
    }

    /// Resolves namespaces in, and type-checks, the bodies of the global values declared in
    /// `modules`, serving from `cache` each body it holds under the `module_dependency_hash` of the
    /// body's module, and storing there each body that passes.
    ///
    /// # Arguments
    /// * `target_symbols` — when `Some`, restrict checking to globals
    ///   whose name is in the slice; when `None`, check every global
    ///   declared in `modules`.
    pub fn check_bodies_through_memory_cache(
        &mut self,
        tc: &TypeCheckContext,
        modules: &[Name],
        target_symbols: Option<&[FullName]>,
        cache: &SharedTypeCheckCache,
        config: &Configuration,
    ) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        // Serve the bodies the cache holds.
        let mut module_hashes: Map<Name, String> = Map::default();
        let mut to_check = vec![];
        for loc in self.body_locations_in_modules(modules, target_symbols) {
            let (_te, scm, module) = self.body_at(&loc);
            let module_hash = match module_hashes.get(&module) {
                Some(hash) => hash.clone(),
                None => {
                    let hash = self.module_dependency_hash(&module, config)?;
                    module_hashes.insert(module, hash.clone());
                    hash
                }
            };
            match cache.load(&loc.val_name, scm, &module_hash) {
                Some(mut te) => {
                    let checked = CheckedBody {
                        opaque_types: take(&mut te.opaque_types),
                        te,
                        import_required: Map::default(),
                        diagnostics: Errors::empty(),
                        error_tolerant: false,
                    };
                    errors.append(self.install_checked_body(&loc, checked));
                }
                None => to_check.push((loc, module_hash)),
            }
        }

        // Check the rest, and store what passes.
        let locs = to_check.iter().map(|(loc, _)| loc.clone()).collect();
        let results = self.check_bodies(locs, tc);
        let mut nrenv: Option<Arc<NameResolutionEnv>> = None;
        for ((loc, module_hash), (checked_loc, checked)) in to_check.into_iter().zip(results) {
            assert!(loc == checked_loc, "a check answered for another body");
            match checked {
                Ok(checked) => {
                    if checked.passed() {
                        let (_te, scm, _module) = self.body_at(&loc);
                        let te = TypedExpr {
                            opaque_types: checked.opaque_types.clone(),
                            ..checked.te.clone()
                        };
                        cache.save(&te, &loc.val_name, scm, &module_hash);
                    }
                    // Carry tolerated diagnostics (holes, cannot-infer, etc.) forward, but still
                    // install the typed expression so the LSP can hover on its sub-expressions.
                    errors.append(self.install_checked_body(&loc, checked));
                }
                Err(e) => {
                    errors.append(e);
                    // A body that fails its check keeps the names it writes resolved, so that the
                    // language server finds what they refer to.
                    let nrenv = nrenv.get_or_insert_with(|| self.create_name_resolution_env());
                    let te = self.body_with_names_resolved(&loc, nrenv, tc);
                    self.replace_body(&loc, te);
                }
            }
        }

        // The concrete types of opaque types are known only once the values are checked, and a
        // cycle among them has to be reported before instantiation puts each in the other's place.
        errors.eat_err(self.validate_opaque_types_are_acyclic(tc));

        errors.to_result()
    }

    /// The expression of the symbol `request` asks for: the typed expression of its generic value
    /// specialized to the types the request gives the value's type variables, picking the
    /// matching implementation when the value is a trait member.
    ///
    /// Assumes that the bodies of all global values have been checked, by
    /// `check_bodies_through_typed_modules` or `check_bodies_through_memory_cache`.
    fn instantiate_symbol(
        &mut self,
        request: &InstantiationRequest,
        tc: &TypeCheckContext,
    ) -> Result<Arc<ExprNode>, Errors> {
        let gv = self.global_values.get(&request.generic_name).unwrap();
        let instance_ty =
            self.instance_type_with_resolved_args(gv.scm(), &request.ty_before_resolution, tc);

        // Select the body to specialize.
        let impl_idx = match &gv.expr {
            SymbolExpr::Simple(_) => None,
            SymbolExpr::Method(impls) => {
                let mut matching = None;
                for (i, method) in impls.iter().enumerate() {
                    if tc.are_unifiable(&method.scm_via_defn.ty, &instance_ty)? {
                        matching = Some(i);
                        break;
                    }
                }
                Some(matching.unwrap_or_else(|| {
                    panic!(
                        "no implementation of `{}` has the type `{}`",
                        request.generic_name.to_string(),
                        instance_ty.to_string()
                    )
                }))
            }
        };
        let te = self.typed_body(
            &BodyLocation {
                val_name: request.generic_name.clone(),
                impl_idx,
            },
            tc,
        )?;

        // Specialize the typed expression, and then resolve its opaque types.
        let mut tc = tc.clone();
        tc.assert_freshness();
        tc.unify(te.expr.type_.as_ref().unwrap(), &instance_ty)
            .ok()
            .unwrap();
        for eq in &te.equalities {
            tc.unify(&eq.lhs(), &eq.value).ok().unwrap();
        }
        let expr = tc.fix_types(te.expr.clone())?;
        // Reject indeterminate types here so instantiation never
        // proceeds with one (`fix_types` only substitutes; it does not
        // verify that every type variable was solved).
        tc.check_types_are_fixed(&expr)?;
        let expr = remove_opaque_wrapper_func(expr);
        // The references in the body are instantiated before the resolution, which loses the
        // types the referenced values' type variables are given (`InstantiationRequest`).
        let expr = self.instantiate_expr(&expr, &mut tc)?;
        let expr = resolve_opaque_tycon_in_expr(&expr, &self.opaque_types);
        // Reduce associated types newly exposed by opaque-tycon resolution:
        // an opaque rhs may carry an `AssocTy` whose arguments only become
        // concrete here (e.g. `Item it` with `it := RangeIterator` becomes
        // `Item RangeIterator`, reducible to `I64` via the trait instance).
        let expr = tc.fix_types(expr)?;
        assert!(
            expr.type_.as_ref().unwrap() == &request.ty,
            "the body of `{}` has the type `{}`, where its reference has `{}`",
            request.generic_name.to_string(),
            expr.type_.as_ref().unwrap().to_string(),
            request.ty.to_string()
        );
        Ok(expr)
    }

    /// Returns the type of `scm` with each type variable replaced by the type `instance` gives it,
    /// with the opaque types in that type resolved.
    ///
    /// The types given to the type variables of `scm` decide which body runs, so their opaque
    /// types are resolved: the implementation of a trait member is selected by the type given to
    /// the trait's type variable. In `?r Leaf -> Outer::outer_iter::?z (?r Leaf)`, where `?r Leaf`
    /// resolves to `Wrap Leaf`, the trait's type variable is given `Wrap Leaf`, which matches the
    /// implementation for `Wrap a`. The opaque types that `scm` itself writes stay as they are,
    /// applied to these types, because the type of the body writes the same ones.
    ///
    /// # Arguments
    /// * `instance` — an instance of the type of `scm` that holds no type variable.
    fn instance_type_with_resolved_args(
        &self,
        scm: &Arc<Scheme>,
        instance: &Arc<TypeNode>,
        tc: &TypeCheckContext,
    ) -> Arc<TypeNode> {
        let mut tc = tc.clone();
        tc.assert_freshness();
        tc.unify(&scm.ty, instance).ok().unwrap();
        let mut args = Substitution::default();
        for tv in scm.ty.free_vars_vec() {
            let arg = tc.substitute_type(&type_from_tyvar(tv.clone()));
            let arg = resolve_opaque_type_in_type(&arg, &self.opaque_types);
            assert!(args.merge(&Substitution::single(&tv.name, arg)));
        }
        args.substitute_type(&scm.ty)
    }

    /// Builds the symbol of every request queued in `deferred_instantiation`, and adds it to
    /// `symbols`. Building a symbol queues the requests its body makes, so this runs until the
    /// queue drains.
    pub fn instantiate_symbols(&mut self, tc: &TypeCheckContext) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        while let Some(request) = self.deferred_instantiation.pop() {
            let expr = match self.instantiate_symbol(&request, tc) {
                Ok(expr) => Some(expr),
                Err(errs) => {
                    errors.append(errs);
                    None
                }
            };
            let sym = Symbol {
                name: request.name,
                generic_name: request.generic_name,
                ty: request.ty,
                expr,
                inline_into_callers: false,
            };
            self.symbols.insert(sym.name.clone(), sym);
        }
        errors.to_result()
    }

    /// Instantiates the program's entry point, the value `entry_io_value_name`, at type `IO ()`
    /// and stores it in `entry_io_value`.
    pub fn instantiate_entry_io_value(
        &mut self,
        tc: &TypeCheckContext,
        entry_io_value_name: &FullName,
    ) -> Result<(), Errors> {
        let entry_ty = make_io_unit_ty();
        let (expr, _ty) =
            self.instantiate_exported_value(entry_io_value_name, Some(entry_ty), &None, tc)?;
        self.entry_io_value = Some(expr);
        Ok(())
    }

    /// Instantiates the value named by each export statement, recording the
    /// instantiated expression and its exported function type back into the
    /// statement.
    pub fn instantiate_exported_values(&mut self, tc: &TypeCheckContext) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        let mut export_stmts = replace(&mut self.export_statements, vec![]);
        for stmt in &mut export_stmts {
            errors.eat_err_or(
                self.instantiate_exported_value(&stmt.target.name, None, &stmt.src, tc),
                |(instantiated_expr, exported_ty)| {
                    stmt.function_type = Some(exported_ty);
                    stmt.value_expr = Some(instantiated_expr);
                },
            );
        }
        errors.to_result()?;
        self.export_statements = export_stmts;
        Ok(())
    }

    /// Instantiates the global value `value_name` for export, returning the
    /// instantiated expression together with the function type it is exported at.
    ///
    /// # Arguments
    /// * `required_ty` — the type the value is required to have, e.g. `IO ()`
    ///   for `Main::main`; `None` accepts the type the user declared.
    /// * `required_src` — the source location of the export, used to place the
    ///   error message.
    pub fn instantiate_exported_value(
        &mut self,
        value_name: &FullName,
        required_ty: Option<Arc<TypeNode>>,
        required_src: &Option<Span>,
        tc: &TypeCheckContext,
    ) -> Result<(Arc<ExprNode>, ExportedFunctionType), Errors> {
        let (required_ty, exported_ty) = if let Some(required_ty) = required_ty {
            self.check_value_has_type(value_name, &required_ty, None, required_src)?;
            let exported_ty = ExportedFunctionType {
                doms: vec![],
                codom: make_unit_ty(),
                io_type: IOType::IO,
            };
            (required_ty, exported_ty)
        } else {
            // If the type of the value is not specified, check if it is good as the type of an exported value.
            let err_msg_prefix = format!(
                "The type of the value `{}` is not suitable for export: ",
                value_name.to_string(),
            );
            let gv = self.find_global_value(value_name, required_src)?;
            let exported_ty = ExportedFunctionType::validate(
                gv.scm().clone(),
                &tc.type_env,
                err_msg_prefix,
                required_src,
            )?;
            (gv.scm().ty.clone(), exported_ty)
        };
        let symbol_name = self.require_instantiation(&value_name, &required_ty, &mut tc.clone())?;
        self.instantiate_symbols(tc)?;
        let expr = expr_var_typed(symbol_name, required_ty);
        Ok((expr, exported_ty))
    }

    /// The global value `value_name`, or an error at `required_src` saying the program has none.
    fn find_global_value(
        &self,
        value_name: &FullName,
        required_src: &Option<Span>,
    ) -> Result<&GlobalValue, Errors> {
        self.global_values.get(value_name).ok_or_else(|| {
            Errors::from_msg_srcs(
                format!("Value `{}` is not found.", value_name.to_string()),
                &[required_src],
            )
        })
    }

    /// Reports that the program has no global value `value_name`, or that its declared type differs
    /// from `required_ty`, a type with no type variable. A value declared at a more general type,
    /// such as `[m : Monad] m ()` where `IO ()` is required, is reported too. The errors are placed
    /// at the declaration of the value and at `required_src`.
    ///
    /// # Arguments
    /// * `reason` - Why the value is required to have the type, as a predicate of the value, such as
    ///   "is run as a test by `fix test`". The error about the type states it.
    pub fn check_value_has_type(
        &self,
        value_name: &FullName,
        required_ty: &Arc<TypeNode>,
        reason: Option<&str>,
        required_src: &Option<Span>,
    ) -> Result<(), Errors> {
        assert!(
            required_ty.is_ground(),
            "a value is required to have `{}`, a type with a type variable",
            required_ty.to_string()
        );
        let gv = self.find_global_value(value_name, required_src)?;
        if gv.scm().has_constraints() || gv.scm().ty != *required_ty {
            return Err(Errors::from_msg_srcs(
                format!(
                    "The value `{}` {}should have type `{}`.",
                    value_name.to_string(),
                    reason.map_or(String::new(), |reason| format!("{}, so it ", reason)),
                    required_ty.to_string()
                ),
                &[gv.scm().ty.get_source(), required_src],
            ));
        }
        Ok(())
    }

    /// `expr` with every reference to a global value replaced by a reference to the symbol that
    /// value is instantiated at for the type the reference has, queueing each such instantiation.
    /// An expression whose type still holds a type variable is reported as one whose type cannot be
    /// inferred.
    ///
    /// The type annotations of `expr`, on expressions and on the variables of patterns, are removed.
    /// They serve type checking only, and they are written in the type variables of the generic body,
    /// so they would disagree with the instance's types.
    ///
    /// # Arguments
    /// * `expr` — an expression whose opaque types are not resolved yet.
    /// * `tc` — the context `expr` was specialized in, which reduces the associated types that
    ///   resolving the type of a reference exposes.
    fn instantiate_expr(
        &mut self,
        expr: &Arc<ExprNode>,
        tc: &mut TypeCheckContext,
    ) -> Result<Arc<ExprNode>, Errors> {
        let ret = match &*expr.expr {
            Expr::Var(v) => {
                if v.name.is_local() {
                    expr.clone()
                } else {
                    let instance =
                        self.require_instantiation(&v.name, expr.type_.as_ref().unwrap(), tc)?;
                    let v = v.set_name(instance);
                    expr.set_var_var(v)
                }
            }
            Expr::Builtin(_) => expr.clone(),
            Expr::App(fun, args) => {
                let fun = self.instantiate_expr(fun, tc)?;
                let args = collect_results(args.iter().map(|arg| self.instantiate_expr(arg, tc)))?;
                expr.set_app_func(fun).set_app_args(args)
            }
            Expr::Lam(_, body) => expr.set_lam_body(self.instantiate_expr(body, tc)?),
            Expr::Let(pat, bound, val) => {
                let bound = self.instantiate_expr(bound, tc)?;
                let val = self.instantiate_expr(val, tc)?;
                expr.set_let_pat(pat.without_annotations())
                    .set_let_bound(bound)
                    .set_let_value(val)
            }
            Expr::If(cond, then_expr, else_expr) => {
                let cond = self.instantiate_expr(cond, tc)?;
                let then_expr = self.instantiate_expr(then_expr, tc)?;
                let else_expr = self.instantiate_expr(else_expr, tc)?;
                expr.set_if_cond(cond)
                    .set_if_then(then_expr)
                    .set_if_else(else_expr)
            }
            Expr::Match(cond, pat_vals) => {
                let cond = self.instantiate_expr(cond, tc)?;
                let mut new_pat_vals = vec![];
                for (pat, e) in pat_vals {
                    let e = self.instantiate_expr(e, tc)?;
                    new_pat_vals.push((pat.without_annotations(), e));
                }
                expr.set_match_cond(cond).set_match_pat_vals(new_pat_vals)
            }
            // The expression takes the annotation's span, which covers what the user wrote for it,
            // so that a diagnostic about it underlines the annotation too.
            Expr::TyAnno(e, _) => self
                .instantiate_expr(e, tc)?
                .set_source(expr.source.clone()),
            Expr::MakeStruct(_, fields) => expr.set_make_struct_fields(
                fields
                    .iter()
                    .map(|(field_name, field_src, field_expr)| {
                        Ok((
                            field_name.clone(),
                            field_src.clone(),
                            self.instantiate_expr(field_expr, tc)?,
                        ))
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Expr::ArrayLit(elems) => expr.set_array_lit_elems(
                elems
                    .iter()
                    .map(|e| self.instantiate_expr(e, tc))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Expr::FFICall(_, _, _, _, args, _) => expr.set_ffi_call_args(
                args.iter()
                    .map(|e| self.instantiate_expr(e, tc))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Expr::Eval(side, main) => {
                let side = self.instantiate_expr(side, tc)?;
                let main = self.instantiate_expr(main, tc)?;
                expr.set_eval_side(side).set_eval_main(main)
            }
        };
        // If the type of an expression contains indeterminate type variable after instantiation, raise an error.
        //
        // NOTE: This check is a precaution, as we are determining whether there are any indeterminate type variables during the type inference phase.
        let ret_ty = ret.type_.as_ref().unwrap();
        if !ret_ty.is_ground() {
            let tvs = ret_ty.free_vars_vec();
            let names = tc.report_names(&tvs);
            return Err(Errors::from_err(cannot_infer_type_error(
                "expression",
                &ret.source,
                ret_ty,
                &tvs[0].name,
                &names,
            )));
        }
        Ok(ret)
    }

    /// Ask that the generic value `name` be instantiated at the type a reference to it has, and
    /// return the name that instantiation is known by. Asking twice for the same name and type
    /// yields that one name and queues one request, whose symbol `instantiate_symbols` builds.
    ///
    /// # Arguments
    /// * `ty_before_resolution` — the type of the reference before its opaque types are resolved
    ///   (`InstantiationRequest::ty_before_resolution`). A type whose opaque types are already
    ///   resolved serves as well where the declared type of `name` writes no opaque type: unifying
    ///   the declared type with it gives each type variable the type that resolving would.
    /// * `tc` — a context that reduces the associated types the resolution exposes. The reduction
    ///   may add to what the context has inferred.
    pub fn require_instantiation(
        &mut self,
        name: &FullName,
        ty_before_resolution: &Arc<TypeNode>,
        tc: &mut TypeCheckContext,
    ) -> Result<FullName, Errors> {
        let ty = resolve_opaque_type_in_type(ty_before_resolution, &self.opaque_types);
        let ty = tc.substitute_and_reduce_type(&ty)?;
        let inst_name = self.determine_symbol_name(name, &ty)?;
        if !self.symbols.contains_key(&inst_name)
            && self
                .deferred_instantiation
                .iter()
                .all(|request| request.name != inst_name)
        {
            self.deferred_instantiation.push(InstantiationRequest {
                name: inst_name.clone(),
                generic_name: name.clone(),
                ty,
                ty_before_resolution: ty_before_resolution.clone(),
            });
        }
        Ok(inst_name)
    }

    /// The name the instantiation of the generic value `name` at type `ty` is known by: `name` with
    /// `TypeNode::digest` of `ty` appended. Two requests for the same type therefore name one
    /// symbol, and requests for different types name different ones.
    fn determine_symbol_name(
        &self,
        name: &FullName,
        ty: &Arc<TypeNode>,
    ) -> Result<FullName, Errors> {
        let ty = ty.resolve_type_aliases(&self.type_env())?;
        let digest = ty.digest();
        let mut name = name.clone();
        name.name += INSTANCIATED_NAME_SEPARATOR;
        name.name += &digest;
        Ok(name)
    }

    /// Registers the global value of each trait member, holding every implementation of that
    /// member as its body.
    ///
    /// A member's name is a global value's name like any other — `bar` of `trait c : Foo` is
    /// `Foo::bar` — so a value the program writes under a namespace named after the trait carries
    /// that name too, and the two are reported as one name defined twice.
    pub fn create_trait_member_symbols(&mut self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for (member_name, member_symbol) in self.trait_member_symbols() {
            errors.eat_err(self.add_global_value_gv(member_name, member_symbol));
        }
        errors.to_result()
    }

    /// The global value of each trait member, paired with the name it is registered under, built
    /// from the trait environment alone.
    fn trait_member_symbols(&self) -> Vec<(FullName, GlobalValue)> {
        let mut member_symbols: Vec<(FullName, GlobalValue)> = vec![];
        for (trait_id, trait_) in &self.trait_env.traits {
            for member in &trait_.members {
                let member_scm =
                    Scheme::generalize(trait_.qualify_member_type(member.qual_ty.clone()));
                let syn_qual_ty = trait_.qualify_member_type(member.syn_qual_ty.clone().unwrap());
                let mut member_impls: Vec<TraitMemberImpl> = vec![];
                if let Some(instances) = self.trait_env.impls.get(trait_id) {
                    for trait_impl in instances {
                        let scm = trait_impl.member_scheme(&member.name, trait_);
                        let scm_via_defn = trait_impl.member_scheme_by_defn(&member.name, trait_);
                        let expr = trait_impl.member_expr(&member.name);
                        // An implementation the compiler builds records no entry.
                        let lhs_srcs = trait_impl
                            .member_lhs_srcs
                            .get(&member.name)
                            .cloned()
                            .unwrap_or_default();
                        member_impls.push(TraitMemberImpl {
                            scm,
                            scm_via_defn,
                            expr: TypedExpr::from_expr(expr),
                            define_module: trait_impl.define_module.clone(),
                            lhs_srcs,
                        });
                    }
                }
                let member_name = FullName::new(&trait_id.name.to_namespace(), &member.name);
                member_symbols.push((
                    member_name,
                    GlobalValue {
                        scm: Some(member_scm),
                        syn_qual_ty,
                        expr: SymbolExpr::Method(member_impls),
                        decl_src: member.decl_src.clone(),
                        defn_src: member.decl_src.clone(),
                        document: member.document.clone(),
                        compiler_defined_method: false,
                        deprecation: member.deprecation.clone(),
                    },
                ));
            }
        }
        member_symbols
    }

    /// Puts the constraints of every global value's type signature, and of the signature of each
    /// implementation of a trait method, into the flattened form the type checker assumes (see
    /// `Scheme::flattened`), reporting each signature that has no such form.
    pub fn flatten_global_value_type_constraints(&mut self) -> Result<(), Errors> {
        // A scheme is generalized over the variables of the type its signature stands for, so it has
        // to be made from a type with its aliases expanded.
        let type_env = self.type_env();
        let trait_env = &self.trait_env;
        let flatten = |scm: &Arc<Scheme>| {
            assert!(
                !scm.names_type_alias(&type_env),
                "the scheme `{}` was made before its type aliases were expanded",
                scm.to_string()
            );
            scm.flattened(trait_env)
        };

        let mut errors = Errors::empty();
        for (_name, gv) in &mut self.global_values {
            match flatten(gv.scm()) {
                Ok(scm) => gv.set_scm(scm),
                Err(e) => {
                    errors.append(e);
                    continue;
                }
            }
            match &mut gv.expr {
                SymbolExpr::Simple(_) => {}
                SymbolExpr::Method(impls) => {
                    for impl_ in impls {
                        match flatten(&impl_.scm) {
                            Ok(scm) => impl_.scm = scm,
                            Err(e) => errors.append(e),
                        }
                        match flatten(&impl_.scm_via_defn) {
                            Ok(scm) => impl_.scm_via_defn = scm,
                            Err(e) => errors.append(e),
                        }
                    }
                }
            }
        }
        errors.to_result()
    }

    /// Report every value of the instantiated program whose type has no size, at the expression the
    /// value appears as.
    ///
    /// A field of an unboxed type is laid out in place, so a value the unboxed fields reach again
    /// would have to be larger than itself, and a type reached from itself at a larger type argument
    /// needs endlessly many layouts. `no_size_reason` decides the first and bounds the second. Code
    /// generation would meet either as a descent through the fields that never ends, so this runs
    /// once the program's types are instantiated and before any of them is laid out.
    pub fn validate_layouts(&self) -> Result<(), Errors> {
        let type_env = self.type_env();

        // The entry point and the exported values come first, so that a type they carry is reported
        // in the program's own code rather than in a library function instantiated at it. The
        // symbols follow, the standard library last: a library function instantiated at a type the
        // program declared would otherwise take the report into the library's own source, which
        // says nothing about the program. Within each group the order is by name, so that a program
        // rejected twice is rejected the same way.
        let mut roots = self.root_value_exprs();
        let mut symbol_names: Vec<&FullName> = self.symbols.keys().collect();
        symbol_names.sort_by_key(|name| {
            let in_std = name.namespace.names.first().map(String::as_str) == Some(STD_NAME);
            (in_std, *name)
        });
        roots.extend(
            symbol_names
                .iter()
                .filter_map(|name| self.symbols[*name].expr.as_ref()),
        );

        let mut walk = LayoutWalk::default();
        let mut errors = Errors::empty();
        // A node the compiler built carries no source location, so a round that reports only at
        // located nodes runs first; the second round takes the types that appear at no located node.
        for located_only in [true, false] {
            for expr in &roots {
                expr.walk_nodes(&mut |node| {
                    if located_only && node.source.is_none() {
                        return;
                    }
                    let ty = node.type_.as_ref().unwrap_or_else(|| {
                        panic!(
                            "Instantiation left an expression with no type: `{}`.",
                            node.expr.stringify().to_string()
                        )
                    });
                    if let Some(msg) = no_size_reason(ty, &type_env, &mut walk) {
                        errors.append(Errors::from_msg_srcs(msg, &[&node.source]));
                    }
                })
            }
        }
        // Every instantiated symbol is compiled, so its own type is laid out whether or not an
        // expression carries it — a compiler-generated accessor has none. These come last because
        // such a symbol has no source location of its own to report at.
        for name in &symbol_names {
            let symbol = &self.symbols[*name];
            if let Some(msg) = no_size_reason(&symbol.ty, &type_env, &mut walk) {
                let source = symbol.expr.as_ref().and_then(|expr| expr.source.clone());
                errors.append(Errors::from_msg_srcs(msg, &[&source]));
            }
        }
        errors.to_result()
    }

    /// Report every `FFI_EXPORT` statement that names its value by an absolute path, that gives a
    /// C function name C cannot spell or the compiler owns, or that takes a C function name another
    /// statement took.
    pub fn validate_export_statements(&self, output: OutputFileType) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        // Reject absolute-path forms (`FFI_EXPORT[::Foo::bar, c];`) and
        // run per-statement name validation.
        for stmt in &self.export_statements {
            errors.eat_err(stmt.target.check_path_is_relative(
                "FFI_EXPORT",
                "the surrounding namespace",
                &stmt.src,
            ));
            errors.eat_err(stmt.validate_names(&stmt.src, output));
        }

        // Throw errors if any.
        errors.to_result()?;

        // Check if there are multiple export statements having the same `c_function_name`.
        let mut c_function_names: Vec<(String, Option<Span>)> = Default::default();
        for stmt in &self.export_statements {
            if let Some((_, span)) = c_function_names
                .iter()
                .find(|(name, _)| *name == stmt.function_name)
            {
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "Multiple export statements have the same C function name `{}`.",
                        stmt.function_name
                    ),
                    &[&stmt.src, span],
                ));
                continue;
            }
            c_function_names.push((stmt.function_name.clone(), stmt.src.clone()));
        }

        errors.to_result()?;
        Ok(())
    }

    /// Report every C function an `FFI_CALL` names wrongly: one whose body the compiler writes, and
    /// one described at a signature another `FFI_CALL` or the `FFI_EXPORT` of that name gives
    /// differently.
    ///
    /// A name reaches the module as one function, and every call the program makes goes through it.
    /// So a call naming a function the compiler defines takes that definition away, and a second
    /// description of one name reaches that same function, called or defined at a signature the
    /// program says it does not have. A parameter too many or too few, or one that travels
    /// differently, then crosses between two sides that lay it down differently.
    ///
    /// Two Fix types that a C declaration writes identically describe the same position, so a
    /// program is free to read one C function's `unsigned long` result as `U64` in one place and as
    /// `I64` in another. `CTypeShape` decides which differences those are.
    ///
    /// Run this once the exported values are instantiated, so that every statement carries the
    /// function type it exports at, and so that the calls walked are the calls compiled.
    pub fn validate_c_function_calls(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        // How each C function name has been described so far, and where. The functions the compiler
        // itself writes enter first, then the exported ones, so that a call disagreeing with a
        // definition is reported against the definition.
        let mut descriptions: Map<Name, (CSignature, Option<Span>)> = Default::default();
        // The entry point, which a program reaches by calling `main` — that re-runs the program. It
        // carries no source location: the compiler writes it, so a disagreement is reported at the
        // call alone.
        if self.entry_io_value.is_some() {
            descriptions.insert(
                C_ENTRY_POINT_NAME.to_string(),
                (c_entry_point_signature(), None),
            );
        }
        for stmt in &self.export_statements {
            let exported_ty = stmt
                .function_type
                .as_ref()
                .expect("an export statement carries its function type once it is instantiated");
            descriptions.insert(
                stmt.function_name.clone(),
                (CSignature::of_ffi_export(exported_ty), stmt.src.clone()),
            );
        }

        // The symbols in name order, so that a program with two disagreements is rejected for the
        // same one every time. One name is reported once, since a generic function holding a call
        // is instantiated at each of its types and every instantiation carries the same call. A
        // variadic argument is reported once per type it is inferred to have, since those
        // instantiations are what give one argument more than one type.
        let mut reported_c_functions: Set<Name> = Default::default();
        let mut reported_variadic_args: Set<(Option<Span>, Arc<TypeNode>)> = Default::default();
        let mut symbol_names: Vec<&FullName> = self.symbols.keys().collect();
        symbol_names.sort();
        for symbol_name in symbol_names {
            let Some(expr) = self.symbols[symbol_name].expr.as_ref() else {
                continue;
            };
            expr.walk_nodes(&mut |node| {
                let Expr::FFICall(fun_name, ret_ty, param_tys, is_var_args, args, is_io) =
                    &*node.expr
                else {
                    return;
                };

                // Every argument past the declared parameters travels through `...`, which carries
                // only what C carries as one scalar. An `IO` call carries the `IOState` token as
                // its last argument, and that token stays on the Fix side.
                assert!(
                    !*is_io || !args.is_empty(),
                    "an `IO` call of a C function carries the `IOState` token as an argument"
                );
                let c_arg_count = args.len() - if *is_io { 1 } else { 0 };
                for arg in args[..c_arg_count].iter().skip(param_tys.len()) {
                    let arg_ty = arg
                        .type_
                        .as_ref()
                        .expect("an instantiated expression carries its type");
                    let Some(msg) = unpassable_variadic_type_msg(arg_ty) else {
                        continue;
                    };
                    if !reported_variadic_args.insert((arg.source.clone(), arg_ty.clone())) {
                        continue;
                    }
                    errors.append(Errors::from_msg_srcs(msg, &[&arg.source]));
                }

                if reported_c_functions.contains(fun_name) {
                    return;
                }
                let called = CSignature::of_ffi_call(ret_ty, param_tys, *is_var_args);
                let Some((known, known_src)) = descriptions.get(fun_name) else {
                    descriptions.insert(fun_name.clone(), (called, node.source.clone()));
                    return;
                };
                if known.agrees_with(&called) {
                    return;
                }
                reported_c_functions.insert(fun_name.clone());
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "The C function `{}` is described as `{}` here and as `{}` elsewhere. One C function has one signature.",
                        fun_name,
                        called.declaration_of(fun_name),
                        known.declaration_of(fun_name),
                    ),
                    &[&node.source, known_src],
                ));
            });
        }
        errors.to_result()
    }

    /// Write the warning-severity items of `deferred_errors` to stderr and take them out of it,
    /// leaving the error-severity items in place. Warnings reach the terminal this way even where
    /// compilation succeeds.
    pub fn flush_warnings_to_stderr(&mut self) {
        let warnings = self.deferred_errors.take_warnings();
        if warnings.has_diagnostics() {
            eprint!("{}", warnings.to_string());
        }
    }

    /// Reports the calls of `Std::mark_threaded` and `Std::FFI::pack_for_thread` this program makes
    /// when multi-threading is off, and the calls of `Std::FFI::_pack_for_thread_ios`, which
    /// `Std::FFI::pack_for_thread` is written with, made from anywhere else.
    ///
    /// Multi-threading is what gives an object a mode to be put into, so these functions have
    /// nothing to work with without it. The setting belongs to the program being built, so a library
    /// that needs multi-threading reaches the user through this: the calls reported are the ones
    /// asking for the setting, in the files they were written in.
    ///
    /// Only the calls a program reaches are reported, so the symbols have to be instantiated by the
    /// time this runs. Run it before the program is optimized, while each expression still carries
    /// the source it came from.
    pub fn check_multi_threading_requirement(&self, config: &Configuration) -> Result<(), Errors> {
        if config.threaded {
            return Ok(());
        }
        let names = [
            FullName::from_strs(&[STD_NAME], MARK_THREADED_NAME),
            FullName::from_strs(&[STD_NAME, FFI_NAME], PACK_FOR_THREAD_NAME),
            FullName::from_strs(&[STD_NAME, FFI_NAME], PACK_FOR_THREAD_IOS_NAME),
        ];
        let mut errors = Errors::empty();
        for name in &names {
            errors.append(self.report_calls_requiring_multi_threading(name, &names));
        }
        errors.to_result()
    }

    /// The error that names every call of the generic value `name` this program reaches and says that
    /// `name` requires multi-threading; empty where the program reaches no call.
    ///
    /// A call made in the body of one of `requiring` is left out: the call of that function is the
    /// one reported.
    fn report_calls_requiring_multi_threading(
        &self,
        name: &FullName,
        requiring: &[FullName],
    ) -> Errors {
        // A generic value is instantiated once per type it is used at, and every instance answers to
        // the name it was written as.
        let instances = self
            .symbols
            .values()
            .filter(|symbol| &symbol.generic_name == name)
            .map(|symbol| symbol.name.clone())
            .collect::<Set<_>>();
        if instances.is_empty() {
            return Errors::empty();
        }
        let mut uses: Vec<(&FullName, Option<Span>)> = vec![];
        for symbol in self.symbols.values() {
            if requiring.contains(&symbol.generic_name) {
                continue;
            }
            let expr = symbol.expr.as_ref().unwrap();
            expr.walk_var_uses(&mut |var, node| {
                if instances.contains(&var.name) {
                    uses.push((&symbol.name, node.source.clone()));
                }
            });
        }
        if uses.is_empty() {
            return Errors::empty();
        }
        // The symbols are held in a map, so an order is chosen here to keep the report the same from
        // one build to the next: by symbol, and within a symbol by position in the source.
        uses.sort();
        let srcs = uses.iter().map(|(_, src)| src).collect::<Vec<_>>();
        Errors::from_msg_srcs(
            format!(
                "`{}` requires multi-threading. Enable it by `threaded = true` in the project file \
                 of the program being built, or by the `--threaded` compiler option.",
                name.to_string()
            ),
            &srcs,
        )
    }

    /// The diagnostics read off the type-checked expressions of the user's own code: the uses of
    /// deprecated items, and the struct patterns that leave out fields without `_`. They are
    /// reported alongside the elaborated program.
    pub fn collect_diagnostics_of_typed_program(&self, config: &Configuration) -> Errors {
        let facts = self.warning_facts_of_bodies();
        let mut diagnostics = self.collect_deprecation_diagnostics(&facts, config);
        diagnostics.append(self.collect_missing_pattern_field_diagnostics(&facts, config));
        diagnostics
    }

    /// The facts a warning after type checking may be derived from, of every body of every global
    /// value, grouped by the global value. A body whose typed expression lies in its module's file
    /// is answered by what the file records of it.
    fn warning_facts_of_bodies(&self) -> Vec<(&GlobalValue, Vec<WarningFact>)> {
        let mut facts_by_value = vec![];
        for (name, gv) in &self.global_values {
            let mut facts = vec![];
            for loc in self.body_locations(slice::from_ref(name), |_| true) {
                match self.typed_modules.stored_warning_facts(&loc) {
                    Some(stored) => facts.extend(stored.iter().cloned()),
                    None => facts.append(&mut warning_facts(&self.body_at(&loc).0.expr)),
                }
            }
            facts_by_value.push((gv, facts));
        }
        facts_by_value
    }

    /// The uses of items marked `DEPRECATED[...]` that this program makes, as warnings, or as
    /// errors where `Configuration.deprecation_mode` is `Deny`.
    ///
    /// The diagnostics are scoped to the user's own code by `Configuration.root_source_files`: a
    /// use is reported where its source span lies in one of those files, so that what is reported
    /// is what the user can edit.
    fn collect_deprecation_diagnostics(
        &self,
        facts: &[(&GlobalValue, Vec<WarningFact>)],
        config: &Configuration,
    ) -> Errors {
        let mut diagnostics = Errors::empty();
        // Exhaustive match: a new `DeprecationMode` variant must be handled here.
        let promote_to_error = match config.deprecation_mode {
            DeprecationMode::Allow => return diagnostics,
            DeprecationMode::Warn => false,
            DeprecationMode::Deny => true,
        };

        let user_files = UserSourceFiles::of(config);

        for (gv, facts) in facts {
            // Skip uses inside an item that is itself deprecated. This is the
            // standard "deprecated context" rule shared by Rust, Java, C# and
            // Swift: a deprecated helper calling another deprecated helper
            // (or recursing into itself) shouldn't spam warnings — the
            // migration burden lives at the boundary, not in the cluster.
            if gv.deprecation.is_some() {
                continue;
            }
            for fact in facts {
                let WarningFact::GlobalUse {
                    name: used_name,
                    span,
                } = fact
                else {
                    continue;
                };
                let Some(info) = self
                    .global_values
                    .get(used_name)
                    .and_then(|target| target.deprecation.as_ref())
                else {
                    continue;
                };
                if !user_files.contains_span(span) {
                    continue;
                }
                let msg = format!(
                    "`{}` is deprecated: {}",
                    used_name.to_string(),
                    info.message
                );
                let use_src = Some(span.clone());
                let mut err = if promote_to_error {
                    Error::from_msg_srcs(msg, &[&use_src])
                } else {
                    Error::warning_from_msg_srcs(msg, &[&use_src])
                };
                err.code = Some(WARN_DEPRECATED);
                diagnostics.append(Errors::from_err(err));
            }
        }
        diagnostics
    }

    /// The struct patterns of the user's own code that leave out fields of their struct without
    /// writing `_` after the fields they name, as warnings.
    ///
    /// A pattern that names every field of its struct is reported once a field is added to the
    /// struct, so each place that takes the struct apart gets looked at again. A pattern that
    /// leaves fields out on purpose says so with `_` (`S { x, _ }`).
    ///
    /// The diagnostics are scoped to the user's own code by `Configuration.root_source_files`, as
    /// `collect_deprecation_diagnostics` scopes its own.
    fn collect_missing_pattern_field_diagnostics(
        &self,
        facts: &[(&GlobalValue, Vec<WarningFact>)],
        config: &Configuration,
    ) -> Errors {
        let user_files = UserSourceFiles::of(config);
        let mut reports: Vec<(&Span, &Arc<TyCon>, Vec<Name>)> = vec![];
        for (_gv, facts) in facts {
            for fact in facts {
                let WarningFact::StructPattern {
                    span,
                    tycon,
                    written,
                } = fact
                else {
                    continue;
                };
                if !user_files.contains_span(span) {
                    continue;
                }
                // A head that names no struct, which the language server's error-tolerant
                // check leaves in place, has no fields to compare against.
                let Some(ti) = self
                    .type_env
                    .tycons()
                    .get(tycon)
                    .filter(|ti| ti.variant == TyConVariant::Struct)
                else {
                    continue;
                };
                let written: Set<&Name> = written.iter().collect();
                let missing: Vec<Name> = ti
                    .fields
                    .iter()
                    .filter(|f| !written.contains(&f.name))
                    .map(|f| f.name.clone())
                    .collect();
                if !missing.is_empty() {
                    reports.push((span, tycon, missing));
                }
            }
        }
        // The values are held in a map, so an order is chosen here to keep the report the same
        // from one build to the next.
        reports.sort_by(|(lhs, _, _), (rhs, _, _)| lhs.cmp(rhs));

        let mut diagnostics = Errors::empty();
        for (span, tc, missing) in reports {
            let pronoun = if missing.len() == 1 { "it" } else { "them" };
            let mut err = Error::warning_from_msg_srcs(
                format!(
                    "This pattern leaves out the {} of struct `{}`.\n\
                     HINT: add {} to the pattern, or write `_` after the fields to leave out the \
                     rest.\n\
                     NOTE: a future version of Fix will report this as an error.",
                    describe_field_names(&missing),
                    tc.to_string(),
                    pronoun,
                ),
                &[&Some(span.clone())],
            );
            err.code = Some(WARN_MISSING_PATTERN_FIELD);
            err.data = Some(json!(missing));
            diagnostics.append(Errors::from_err(err));
        }
        diagnostics
    }

    /// The imports this program makes of a module whose project the importing project does not
    /// declare as a dependency, as warnings.
    ///
    /// Dependencies are resolved transitively, so a project reached only through another project's
    /// dependencies contributes its sources all the same, and its modules can be imported by
    /// anyone. Such an import ties the build to a dependency the project never wrote down: it
    /// stops compiling the moment the project in between drops that dependency, and the report
    /// then names the module that went missing, far from the change that removed it.
    ///
    /// The imports reported are the ones the user's own code makes, which
    /// `Configuration.root_source_files` names: the project file an import inside a dependency
    /// asks for is one the person building has no hand in, and for a dependency the compiler
    /// clones it is one the next `fix deps update` writes over. Each project's own build reports
    /// the imports its own sources make.
    ///
    /// One warning stands for each pair of projects, since one declaration answers every import
    /// between them, and it points at the import that stands earliest in the sources. Warnings are
    /// ordered by the file they point into, so that one run reports what the next one does.
    pub fn collect_undeclared_dependency_diagnostics(&self, config: &Configuration) -> Errors {
        // The project each source file belongs to.
        let mut file_to_project: Map<PathBuf, &ProjectSources> = Map::default();
        for project in &config.project_sources {
            for file in &project.files {
                let Ok(path) = to_absolute_path(&file.path) else {
                    continue;
                };
                file_to_project.insert(path, project);
            }
        }

        // The project each module is defined by. A module whose file no project claims belongs to
        // none, and is importable by anyone: `Std`, the sources the compiler generates itself, and
        // the files a `--file` option names outside of any project.
        let mut module_to_project: Map<Name, &ProjectSources> = Map::default();
        for mod_info in &self.modules {
            let Ok(path) = mod_info.absolute_source_path() else {
                continue;
            };
            let Some(project) = file_to_project.get(&path) else {
                continue;
            };
            module_to_project.insert(mod_info.name.clone(), *project);
        }

        // The files the user writes, which are the ones an import is reported in.
        let user_files = UserSourceFiles::of(config);

        // The earliest import reaching each undeclared project, by the project that makes it: the
        // two projects, the module named, and where it is named.
        let mut earliest_undeclared_import: Map<
            (ProjectName, ProjectName),
            (&ProjectSources, &ProjectSources, Name, Span),
        > = Map::default();
        for stmt in self.import_statements() {
            // An import no token stands for is one the compiler added, of the module itself or of
            // `Std`, and neither reaches another project.
            let Some(span) = stmt.module_span else {
                continue;
            };
            let Ok(path) = to_absolute_path(&span.input.file_path) else {
                continue;
            };
            if !user_files.contains_path(&path) {
                continue;
            }
            let Some(importing_project) = file_to_project.get(&path) else {
                continue;
            };
            let Some(imported_project) = module_to_project.get(&stmt.module_name) else {
                continue;
            };
            if imported_project.name == importing_project.name
                || importing_project
                    .declared_dependencies
                    .contains(&imported_project.name)
            {
                continue;
            }
            let key = (
                importing_project.name.clone(),
                imported_project.name.clone(),
            );
            let is_earliest = match earliest_undeclared_import.get(&key) {
                Some((_, _, _, earliest)) => span < *earliest,
                None => true,
            };
            if is_earliest {
                earliest_undeclared_import.insert(
                    key,
                    (
                        *importing_project,
                        *imported_project,
                        stmt.module_name,
                        span,
                    ),
                );
            }
        }

        let mut imports_to_report: Vec<_> = earliest_undeclared_import.into_values().collect();
        imports_to_report.sort_by(|(_, _, _, lhs), (_, _, _, rhs)| lhs.cmp(rhs));

        let mut diagnostics = Errors::empty();
        for (importing_project, imported_project, module_name, span) in imports_to_report {
            let mut err = Error::warning_from_msg_srcs(
                format!(
                    "Module `{}` belongs to the project \"{}\", which the project \"{}\" does not \
                     declare as a dependency. \"{}\" reaches it through the dependencies of another \
                     project, so this import stops resolving as soon as that project stops \
                     depending on \"{}\". Declare it in the project file of \"{}\":\n\n{}",
                    module_name,
                    imported_project.name,
                    importing_project.name,
                    importing_project.name,
                    imported_project.name,
                    importing_project.name,
                    imported_project.dependency_entry(importing_project),
                ),
                &[&Some(span)],
            );
            err.code = Some(WARN_UNDECLARED_DEPENDENCY);
            diagnostics.append(Errors::from_err(err));
        }
        diagnostics
    }

    /// Resolve `DEPRECATED[...]` pragmas against the program and attach
    /// `DeprecationInfo` to the matching `GlobalValue` or `TraitMember`.
    ///
    /// Must run before `create_trait_member_symbols` so that trait-member
    /// deprecation is propagated naturally into the per-impl `GlobalValue`s.
    pub fn identify_deprecation_targets(&mut self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        // Clone so the originals stay on `self.deprecation_statements` for
        // later phases that look up pragma spans by name.
        let stmts = self.deprecation_statements.clone();

        // Track which targets have already been deprecated, to detect duplicates.
        let mut already_deprecated: Map<FullName, Option<Span>> = Map::default();

        for stmt in stmts {
            // Reject absolute-path forms with a friendly error.
            if let Err(es) = stmt.target.check_path_is_relative(
                "DEPRECATED",
                "where the pragma is written",
                &stmt.src,
            ) {
                errors.append(es);
                continue;
            }

            // Reject duplicate pragmas pointing at the same target.
            if let Some(prev_src) = already_deprecated.get(&stmt.target.name) {
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "Multiple `DEPRECATED` pragmas for the same target `{}`.",
                        stmt.target.name.to_string()
                    ),
                    &[&stmt.src, prev_src],
                ));
                continue;
            }

            let info = DeprecationInfo {
                message: stmt.message.clone(),
            };

            // Try direct global value lookup.
            if let Some(gv) = self.global_values.get_mut(&stmt.target.name) {
                gv.deprecation = Some(info);
                already_deprecated.insert(stmt.target.name.clone(), stmt.src.clone());
                continue;
            }

            // Try trait member lookup: split target into (trait, member).
            if let Some((trait_id, member_name)) = TraitId::split_member_fullname(&stmt.target.name)
            {
                if let Some(trait_defn) = self.trait_env.traits.get_mut(&trait_id) {
                    if let Some(member) = trait_defn
                        .members
                        .iter_mut()
                        .find(|m| m.name == member_name)
                    {
                        member.deprecation = Some(info);
                        already_deprecated.insert(stmt.target.name.clone(), stmt.src.clone());
                        continue;
                    }
                }
            }

            // Not found.
            let container = if stmt.target.origin_namespace.names.is_empty() {
                "the project root".to_string()
            } else {
                format!("`{}`", stmt.target.origin_namespace.to_string())
            };
            errors.append(Errors::from_msg_srcs(
                format!(
                    "`DEPRECATED` target `{}` was not found under {}. Targets must be a global value or a trait member declared as a child of where the pragma is written.",
                    stmt.target.name.to_string(),
                    container,
                ),
                &[&stmt.src],
            ));
        }

        errors.to_result()
    }

    /// The global value each `FFI_EXPORT[...]`, `DEPRECATED[...]` and `TEST[...]` pragma names, with
    /// where the pragma writes its path. A `DEPRECATED[...]` pragma naming a trait member is listed
    /// with the name of the member.
    pub fn pragma_value_names(&self) -> impl Iterator<Item = (&FullName, &NameSrc)> {
        let exports = self.export_statements.iter().map(|stmt| &stmt.target);
        let deprecations = self.deprecation_statements.iter().map(|stmt| &stmt.target);
        let tests = self.test_statements.iter().map(|stmt| &stmt.target);
        exports
            .chain(deprecations)
            .chain(tests)
            .filter_map(|target| Some((&target.name, target.name_src.as_ref()?)))
    }

    /// Checks the names the `TEST[...]` pragmas write: each names, by a path relative to where it is
    /// written, a global value of the program, and no two of them name one value.
    pub fn validate_test_statement_names(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        // The span of the pragma that first names each value.
        let mut first_pragma_srcs: Map<FullName, Option<Span>> = Map::default();
        for stmt in &self.test_statements {
            if let Err(es) =
                stmt.target
                    .check_path_is_relative("TEST", "where the pragma is written", &stmt.src)
            {
                errors.append(es);
                continue;
            }
            if let Some(first_src) = first_pragma_srcs.get(&stmt.target.name) {
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "The value `{}` is specified by multiple `TEST` pragmas.",
                        stmt.target.name.to_string()
                    ),
                    &[&stmt.src, first_src],
                ));
                continue;
            }
            first_pragma_srcs.insert(stmt.target.name.clone(), stmt.src.clone());
            if !self.global_values.contains_key(&stmt.target.name) {
                errors.append(Errors::from_msg_srcs(
                    format!(
                        "The value `{}` specified by `TEST` was not found in `{}`.",
                        stmt.target.name.to_string(),
                        stmt.target.origin_namespace.to_string()
                    ),
                    &[&stmt.src],
                ));
            }
        }
        errors.to_result()
    }

    /// Checks that each value a `TEST[...]` pragma names is declared at type `IO ()`. Expects the
    /// names to have passed `validate_test_statement_names`.
    pub fn validate_test_statement_types(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for stmt in &self.test_statements {
            errors.eat_err(self.check_value_has_type(
                &stmt.target.name,
                &make_io_unit_ty(),
                Some("is specified as a test by `TEST`"),
                &stmt.src,
            ));
        }
        errors.to_result()
    }

    /// Fills in the kind of every type variable the program's declarations leave implicit: those of
    /// the traits and trait aliases, of the trait instances, and of the global values' schemes.
    pub fn set_kinds(&mut self) -> Result<(), Errors> {
        self.trait_env.set_kinds_in_trait_and_alias_defns()?;
        let kind_env = self.kind_env();
        self.trait_env.set_kinds_in_trait_instances(&kind_env)?;
        let mut errors = Errors::empty();
        for (_name, gv) in &mut self.global_values {
            errors.eat_err(gv.set_kinds(&kind_env));
        }
        errors.to_result()
    }

    /// The kind of every type constructor, associated type, trait and trait alias the program
    /// declares, which is what a written type is kind-checked against.
    pub fn kind_env(&self) -> KindEnv {
        KindEnv {
            tycons: self.type_env().kinds(),
            assoc_tys: self.trait_env.assoc_ty_kind_info(),
            traits_and_aliases: self.trait_env.trait_kind_map_with_aliases(),
        }
    }

    /// Makes every type and trait written in the program's declarations a full name: in the type
    /// constructors and the type aliases, in the traits with their implementations and associated
    /// types, in the type definitions, and in the type signatures of the global values.
    ///
    /// The name on the left-hand side of a type, of a trait and of a global value is a full name by
    /// the time this runs, so what is resolved here is the names written to the right of them.
    pub fn resolve_namespace_not_in_expr(&mut self) -> Result<(), Errors> {
        let env = self.create_name_resolution_env();
        let mut ctx = NameResolutionContext::new("NA".to_string(), env.clone());

        self.type_env.resolve_namespace(&mut ctx)?;
        self.trait_env.resolve_namespace(&mut ctx)?;

        for decl in &mut self.type_defns {
            let module = decl.name.module();
            ctx.set_current_module(module);
            decl.resolve_namespace(&mut ctx)?;
        }

        for (name, gv) in &mut self.global_values {
            ctx.set_current_module(name.module());
            gv.resolve_namespace_in_declaration(&mut ctx)?;
        }

        self.merge_import_required(ctx.import_required);
        Ok(())
    }

    /// Replaces every type alias written outside an expression by the type it stands for: in the
    /// type constructors, in the traits, in the type definitions, and in the type signatures of the
    /// global values. A type alias written inside an expression is replaced while that expression is
    /// type-checked.
    pub fn resolve_type_aliases_not_in_expr(&mut self) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        // Resolve aliases in type constructors.
        errors.eat_err(self.type_env.resolve_type_aliases_in_tycons());
        errors.to_result()?;

        // Get the updated type env.
        let type_env = self.type_env();

        // Resolve aliases in trait env.
        errors.eat_err(self.trait_env.resolve_type_aliases(&type_env));

        // Resolve aliases in type definitions.
        for decl in &mut self.type_defns {
            errors.eat_err(decl.resolve_type_aliases(&type_env));
        }

        // Resolve aliases in type signatures of global values.
        for (_, gv) in &mut self.global_values {
            errors.eat_err(gv.make_scheme_from_declaration(&type_env));
        }

        errors.to_result()
    }

    /// Validates the definition of every type the program declares: the type variables it writes,
    /// the associated types written in the types it gives its fields, the field it declares twice,
    /// and the number of variants a union declares.
    pub fn validate_type_defns(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for type_defn in &self.type_defns {
            let type_name = &type_defn.name;
            // The error `msg`, pointed at the head of the definition of `type_name`.
            let error_at_defn = |msg: String| {
                Errors::from_msg_srcs(
                    msg,
                    &[&type_defn.source.as_ref().map(|s| s.to_head_character())],
                )
            };
            // The error reporting the field that a type of the given `kind` ("struct" or "union")
            // declares twice, and no error where every field carries its own name.
            let duplicate_field_error =
                |kind: &str, fields: &Vec<Field>| match Field::check_duplication(fields) {
                    Some(field_name) => error_at_defn(format!(
                        "Duplicate field `{}` in the definition of {} `{}`.",
                        field_name,
                        kind,
                        type_name.to_string()
                    )),
                    None => Errors::empty(),
                };

            // Check for opaque type variables in type definitions.
            for tv in &type_defn.tyvars {
                if is_opaque_tyvar(&tv.name) {
                    errors.append(error_at_defn(format!(
                        "Opaque type variable `{}` is not allowed in a type definition.",
                        tv.name,
                    )));
                }
            }
            errors.eat_err(type_defn.validate_tyvars());
            if errors.has_error() {
                continue;
            }
            match &type_defn.value {
                TypeDeclValue::Struct(struct_defn) => {
                    for field in &struct_defn.fields {
                        if !field.ty.is_assoc_ty_free() {
                            errors.append(error_at_defn(
                                "Associated type is not allowed in the field type of a struct."
                                    .to_string(),
                            ));
                        }
                    }
                    errors.append(duplicate_field_error("struct", &struct_defn.fields));
                }
                TypeDeclValue::Union(union) => {
                    if union.fields.len() > MAX_UNION_VARIANTS {
                        errors.append(error_at_defn(format!(
                            "Union `{}` has {} variants, but a union can have at most {} variants.",
                            type_name.to_string(),
                            union.fields.len(),
                            MAX_UNION_VARIANTS
                        )));
                    }
                    for field in &union.fields {
                        if !field.ty.is_assoc_ty_free() {
                            errors.append(error_at_defn(
                                "Associated type is not allowed in the field type of a union."
                                    .to_string(),
                            ));
                        }
                    }
                    errors.append(duplicate_field_error("union", &union.fields));
                }
                TypeDeclValue::Alias(alias) => {
                    if !alias.value.is_assoc_ty_free() {
                        errors.append(error_at_defn(
                            "Associated type is not allowed in the right-hand side of a type alias."
                                .to_string(),
                        ));
                    }
                }
            }
        }
        errors.to_result()
    }

    /// Validates the traits, the trait aliases and the trait implementations, structurally.
    pub fn validate_trait_env_structure(&self) -> Result<(), Errors> {
        self.trait_env.validate_structure()
    }

    /// Reports each pair of implementations of one trait whose heads can denote the same type.
    pub fn validate_overlapping_instances(&self) -> Result<(), Errors> {
        self.trait_env
            .validate_overlapping_instances(self.kind_env())
    }

    /// Reports each name that is used by more than one of the types, the traits and the associated
    /// types, aliases included, at the declarations that use it.
    pub fn validate_capital_name_confliction(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        let types = self.tycon_sources_with_aliases();
        let traits = self.trait_env.trait_sources();
        let assoc_tys = self
            .trait_env
            .assoc_type_defns()
            .map(|(name, defn)| (name, defn.src.clone()))
            .collect::<Map<_, _>>();

        let mut report =
            |lhs: &Map<FullName, Option<Span>>, rhs: &Map<FullName, Option<Span>>, kinds: &str| {
                let mut names = lhs
                    .keys()
                    .filter(|name| rhs.contains_key(*name))
                    .collect::<Vec<_>>();
                names.sort();
                for name in names {
                    errors.append(Errors::from_msg_srcs(
                        format!(
                            "Name confliction: `{}` is both {}.",
                            name.to_string(),
                            kinds
                        ),
                        &[
                            &lhs[name].as_ref().map(Span::to_head_character),
                            &rhs[name].as_ref().map(Span::to_head_character),
                        ],
                    ));
                }
            };
        report(&types, &traits, "a type and a trait");
        report(&types, &assoc_tys, "a type and an associated type");
        report(&traits, &assoc_tys, "a trait and an associated type");

        errors.to_result()
    }

    /// Defines the global values a type declaration brings with it: a getter, a setter, a modifier
    /// and the functorial actions for each field of a struct, and a constructor, an extractor, a
    /// test and a modifier for each variant of a union. Each is defined in the namespace of the
    /// type, under the name a source writes it by, with the documentation shown for it.
    pub fn add_methods(self: &mut Program) -> Result<(), Errors> {
        let mut errors = Errors::empty();
        for defn in &self.type_defns.clone() {
            match &defn.value {
                TypeDeclValue::Struct(struct_defn) => {
                    let struct_name = defn.name.clone();
                    for field in &struct_defn.fields {
                        // Add getter function
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_GETTER_SYMBOL, &field.name),
                            ),
                            struct_get(defn, &field.name),
                            Some(format!(
                                "Retrieves the field `{}` from a value of `{}`.",
                                &field.name, struct_name.name
                            )),
                        ));
                        // Add setter function
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_SETTER_SYMBOL, &field.name),
                            ),
                            struct_set(&struct_name, defn, &field.name),
                            Some(format!(
                                "Updates a value of `{}` by setting field `{}` to a specified one.",
                                struct_name.name, &field.name,
                            )),
                        ));
                        // Add modifier functions.
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_MODIFIER_SYMBOL, &field.name,),
                            ),
                            struct_mod(defn, &field.name),
                            Some(format!(
                                "Updates a value of `{}` by applying a function to field `{}`.",
                                struct_name.name, &field.name,
                            )),
                        ));
                        // Add act functions
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_ACT_SYMBOL, &field.name),
                            ),
                            struct_act(&struct_name, defn, &field.name),
                            Some(format!(
                                "Updates a value of `{}` by applying a functorial action to field `{}`.",
                                struct_name.name, &field.name,
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("_{}{}_identity", STRUCT_ACT_SYMBOL, &field.name),
                            ),
                            struct_act_identity(&struct_name, defn, &field.name),
                            Some(format!(
                                "Optimized implementation of `act_{{field}}` function for `Identity` functor."
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("_{}{}_const", STRUCT_ACT_SYMBOL, &field.name),
                            ),
                            struct_act_const(&struct_name, defn, &field.name),
                            Some(format!(
                                "Optimized implementation of `act_{{field}}` function for `Const r` functor."
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("_{}{}_tuple2", STRUCT_ACT_SYMBOL, &field.name),
                            ),
                            struct_act_tuple2(&struct_name, defn, &field.name),
                            Some(format!(
                                "Optimized implementation of `act_{{field}}` function for `Tuple2 x` functor."
                            )),
                        ));
                        // Add punch functions.
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_PUNCH_SYMBOL, &field.name),
                            ),
                            struct_punch(defn, &field.name, false),
                            None,
                        ));
                        // Add plug-in functions.
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_PLUG_IN_SYMBOL, &field.name),
                            ),
                            struct_plug_in(defn, &field.name, false),
                            None,
                        ));
                        // Add punch functions (force-unique version)
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_PUNCH_FORCE_UNIQUE_SYMBOL, &field.name),
                            ),
                            struct_punch(defn, &field.name, true),
                            None,
                        ));
                        // Add plug-in functions (force-unique version)
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", STRUCT_PLUG_IN_FORCE_UNIQUE_SYMBOL, &field.name),
                            ),
                            struct_plug_in(defn, &field.name, true),
                            None,
                        ));
                    }
                }
                TypeDeclValue::Union(union) => {
                    let union_name = &defn.name;
                    for field in &union.fields {
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(&defn.name.to_namespace(), &field.name),
                            union_new(&union_name, &field.name, defn),
                            Some(format!(
                                "Constructs a value of union `{}` taking the variant `{}`.",
                                union_name.name, &field.name
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", UNION_AS_SYMBOL, field.name),
                            ),
                            union_as(&field.name, defn),
                            Some(format!(
                                "Unwraps a union value of `{}` as the variant `{}`.\nIf the value is not the variant `{}`, this function aborts the program.",
                                union_name.name, &field.name, &field.name,
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", UNION_IS_SYMBOL, field.name),
                            ),
                            union_is(&field.name, defn),
                            Some(format!(
                                "Checks if a union value of `{}` is the variant `{}`.",
                                union_name.name, &field.name,
                            )),
                        ));
                        errors.eat_err(self.add_compiler_defined_method(
                            FullName::new(
                                &defn.name.to_namespace(),
                                &format!("{}{}", UNION_MOD_SYMBOL, field.name),
                            ),
                            union_mod_function(&union_name, &field.name, defn),
                            Some(format!(
                                "Updates a value of union `{}` by applying a function if it is the variant `{}`, or doing nothing otherwise.",
                                union_name.name, &field.name,
                            )),
                        ));
                    }
                }
                TypeDeclValue::Alias(_) => {} // Nothing to do
            }
        }
        errors.to_result()?;
        Ok(())
    }

    /// Implements `Std::Boxed` for every boxed struct and every boxed union the program declares.
    pub fn add_boxed_impls(&mut self) -> Result<(), Errors> {
        for defn in &self.type_defns {
            match &defn.value {
                TypeDeclValue::Struct(struct_defn) => {
                    if struct_defn.is_boxed() {
                        let ty = defn.applied_type();
                        self.trait_env.add_instance(boxed_trait_instance(&ty))?;
                    }
                }
                TypeDeclValue::Union(union) => {
                    if union.is_boxed() {
                        let ty = defn.applied_type();
                        self.trait_env.add_instance(boxed_trait_instance(&ty))?;
                    }
                }
                TypeDeclValue::Alias(_) => {} // Nothing to do
            }
        }
        Ok(())
    }

    /// The name of every module linked into the program.
    pub fn linked_mods(&self) -> Set<Name> {
        self.mod_to_import_stmts.keys().cloned().collect()
    }

    /// Joins `other` into this program: its modules, its import statements, and everything it
    /// declares — types, traits, global values, export, deprecation and test statements, and the
    /// tuple sizes it uses.
    ///
    /// # Arguments
    /// * `extend` — when true, a module of `other` that this program already holds extends that
    ///   module: its declarations join the module's, and the module goes on being the one it was
    ///   declared as. When false, a module of one name declared in two files is an error, and a
    ///   module already linked is left as it stands.
    pub fn link(&mut self, mut other: Program, extend: bool) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        // Merge `module_to_files`.
        // Also, check if there is a module defined in multiple files.
        for mod_info in &other.modules {
            let joining_file = mod_info.source.input.file_path.clone();
            if let Some(linked_idx) = self.modules.iter().position(|mi| mi.name == mod_info.name) {
                // If the module is already defined,
                if extend {
                    // In extending mode, the declarations join the module already linked.
                    continue;
                }
                let linked_file = self.modules[linked_idx].source.input.file_path.clone();
                if to_absolute_path(&linked_file)? == to_absolute_path(&joining_file)? {
                    // Two paths lead to one file, which is the declaration already linked.
                    continue;
                }
                let msg = format!(
                    "Module `{}` is defined in two files: \"{}\" and \"{}\".",
                    mod_info.name,
                    linked_file.to_string_lossy().to_string(),
                    joining_file.to_string_lossy().to_string()
                );
                errors.append(Errors::from_msg(msg));
                continue;
            }
            self.modules.push(mod_info.clone());
        }

        // Throw an error if necessary.
        errors.to_result()?;

        // If already linked, do nothing.
        if !extend
            && self
                .linked_mods()
                .contains(&other.get_name_if_single_module())
        {
            return Ok(());
        }

        // Merge `mod_to_import_stmts`.
        for (importer, stmts) in &other.mod_to_import_stmts {
            insert_to_map_vec_many(&mut self.mod_to_import_stmts, importer, stmts.clone());
        }

        // Merge types.
        self.add_type_defns(other.type_defns);

        // Merge traits and instances.
        errors.eat_err(self.trait_env.import(other.trait_env));

        // Merge global values. A trait member's symbol is built by `create_trait_member_symbols`,
        // which runs after every link, so each value here is a simple one.
        for (name, gv) in other.global_values {
            assert!(
                gv.is_simple_value(),
                "`{}` is a trait member before its symbols are created.",
                name.to_string()
            );
            errors.eat_err(self.add_global_value_gv(name, gv));
        }

        // Merge export statements.
        self.export_statements.append(&mut other.export_statements);

        // Merge deprecation statements.
        self.deprecation_statements
            .append(&mut other.deprecation_statements);

        // Merge test statements.
        self.test_statements.append(&mut other.test_statements);

        // Merge used_tuple_sizes.
        self.used_tuple_sizes.append(&mut other.used_tuple_sizes);

        errors.to_result()
    }

    /// Reports an import statement naming a module that is not linked into the program, pointing at
    /// the module name where it is written.
    pub fn check_imports(&mut self) -> Result<(), Errors> {
        let mut unresolved_imports = self.import_statements();

        loop {
            if unresolved_imports.is_empty() {
                break Ok(());
            }
            let import_stmt = unresolved_imports.pop().unwrap();
            let module = &import_stmt.module_name;

            // If import is already resolved, do nothing.
            if self.is_linked(&module) {
                continue;
            }

            // `module_span` carries the span of the `Mod` token wherever the user wrote it —
            // inside an `import Mod;` line, or inside a `::Mod::name` expression, whose import
            // the parser synthesises — so one field locates both.
            return Err(Errors::from_msg_srcs(
                format!("Cannot find module `{}`.", module),
                &[&import_stmt.module_span],
            ));
        }
    }

    /// The graph of the program's modules, carrying an edge from each module to every module it
    /// imports, together with the index each module has in that graph.
    pub fn importing_module_graph(&self) -> (Graph<Name>, Map<Name, usize>) {
        let (mut graph, elem_to_idx) = Graph::from_set(self.linked_mods());
        for (importer, stmts) in &self.mod_to_import_stmts {
            let importer_idx = *elem_to_idx.get(importer).unwrap();
            for stmt in stmts {
                graph.connect_idx(importer_idx, *elem_to_idx.get(&stmt.module_name).unwrap());
            }
        }
        (graph, elem_to_idx)
    }

    /// Every module a value defined in `module` can refer to: the modules `module` imports, the
    /// modules those import, and `module` itself.
    pub fn dependent_modules(&self, module: &Name) -> Set<Name> {
        let (importing_graph, mod_to_node) = self.importing_module_graph();
        importing_graph
            .reachable_nodes(*mod_to_node.get(module).unwrap())
            .iter()
            .map(|idx| importing_graph.get(*idx).clone())
            .collect()
    }

    /// A hash naming everything a value defined in `module` is type-checked from.
    ///
    /// It keys the type-checking cache, of the batch compiler and of the LSP alike, so it covers
    /// every input that decides what the check produces:
    ///
    /// - **The source of each module `module` depends on.**
    /// - **The settings that decide what the elaborated program is**, which reach it without
    ///   passing through any source (`Configuration::elaboration_hash`).
    /// - **The build of the compiler.** A cached typed expression is serialized in a format the
    ///   compiler defines, and a differently-built compiler may define it differently — reading such
    ///   a cache back would misinterpret it. `build_time_utc!()` changes with every compiler build.
    ///
    /// Every value goes in through `HashSource`, which gives it a length of its own, so where one
    /// value ends and the next begins never depends on what the values are.
    pub fn module_dependency_hash(
        &self,
        module: &Name,
        config: &Configuration,
    ) -> Result<String, Errors> {
        let mut dependent_module_names = self
            .dependent_modules(module)
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        dependent_module_names.sort(); // To remove randomness introduced by HashSet, we sort it.
        let mut hash_source = HashSource::default();
        for mod_name in &dependent_module_names {
            hash_source.push_text(&self.find_mod(mod_name).unwrap().source.input.hash()?);
        }
        hash_source.push_text(&config.elaboration_hash());
        hash_source.push_text(build_time_utc!());
        Ok(hash_source.finish())
    }

    /// Reports each item an import statement names that the program does not have: a value, a type
    /// or a trait, and a namespace holding none of the three.
    pub fn validate_import_statements(&self) -> Result<(), Errors> {
        let mut errors = Errors::empty();

        let stmts = self.import_statements();
        let items = stmts.iter().map(|stmt| stmt.referred_items()).flatten();

        let values = self.global_values.keys().collect::<Set<_>>();
        let types = self.tycon_names_with_aliases();
        let traits = self.trait_names_with_aliases();
        let assoc_tys = self.assoc_ty_to_arity();

        for item in items {
            match item {
                ImportItem::Symbol(name, src) => {
                    if values.contains(&name) {
                        continue;
                    }
                    errors.append(Errors::from_msg_srcs(
                        format!("Cannot find value named `{}`.", name.to_string()),
                        &[&src],
                    ));
                }
                ImportItem::TypeOrTrait(name, src) => {
                    if types.contains(&name)
                        || traits.contains(&name)
                        || assoc_tys.contains_key(&name)
                    {
                        continue;
                    }
                    errors.append(Errors::from_msg_srcs(
                        format!("Cannot find entity named `{}`.", name.to_string()),
                        &[&src],
                    ));
                }
                ImportItem::NameSpace(namespace, src) => {
                    // Search for an entity that is in the namespace.
                    if values.iter().any(|name| name.is_in_namespace(&namespace)) {
                        continue;
                    }
                    if types.iter().any(|name| name.is_in_namespace(&namespace)) {
                        continue;
                    }
                    if traits.iter().any(|name| name.is_in_namespace(&namespace)) {
                        continue;
                    }
                    errors.append(Errors::from_msg_srcs(
                        format!(
                            "Namespace `{}` is not defined or empty.",
                            namespace.to_string()
                        ),
                        &[&src],
                    ));
                }
            }
        }
        errors.to_result()
    }

    /// The smallest node of the program covering `pos`, searched over the global values, the type
    /// definitions, the traits, the names written in the `FFI_EXPORT`, `DEPRECATED` and `TEST`
    /// pragmas, and the import statements of the module the position's file declares.
    pub fn find_node_at(&self, pos: &SourcePos) -> Option<EndNode> {
        for (name, gv) in &self.global_values {
            let node = gv.find_node_at(name, pos);
            if node.is_some() {
                return node;
            }
        }
        for td in &self.type_defns {
            let node = td.find_node_at(pos);
            if node.is_some() {
                return node;
            }
        }
        let node = self.trait_env.find_node_at(pos);
        if node.is_some() {
            return node;
        }
        // Cursor on the name token of a pragma.
        for (name, name_src) in self.pragma_value_names() {
            if name_src.whole().includes_pos_lsp(pos) {
                return Some(EndNode::Expr(Var::create(name.clone()), None));
            }
        }
        let mod_name = self
            .modules_from_files(&vec![pos.input.file_path.clone()])
            .ok()?
            .pop()?;
        for stmt in self
            .mod_to_import_stmts
            .get(&mod_name)
            .map_or(&[][..], Vec::as_slice)
            .iter()
        {
            let node = stmt.find_node_at(pos);
            if node.is_some() {
                return node;
            }
        }

        None
    }

    /// Every instantiated symbol written out as Fix source — a type signature and a definition
    /// apiece — ordered by that signature, so that the text two compilations produce can be
    /// compared.
    pub fn stringify_symbols(&self) -> Text {
        let mut sym_texts: Vec<(String, Text)> = vec![];
        for sym in self.symbols.values() {
            let mut sym_text = Text::empty();

            let type_sgn_str = format!("{} : {};", sym.name.to_string(), sym.ty.to_string());
            let type_sgn = Text::from_str(&type_sgn_str);
            sym_text = sym_text.append(type_sgn);

            let code = Text::from_str(&format!("{} = ", sym.name.to_string()))
                .append_nobreak(
                    sym.expr
                        .as_ref()
                        .unwrap()
                        .expr
                        .stringify()
                        .brace_if_multiline(),
                )
                .append_to_last_line(";");
            sym_text = sym_text.append(code);

            sym_texts.push((type_sgn_str, sym_text));
        }
        sym_texts.sort_by(|(a, _), (b, _)| a.cmp(b));

        let mut text = Text::empty();
        for (_, sym_text) in sym_texts {
            text = text.append(sym_text);
            text = text.append(Text::from_str(""));
        }

        text
    }

    /// Writes the instantiated symbols to `.fixlang/{step_name}.symbols.fix`, naming the file after
    /// the step of the pipeline the program stands at.
    pub fn emit_symbols(&self, step_name: &str) {
        let file_name = format!("{}/{}.symbols.fix", DOT_FIXLANG, step_name);
        let file_path = PathBuf::from(file_name);

        let text = self.stringify_symbols().to_string();
        let mut file = File::create(&file_path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// A type checker for this program: the trait, type and kind environments it declares, the
    /// modules each module imports, and the declared type of every global value. It runs on the
    /// number of worker threads `config` names.
    ///
    /// The checker tolerates a type error where the `diagnostics` subcommand asks it to, so that an
    /// editor is given a typed expression for a file that does not check; every other subcommand
    /// checks strictly.
    pub fn create_typechecker(&self, config: &Configuration) -> TypeCheckContext {
        let error_tolerant = matches!(
            &config.subcommand,
            SubCommand::Diagnostics(d) if d.error_tolerant
        );
        let mut typechecker = TypeCheckContext::new(
            self.trait_env.clone(),
            self.type_env(),
            self.kind_env(),
            self.mod_to_import_stmts.clone(),
            config.num_worker_thread,
            error_tolerant,
        );

        // Register type declarations of global symbols to typechecker.
        let globals = self
            .global_values
            .iter()
            .map(|(name, gv)| (name.clone(), gv.scm().clone()))
            .collect::<Vec<_>>();
        typechecker.scope.set_globals(globals);

        typechecker
    }
}

/// What the smallest node covering a source position is, as `find_node_at` answers it. Hover,
/// goto-definition, references and rename each read the position they are asked about from here.
#[derive(Serialize, Deserialize)]
pub enum EndNode {
    /// A name used in an expression, with the type the name was inferred to have. The type is
    /// `None` where the name stands outside an expression: the value an `FFI_EXPORT`,
    /// `DEPRECATED` or `TEST` pragma names, and a value written as an item of an import statement.
    Expr(Var, Option<Arc<TypeNode>>),
    /// A name a pattern binds, with the type the name was inferred to have.
    Pattern(Var, Option<Arc<TypeNode>>),
    /// A type name written in a type.
    Type(TyCon),
    /// A trait name.
    Trait(TraitId),
    /// A name written as an item of an import statement, which names a type or a trait; the
    /// statement is written the same way for either.
    TypeOrTrait(FullName),
    /// A module name written in an import statement.
    Module(Name),
    /// The name on the left-hand side of a global value's declaration or definition.
    ValueDecl(FullName),
    /// An associated type name, such as `Item` in `Item iter`.
    AssocType(AssocType),
    /// A struct field name: the bare name written in the type definition, or the one written in an
    /// `Expr::MakeStruct` or a `Pattern::Struct`.
    Field(TyCon, Name),
    /// A union variant name: the bare name written in the type definition, or the one written in a
    /// `Pattern::Union`.
    Variant(TyCon, Name),
    /// The type a `_` type wildcard written in a type annotation was inferred to, which hover
    /// displays.
    InferredType(Arc<TypeNode>),
}
