//! The occurrence index: every place the program writes a name, with what the name refers to after
//! name resolution.

use crate::ast::equality::Equality;
use crate::ast::expr::{Expr, ExprNode, FieldSrc};
use crate::ast::import::{ImportOrigin, ImportTreeNode};
use crate::ast::name::{FullName, Name, NameSpace, NameSrc};
use crate::ast::pattern::{Pattern, PatternNode};
use crate::ast::predicate::Predicate;
use crate::ast::program::{Program, SymbolExpr};
use crate::ast::qual_pred::QualPred;
use crate::ast::qual_type::QualType;
use crate::ast::traits::TraitId;
use crate::ast::typedecl::TypeDeclValue;
use crate::ast::types::{AssocType, TyCon, Type, TypeNode};
use crate::misc::{Map, Set};
use crate::parse::sourcefile::{SourcePos, Span};
use std::sync::Arc;

/// What a written name refers to.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum Symbol {
    /// A local variable, identified by the span of the name its binder writes.
    Local(Span),
    /// A global value or a trait member.
    Global(FullName),
    /// A type constructor or a type alias.
    Type(TyCon),
    /// A trait or a trait alias.
    Trait(TraitId),
    /// An associated type.
    AssocType(AssocType),
    /// A field of the struct.
    Field(TyCon, Name),
    /// A variant of the union.
    Variant(TyCon, Name),
    /// A module.
    Module(Name),
}

/// One place the program writes a name.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Occurrence {
    /// The span of the name, without the namespace written before it.
    pub span: Span,
    /// What the name refers to.
    pub symbol: Symbol,
    /// The text the name writes before the name of `symbol`: the prefix of an accessor's name for
    /// the field or the variant it accesses (`@` of `@x`), and the empty string otherwise.
    pub prefix: &'static str,
    /// Whether the name is written where `symbol` is declared or defined, and which of the two.
    pub declaration: Option<Declaration>,
    /// The global value whose body writes the name, or `None` for a name written outside a body.
    pub enclosing_value: Option<FullName>,
    /// For a span writing a struct field as its name alone (`S { x }`), which writes the field and a
    /// variable at once: which of the two this occurrence is.
    pub shorthand: Option<ShorthandRole>,
    /// Whether a request at a position inside the span asks about this occurrence. The field an
    /// accessor's name embeds, and the field of a field written as its name alone, leave the
    /// position to the accessor and to the variable written at the same span.
    pub is_cursor_target: bool,
}

/// How an occurrence written where its symbol comes into being takes part in that.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Declaration {
    /// Where the symbol is defined apart from its declaration: the left-hand side of a value's
    /// definition written apart from its type signature, the member a trait implementation
    /// defines, and the associated type it implements.
    Defines,
    /// Where the symbol is declared: a value's type signature, a type, a field, a variant, a trait,
    /// a trait alias, an associated type, and the binder of a local variable.
    Declares,
}

/// What an occurrence is at a span writing a struct field as its name alone (`S { x }`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ShorthandRole {
    /// The struct field.
    Field,
    /// The variable, or the global value, the name also writes.
    Value,
}

/// A name written in a body the type check failed on, which name resolution could not tell the
/// meaning of: a name more than one entity in scope can stand for, or one no entity stands for.
#[derive(Clone)]
pub(super) struct UnresolvedName {
    /// The name as written, with the namespace written before it.
    pub written: FullName,
    /// The span of the name, without the namespace.
    pub span: Span,
}

/// What the occurrence index holds.
pub(super) struct OccurrenceIndex {
    /// Every occurrence of a name the program writes, each once.
    pub occurrences: Vec<Occurrence>,
    /// Every name written where the compiler could not tell what it refers to.
    pub unresolved: Vec<UnresolvedName>,
}

/// The occurrence index of `program`.
pub(super) fn occurrence_index(program: &Program) -> OccurrenceIndex {
    let mut collector = Collector {
        program,
        occurrences: vec![],
        unresolved: vec![],
        enclosing_value: None,
        scope: vec![],
    };
    collector.collect_program();
    let unresolved = collector.unresolved;
    let mut occurrences = collector.occurrences;
    // A span writing a field as its name alone also writes a variable or a global value.
    let shorthand_spans: Set<Span> = occurrences
        .iter()
        .filter(|occ| occ.shorthand == Some(ShorthandRole::Field))
        .map(|occ| occ.span.clone())
        .collect();
    for occ in &mut occurrences {
        if occ.shorthand.is_none() && shorthand_spans.contains(&occ.span) {
            occ.shorthand = Some(ShorthandRole::Value);
        }
    }
    // The walk reaches some names twice, as a declaration and as written in a type: a trait's
    // name in the constraint of its member's type, for one. Each name is listed once, as a
    // declaration where one of its records says so.
    let mut merged: Map<(Span, Symbol, &'static str), Occurrence> = Map::default();
    for occ in occurrences {
        let key = (occ.span.clone(), occ.symbol.clone(), occ.prefix);
        match merged.get_mut(&key) {
            Some(kept) => {
                kept.declaration = kept.declaration.max(occ.declaration);
                kept.is_cursor_target |= occ.is_cursor_target;
                kept.shorthand = kept.shorthand.or(occ.shorthand);
            }
            None => {
                merged.insert(key, occ);
            }
        }
    }
    OccurrenceIndex {
        occurrences: merged.into_values().collect(),
        unresolved,
    }
}

/// The occurrence a request at `pos` asks about: the innermost one whose span covers `pos`.
pub(super) fn occurrence_at<'a>(
    occurrences: &'a [Occurrence],
    pos: &SourcePos,
) -> Option<&'a Occurrence> {
    occurrences
        .iter()
        .filter(|occ| occ.is_cursor_target && occ.span.includes_pos_lsp(pos))
        .min_by_key(|occ| occ.span.end - occ.span.start)
}

/// Every occurrence of `symbol`.
pub(super) fn occurrences_of<'a>(
    occurrences: &'a [Occurrence],
    symbol: &'a Symbol,
) -> impl Iterator<Item = &'a Occurrence> {
    occurrences.iter().filter(move |occ| &occ.symbol == symbol)
}

/// The walk that collects the occurrences.
struct Collector<'a> {
    /// The program the walk reads.
    program: &'a Program,
    /// The occurrences found so far. A name the walk reaches twice is listed twice here, and
    /// `occurrence_index` merges the two.
    occurrences: Vec<Occurrence>,
    /// The names found so far that the compiler could not resolve.
    unresolved: Vec<UnresolvedName>,
    /// The global value whose body the walk is in.
    enclosing_value: Option<FullName>,
    /// The local variables in scope at the point of the walk, the innermost last, each with the
    /// span of the name its binder writes.
    scope: Vec<(FullName, Span)>,
}

impl<'a> Collector<'a> {
    /// Records the name `written`, whose name is written at `span`, as one the compiler could not
    /// resolve.
    fn push_unresolved(&mut self, written: &FullName, span: &Span) {
        self.unresolved.push(UnresolvedName {
            written: written.clone(),
            span: span.clone(),
        });
    }

    /// Whether `tc` is a type constructor or a type alias the program declares.
    fn is_declared_type(&self, tc: &TyCon) -> bool {
        self.program.type_env.tycons().contains_key(tc)
            || self.program.type_env.aliases.contains_key(tc)
    }

    /// Records a type constructor written at `name_src` in a body or a type: an occurrence of it,
    /// or, where it names no declared type, an unresolved name.
    fn collect_type_name(&mut self, tc: &TyCon, name_src: &NameSrc) {
        if self.is_declared_type(tc) {
            self.push(&name_src.name, Symbol::Type(tc.clone()), None);
            self.collect_namespace(&tc.name, name_src, None);
        } else {
            self.push_unresolved(&tc.name, &name_src.name);
        }
    }

    /// Records an occurrence a request at its span asks about.
    fn push(&mut self, span: &Span, symbol: Symbol, declaration: Option<Declaration>) {
        self.occurrences.push(Occurrence {
            span: span.clone(),
            symbol,
            prefix: "",
            declaration,
            enclosing_value: self.enclosing_value.clone(),
            shorthand: None,
            is_cursor_target: true,
        });
    }

    /// Records every name the program writes: in global values and their bodies, type definitions,
    /// traits, trait aliases, trait implementations, pragmas and import statements.
    fn collect_program(&mut self) {
        let program = self.program;
        for (name, gv) in &program.global_values {
            if gv.compiler_defined_method || name.is_generated() {
                // An accessor the compiler defines writes no name of its own, and its type reuses
                // the spans of the field it accesses.
                continue;
            }
            let symbol = Symbol::Global(name.clone());
            if let Some(span) = &gv.decl_src {
                self.push(span, symbol.clone(), Some(Declaration::Declares));
            }
            if let Some(span) = &gv.defn_src {
                self.push(span, symbol.clone(), Some(Declaration::Defines));
            }
            self.collect_qual_type(&gv.syn_qual_ty);
            match &gv.expr {
                SymbolExpr::Simple(te) => self.collect_body(name, &te.expr),
                SymbolExpr::Method(impls) => {
                    for impl_ in impls {
                        for span in &impl_.lhs_srcs {
                            self.push(span, symbol.clone(), Some(Declaration::Defines));
                        }
                        self.collect_body(name, &impl_.expr.expr);
                    }
                }
            }
        }
        for td in &program.type_defns {
            let tc = td.tycon();
            if let Some(span) = &td.name_src {
                self.push(span, Symbol::Type(tc.clone()), Some(Declaration::Declares));
            }
            match &td.value {
                TypeDeclValue::Struct(s) => {
                    for field in &s.fields {
                        if let Some(span) = &field.name_src {
                            self.push(
                                span,
                                Symbol::Field(tc.clone(), field.name.clone()),
                                Some(Declaration::Declares),
                            );
                        }
                        self.collect_type(&field.syn_ty);
                    }
                }
                TypeDeclValue::Union(u) => {
                    for field in &u.fields {
                        if let Some(span) = &field.name_src {
                            let symbol = Symbol::Variant(tc.clone(), field.name.clone());
                            self.push(span, symbol, Some(Declaration::Declares));
                        }
                        self.collect_type(&field.syn_ty);
                    }
                }
                TypeDeclValue::Alias(a) => self.collect_type(&a.value),
            }
        }
        for (trait_id, trait_defn) in &program.trait_env.traits {
            if let Some(span) = &trait_defn.name_src {
                self.push(
                    span,
                    Symbol::Trait(trait_id.clone()),
                    Some(Declaration::Declares),
                );
            }
            for (name, assoc_defn) in &trait_defn.assoc_types {
                if let Some(span) = &assoc_defn.name_src {
                    let symbol = Symbol::AssocType(assoc_type_of(trait_id, name));
                    self.push(span, symbol, Some(Declaration::Declares));
                }
            }
        }
        for (alias_id, alias) in &program.trait_env.aliases.data {
            if let Some(span) = &alias.name_src {
                self.push(
                    span,
                    Symbol::Trait(alias_id.clone()),
                    Some(Declaration::Declares),
                );
            }
            for (trait_id, name_src) in &alias.value {
                self.collect_trait_name(trait_id, name_src);
            }
        }
        for impls in program.trait_env.impls.values() {
            for impl_ in impls {
                let trait_id = &impl_.qual_pred.predicate.trait_id;
                self.collect_qual_pred(&impl_.qual_pred);
                for sig in impl_.member_sigs.values() {
                    self.collect_qual_type(sig);
                }
                for (name, assoc_impl) in &impl_.assoc_types {
                    if let Some(span) = &assoc_impl.name_src {
                        let symbol = Symbol::AssocType(assoc_type_of(trait_id, name));
                        self.push(span, symbol, Some(Declaration::Defines));
                    }
                    self.collect_type(&assoc_impl.impl_type_as_written);
                    self.collect_type(&assoc_impl.value);
                }
            }
        }
        for (name, name_src) in program.pragma_value_names() {
            self.collect_global_value_name(name, name_src, false);
        }
        for stmts in program.mod_to_import_stmts.values() {
            for stmt in stmts {
                if stmt.origin != ImportOrigin::Written {
                    continue;
                }
                if let Some(span) = &stmt.module_span {
                    self.push(span, Symbol::Module(stmt.module_name.clone()), None);
                }
                let path = NameSpace::new(vec![stmt.module_name.clone()]);
                for node in stmt.items.iter().chain(stmt.hiding.iter()) {
                    self.collect_import_node(node, &path);
                }
            }
        }
    }

    /// Records the namespace names `name_src` writes before the name of `full`. The name written
    /// right before the name stands for `owner` where `owner` is given: the type an accessor
    /// belongs to, or the trait a member or an associated type belongs to. The first name of a
    /// full namespace is the module.
    fn collect_namespace(&mut self, full: &FullName, name_src: &NameSrc, owner: Option<Symbol>) {
        for (namespace, span) in name_src.namespaces_written(&full.namespace) {
            let symbol = if namespace == full.namespace && owner.is_some() {
                owner.clone()
            } else if namespace.names.len() == 1 {
                Some(Symbol::Module(namespace.names[0].clone()))
            } else {
                None
            };
            if let Some(symbol) = symbol {
                self.push(&span, symbol, None);
            }
        }
    }

    /// Records a reference to the global value `name` written at `name_src`, with the field an
    /// accessor's name embeds.
    ///
    /// # Arguments
    /// * `writes_field_alone` — whether the name written is the name of the field an accessor
    ///   accesses, as the `x` of the index syntax `[^x]` names the accessor `act_x`.
    fn collect_global_value_name(
        &mut self,
        name: &FullName,
        name_src: &NameSrc,
        writes_field_alone: bool,
    ) {
        self.push(&name_src.name, Symbol::Global(name.clone()), None);
        let owner = owner_of_global_value(self.program, name);
        self.collect_namespace(name, name_src, owner);
        self.collect_field_of_accessor(name, &name_src.name, writes_field_alone);
    }

    /// Where `name` is an accessor the compiler defines, records the field or the variant it
    /// accesses, written at `name_span`. The span writes the accessor's name, or, where
    /// `writes_field_alone` says so, the field's name alone.
    fn collect_field_of_accessor(
        &mut self,
        name: &FullName,
        name_span: &Span,
        writes_field_alone: bool,
    ) {
        let Some(accessed) = self.program.field_of_accessor(name) else {
            return;
        };
        let prefix = if writes_field_alone {
            ""
        } else {
            accessed.prefix
        };
        let symbol = if accessed.is_variant {
            Symbol::Variant(accessed.tycon, accessed.field)
        } else {
            Symbol::Field(accessed.tycon, accessed.field)
        };
        self.push_field_in_name(name_span, prefix, symbol);
    }

    /// Records `symbol`, a field or a variant, written in the name at `name_span` after `prefix`.
    fn push_field_in_name(&mut self, name_span: &Span, prefix: &'static str, symbol: Symbol) {
        self.occurrences.push(Occurrence {
            span: name_span.clone(),
            symbol,
            prefix,
            declaration: None,
            enclosing_value: self.enclosing_value.clone(),
            shorthand: None,
            is_cursor_target: false,
        });
    }

    /// Records the trait `trait_id` written at `name_src`.
    fn collect_trait_name(&mut self, trait_id: &TraitId, name_src: &NameSrc) {
        self.push(&name_src.name, Symbol::Trait(trait_id.clone()), None);
        self.collect_namespace(&trait_id.name, name_src, None);
    }

    /// Records the names a type signature writes: its constraints and its type.
    fn collect_qual_type(&mut self, qual_ty: &QualType) {
        for pred in &qual_ty.preds {
            self.collect_predicate(pred);
        }
        for eq in &qual_ty.eqs {
            self.collect_equality(eq);
        }
        self.collect_type(&qual_ty.ty);
    }

    /// Records the names the head of a trait implementation writes, its constraints included.
    fn collect_qual_pred(&mut self, qual_pred: &QualPred) {
        for pred in &qual_pred.pred_constraints {
            self.collect_predicate(pred);
        }
        for eq in &qual_pred.eq_constraints {
            self.collect_equality(eq);
        }
        self.collect_predicate(&qual_pred.predicate);
    }

    /// Records the names a trait constraint `ty : Trait` writes.
    fn collect_predicate(&mut self, pred: &Predicate) {
        if let Some(name_src) = &pred.trait_src {
            self.collect_trait_name(&pred.trait_id, name_src);
        }
        self.collect_type(&pred.ty);
    }

    /// Records the names an equality constraint `Assoc ty = value` writes.
    fn collect_equality(&mut self, eq: &Equality) {
        self.collect_assoc_type_name(&eq.assoc_type);
        for arg in &eq.args {
            self.collect_type(arg);
        }
        self.collect_type(&eq.value);
    }

    /// Records the associated type `assoc_type` where it is written.
    fn collect_assoc_type_name(&mut self, assoc_type: &AssocType) {
        if let Some(name_src) = &assoc_type.src {
            self.push(&name_src.name, Symbol::AssocType(assoc_type.clone()), None);
            let owner = Some(Symbol::Trait(assoc_type.trait_id()));
            self.collect_namespace(&assoc_type.name, name_src, owner);
        }
    }

    /// Records the names a type writes. A type an alias expansion produced is read as written.
    fn collect_type(&mut self, ty: &Arc<TypeNode>) {
        if let Some(written) = &ty.info.as_written {
            return self.collect_type(written);
        }
        match &ty.ty {
            Type::TyVar(_) => {}
            Type::TyCon(tc) => {
                if let Some(name_src) = &ty.info.name_src {
                    self.collect_type_name(tc, name_src);
                }
            }
            Type::TyApp(fun, arg) => {
                self.collect_type(fun);
                self.collect_type(arg);
            }
            Type::AssocTy(assoc_type, args) => {
                self.collect_assoc_type_name(assoc_type);
                for arg in args {
                    self.collect_type(arg);
                }
            }
        }
    }

    /// Records the names the body `expr` of the global value `value` writes.
    fn collect_body(&mut self, value: &FullName, expr: &Arc<ExprNode>) {
        self.enclosing_value = Some(value.clone());
        self.collect_expr(expr);
        self.enclosing_value = None;
    }

    /// Records the names an expression writes. `self.scope` holds the local variables in scope.
    fn collect_expr(&mut self, expr: &Arc<ExprNode>) {
        match &*expr.expr {
            Expr::Var(var) => {
                let name = &var.name;
                if name.is_generated() {
                    return;
                }
                let Some(name_span) = expr.var_name_src().cloned() else {
                    return;
                };
                if name.is_local() {
                    let binder = self
                        .scope
                        .iter()
                        .rev()
                        .find(|(bound, _)| bound == name)
                        .map(|(_, span)| span.clone());
                    match binder {
                        Some(binder) => self.push(&name_span, Symbol::Local(binder), None),
                        // A name bound by no variable in scope names a global value that name
                        // resolution left unresolved.
                        None => self.push_unresolved(name, &name_span),
                    }
                    return;
                }
                if !self.program.global_values.contains_key(name) {
                    self.push_unresolved(name, &name_span);
                    return;
                }
                if let Some(name_src) = &expr.name_src {
                    let writes_field_alone = expr.struct_act_func_in_index_syntax;
                    self.collect_global_value_name(name, name_src, writes_field_alone);
                } else if let Some(span) = &expr.source {
                    // A variable built from other syntax, which the walk takes as written at its
                    // span: a field written as its name alone (`S { x }`), which writes the name,
                    // and an operator (`+`), which stands for the global value it calls.
                    self.collect_global_value_name(name, &NameSrc::bare(span.clone()), false);
                }
            }
            Expr::Builtin(_) => {}
            Expr::App(fun, args) => {
                self.collect_expr(fun);
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            Expr::Lam(_, body) => self.collect_expr(body),
            Expr::Let(pat, bound, val) => {
                self.collect_expr(bound);
                let depth = self.scope.len();
                self.collect_pattern(pat);
                self.collect_expr(val);
                self.scope.truncate(depth);
            }
            Expr::If(cond, then_expr, else_expr) => {
                self.collect_expr(cond);
                self.collect_expr(then_expr);
                self.collect_expr(else_expr);
            }
            Expr::Match(cond, arms) => {
                self.collect_expr(cond);
                for (pat, val) in arms {
                    let depth = self.scope.len();
                    self.collect_pattern(pat);
                    self.collect_expr(val);
                    self.scope.truncate(depth);
                }
            }
            Expr::TyAnno(e, ty) => {
                self.collect_expr(e);
                self.collect_type(ty);
            }
            Expr::MakeStruct(tc, fields) => {
                if let Some(name_src) = &expr.name_src {
                    self.collect_type_name(tc, name_src);
                }
                for (name, field_src, val) in fields {
                    self.collect_field_name(tc, name, field_src);
                    self.collect_expr(val);
                }
            }
            Expr::ArrayLit(elems) => {
                for elem in elems {
                    self.collect_expr(elem);
                }
            }
            Expr::FFICall(_, _, _, _, args, _) => {
                for arg in args {
                    self.collect_expr(arg);
                }
            }
            Expr::Eval(side, main) => {
                self.collect_expr(side);
                self.collect_expr(main);
            }
        }
    }

    /// Records the field `name` of the struct `tc`, written at `field_src` in a struct construction
    /// or a struct pattern. A name that names no field of a declared struct, as the field of a
    /// struct name resolution left unresolved does, is recorded as an unresolved name.
    fn collect_field_name(&mut self, tc: &TyCon, name: &Name, field_src: &Option<FieldSrc>) {
        if let Some(field_src) = field_src {
            let names_a_field = self
                .program
                .type_env
                .tycons()
                .get(tc)
                .is_some_and(|ti| ti.fields.iter().any(|f| &f.name == name));
            if !names_a_field {
                self.push_unresolved(&FullName::local(name), &field_src.name_src);
                return;
            }
            self.occurrences.push(Occurrence {
                span: field_src.name_src.clone(),
                symbol: Symbol::Field(tc.clone(), name.clone()),
                prefix: "",
                declaration: None,
                enclosing_value: self.enclosing_value.clone(),
                shorthand: field_src.is_shorthand.then_some(ShorthandRole::Field),
                is_cursor_target: !field_src.is_shorthand,
            });
        }
    }

    /// Records the names a pattern writes, and brings the variables it binds into scope.
    fn collect_pattern(&mut self, pat: &Arc<PatternNode>) {
        match &pat.pattern {
            Pattern::Var(var, ty) => {
                if !var.name.is_generated() && !var.name.is_pattern_wildcard() {
                    assert!(
                        pat.info.source.is_none() || pat.info.var_name_src.is_some(),
                        "the variable pattern `{}` is written in the source and has no span of its name",
                        var.name.to_string()
                    );
                    if let Some(span) = &pat.info.var_name_src {
                        self.push(
                            span,
                            Symbol::Local(span.clone()),
                            Some(Declaration::Declares),
                        );
                        self.scope.push((var.name.clone(), span.clone()));
                    }
                }
                if let Some(ty) = ty {
                    self.collect_type(ty);
                }
            }
            Pattern::Struct(tc, fields, _) => {
                if let Some(name_src) = &pat.info.name_src {
                    self.collect_type_name(tc, name_src);
                }
                for (name, field_src, sub) in fields {
                    self.collect_field_name(tc, name, field_src);
                    self.collect_pattern(sub);
                }
            }
            Pattern::Union(variant, variant_src, sub) => {
                if let Some(variant_src) = variant_src {
                    match Pattern::variant_union_tycon(variant)
                        .filter(|tc| self.declares_variant(tc, &variant.name))
                    {
                        Some(tc) => {
                            let symbol = Symbol::Variant(tc.clone(), variant.name.clone());
                            self.push(&variant_src.name, symbol, None);
                            self.collect_namespace(variant, variant_src, Some(Symbol::Type(tc)));
                        }
                        None => self.push_unresolved(variant, &variant_src.name),
                    }
                }
                self.collect_pattern(sub);
            }
        }
    }

    /// Whether the union `tc` declares the variant `name`.
    fn declares_variant(&self, tc: &TyCon, name: &Name) -> bool {
        self.program
            .type_env
            .tycons()
            .get(tc)
            .is_some_and(|ti| ti.declares_variant(name))
    }

    /// Records the names an import tree node writes.
    ///
    /// # Arguments
    /// * `path` — the namespace the node is written under, starting with the imported module.
    fn collect_import_node(&mut self, node: &ImportTreeNode, path: &NameSpace) {
        match node {
            ImportTreeNode::Any(_) => {}
            ImportTreeNode::Symbol(name, span) => {
                let Some(span) = span else { return };
                let full = FullName::new(path, name);
                self.push(span, Symbol::Global(full.clone()), None);
                self.collect_field_of_accessor(&full, span, false);
            }
            ImportTreeNode::TypeOrTrait(name, span) => {
                let Some(span) = span else { return };
                let full = FullName::new(path, name);
                if let Some(symbol) = self.import_item_symbol(&full) {
                    self.push(span, symbol, None);
                }
            }
            ImportTreeNode::NameSpace(name, children, span) => {
                let mut names = path.names.clone();
                names.push(name.clone());
                let inner = NameSpace::new(names);
                if let Some(span) = span {
                    if let Some(symbol) = self.import_namespace_owner(&inner, children) {
                        self.push(span, symbol, None);
                    }
                }
                for child in children {
                    self.collect_import_node(child, &inner);
                }
            }
        }
    }

    /// What `full`, written as an item of an import statement, names: a type, a trait, or an
    /// associated type.
    fn import_item_symbol(&self, full: &FullName) -> Option<Symbol> {
        let program = self.program;
        let tc = TyCon::new(full.clone());
        if self.is_declared_type(&tc) {
            return Some(Symbol::Type(tc));
        }
        let trait_id = TraitId::from_fullname(full.clone());
        if program.trait_env.traits.contains_key(&trait_id)
            || program.trait_env.aliases.is_alias(&trait_id)
        {
            return Some(Symbol::Trait(trait_id));
        }
        let (owner, assoc_name) = TraitId::split_member_fullname(full)?;
        let trait_defn = program.trait_env.traits.get(&owner)?;
        trait_defn
            .assoc_types
            .contains_key(&assoc_name)
            .then(|| Symbol::AssocType(assoc_type_of(&owner, &assoc_name)))
    }

    /// What the namespace `namespace` of an import statement, holding `children`, stands for: the
    /// struct or the union whose accessors every child names, or the trait whose members and
    /// associated types every child names.
    fn import_namespace_owner(
        &self,
        namespace: &NameSpace,
        children: &[ImportTreeNode],
    ) -> Option<Symbol> {
        let program = self.program;
        let full = namespace.clone().to_fullname();
        let tc = TyCon::new(full.clone());
        if program.is_struct_or_union(&tc)
            && classify_namespace_children(program, namespace, children)
                == NamespaceClassification::AllAuto
        {
            return Some(Symbol::Type(tc));
        }
        let trait_id = TraitId::from_fullname(full);
        let trait_defn = program.trait_env.traits.get(&trait_id)?;
        let names_member = |child: &ImportTreeNode| match child {
            ImportTreeNode::Symbol(name, _) => {
                program
                    .trait_member_of(&FullName::new(namespace, name))
                    .as_ref()
                    == Some(&trait_id)
            }
            ImportTreeNode::TypeOrTrait(name, _) => trait_defn.assoc_types.contains_key(name),
            ImportTreeNode::Any(_) => true,
            ImportTreeNode::NameSpace(_, _, _) => false,
        };
        (!children.is_empty() && children.iter().all(names_member)).then(|| Symbol::Trait(trait_id))
    }
}

/// What the namespace written right before the name of the global value `name` stands for: the
/// struct or the union of an accessor the compiler defines, or the trait of a trait member. A
/// value of any other namespace has no owner, and a rename of a type or a trait leaves it where
/// it is.
pub(super) fn owner_of_global_value(program: &Program, name: &FullName) -> Option<Symbol> {
    if program.is_compiler_defined_method(name) {
        return Some(Symbol::Type(TyCon::new(
            name.namespace.clone().to_fullname(),
        )));
    }
    program.trait_member_of(name).map(Symbol::Trait)
}

/// The associated type `name` of the trait `trait_id`.
fn assoc_type_of(trait_id: &TraitId, name: &Name) -> AssocType {
    AssocType {
        name: FullName::new(&trait_id.name.to_namespace(), name),
        src: None,
    }
}

/// What the children of an import statement's namespace, whose path is a struct's or a union's
/// full name, name.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NamespaceClassification {
    /// Every child names an accessor the compiler defines for the type.
    AllAuto,
    /// Every child names something else the namespace holds, or there is no child.
    AllUser,
    /// Some children name accessors and some name other things.
    Mixed,
}

/// Classifies the children of an import statement's namespace whose path is `namespace_path`.
pub(super) fn classify_namespace_children(
    program: &Program,
    namespace_path: &NameSpace,
    children: &[ImportTreeNode],
) -> NamespaceClassification {
    let mut has_auto = false;
    let mut has_user = false;
    for child in children {
        let (auto, user) = classify_child(program, namespace_path, child);
        has_auto |= auto;
        has_user |= user;
    }
    match (has_auto, has_user) {
        (true, false) => NamespaceClassification::AllAuto,
        (true, true) => NamespaceClassification::Mixed,
        (false, _) => NamespaceClassification::AllUser,
    }
}

/// Whether one child of an import statement's namespace names accessors the compiler defines, and
/// whether it names anything else. `*` can name both at once.
pub(super) fn classify_child(
    program: &Program,
    namespace_path: &NameSpace,
    child: &ImportTreeNode,
) -> (bool, bool) {
    match child {
        ImportTreeNode::Any(_) => scan_namespace_for_auto_user(program, namespace_path),
        ImportTreeNode::Symbol(name, _) => {
            let full = FullName::new(namespace_path, name);
            let is_auto = program.is_compiler_defined_method(&full);
            (is_auto, !is_auto)
        }
        ImportTreeNode::TypeOrTrait(_, _) | ImportTreeNode::NameSpace(_, _, _) => (false, true),
    }
}

/// Whether the namespace `namespace_path` holds accessors the compiler defines, and whether it
/// holds anything else: a global value, a type, a trait, or a namespace nested in it.
fn scan_namespace_for_auto_user(program: &Program, namespace_path: &NameSpace) -> (bool, bool) {
    let mut has_auto = false;
    let mut has_user = false;
    for (full, gv) in &program.global_values {
        if full.namespace == *namespace_path {
            if gv.compiler_defined_method {
                has_auto = true;
            } else {
                has_user = true;
            }
        } else if full.namespace.names.starts_with(&namespace_path.names) {
            has_user = true;
        }
    }
    let lies_in_namespace =
        |full: &FullName| full.namespace.names.starts_with(&namespace_path.names);
    if program
        .type_env
        .tycons()
        .keys()
        .chain(program.type_env.aliases.keys())
        .any(|tc| lies_in_namespace(&tc.name))
        || program
            .trait_env
            .traits
            .keys()
            .chain(program.trait_env.aliases.data.keys())
            .any(|trait_id| lies_in_namespace(&trait_id.name))
    {
        has_user = true;
    }
    (has_auto, has_user)
}
