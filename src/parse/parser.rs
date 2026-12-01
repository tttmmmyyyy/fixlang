/// The pest parser for the Fix grammar (`parse/grammer.pest`); its `Rule` enum
/// and `parse` method drive both the full parser and the LSP lexer.
#[derive(Parser)]
#[grammar = "parse/grammer.pest"]
pub(crate) struct FixParser;

use crate::ast::{
    deprecation::DeprecationStatement,
    equality::Equality,
    export_statement::ExportStatement,
    expr::{
        expr_abs, expr_abs_param_src, expr_app, expr_array_lit, expr_eval, expr_ffi_call,
        expr_hole, expr_if, expr_let, expr_make_struct, expr_make_struct_with_srcs, expr_match,
        expr_tyanno, expr_var, var_local, var_var, AppSourceCodeOrderType, ExprNode, FieldSrc, Var,
    },
    import::{ImportStatement, ImportTreeNode},
    name::{FullName, Name, NameSpace},
    pattern::PatternNode,
    predicate::Predicate,
    program::{GlobalValueDecl, GlobalValueDefn, ModuleInfo, Program},
    qual_pred::QualPred,
    qual_type::QualType,
    test_statement::TestStatement,
    traits::{
        AssocTypeDefn, AssocTypeImpl, KindSignature, TraitAlias, TraitDefn, TraitId, TraitImpl,
        TraitMember,
    },
    typedecl::{Field, Struct, TypeAlias, TypeDeclValue, TypeDefn, Union},
    types::{
        kind_arrow, kind_star, make_tyvar, tycon, type_arrow_with_arrow_src, type_from_tyvar,
        type_tyapp, type_tycon, type_tyvar_star, AssocType, Kind, Scheme, TyCon, TyVar, TypeNode,
    },
};
use crate::configuration::{Configuration, DiagnosticsConfig, SubCommand};
use crate::constants::{
    BIND_RESULT_VAR_PREFIX, COMPOSE_FUNCTION_NAME, F64_NAME, I64_NAME, INDEXABLE_TRAIT_ACT_NAME,
    INDEXABLE_TRAIT_NAME, IO_DATA_NAME, MODULE_SEPARATOR, MONAD_BIND_NAME, MONAD_NAME, PARAM_NAME,
    PATTERN_WILDCARD_VAR_PREFIX, STD_NAME, STRUCT_ACT_SYMBOL, TEST_IGNORE_MARK,
    TYPE_WILDCARD_VAR_PREFIX,
};
use crate::error::{Error, Errors};
use crate::ffi::unsupported_128_bit_integer_msg;
use crate::fixstd::builtin::{
    expr_bool_lit, expr_float_lit, expr_int_lit, expr_nullptr_lit, expr_unit,
    floating_literal_value, integral_literal_value, make_f64_ty, make_i64_ty, make_io_tycon,
    make_numeric_ty, make_string_lit, make_tuple_name_abs, make_u8_ty, ADD_TRAIT_ADD_NAME,
    ADD_TRAIT_NAME, DIVIDE_TRAIT_DIVIDE_NAME, DIVIDE_TRAIT_NAME, EQ_TRAIT_EQ_NAME, EQ_TRAIT_NAME,
    LESS_THAN_OR_EQUAL_TO_TRAIT_NAME, LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME, LESS_THAN_TRAIT_LT_NAME,
    LESS_THAN_TRAIT_NAME, MULTIPLY_TRAIT_MULTIPLY_NAME, MULTIPLY_TRAIT_NAME, NEGATE_TRAIT_NAME,
    NEGATE_TRAIT_NEGATE_NAME, NOT_TRAIT_NAME, NOT_TRAIT_OP_NAME, REMAINDER_TRAIT_NAME,
    REMAINDER_TRAIT_REMAINDER_NAME, SUBTRACT_TRAIT_NAME, SUBTRACT_TRAIT_SUBTRACT_NAME,
};
use crate::misc::{make_map, save_temporary_source, to_absolute_path, Map};
use crate::parse::sourcefile::{SourceFile, Span};
use either::Either;
use pest::error::{Error as PestError, ErrorVariant, InputLocation};
use pest::iterators::{Pair, Pairs};
use pest::Parser;
use std::ops::Range;
use std::path::PathBuf;
use std::{
    cmp::min,
    mem::{replace, swap, take},
    sync::Arc,
};

struct ParseContext {
    // The list of sizes of tuples used in this module.
    tuple_sizes: Vec<u32>,
    // Context for parsing *-operator.
    do_context: DoContext,
    // The source code.
    source: SourceFile,
    // The module name.
    module_name: Name,
    // Curent namespace.
    namespace: NameSpace,
    // Configuration.
    config: Configuration,
    /// Every absolute-path `FullName` (value or type position) parsed
    /// from this source, paired with a `Vec<Span>` covering each token
    /// of the path in order: `[module_span, ns1_span, ..., leaf_span]`.
    /// Drained when the module finishes parsing to synthesize implicit
    /// imports for each absolute path, so module dependency tracking
    /// picks up modules reached only via absolute paths. The spans
    /// flow onto the synthesized import as `module.1` (for the module
    /// token) and into the `Option<Span>` slot of each
    /// `ImportTreeNode` (NameSpace / Symbol / TypeOrTrait) — the same
    /// shape a user-written `import Mod::Ns::hoge;` produces — so
    /// diagnostics and LSP queries can locate any component of the
    /// absolute path.
    abs_path_uses: Vec<(FullName, Vec<Span>)>,
    /// Counter for naming pattern-wildcard (`_`) binders; see
    /// `fresh_pattern_wildcard_name`.
    pattern_wildcard_counter: u32,
    /// Counter for naming `_` type wildcards; see `fresh_type_wildcard_name`.
    type_wildcard_counter: u32,
    /// Whether the type being parsed is the type annotation of an expression or a pattern, the one
    /// place a `_` type wildcard may stand.
    in_type_annotation: bool,
    /// The places where a `_` type wildcard is written outside a type annotation, each reported as
    /// an error once the module is parsed.
    misplaced_type_wildcards: Vec<Span>,
    /// The renaming the module of this source is compiled under, if any.
    renaming: Option<ModuleRenaming>,
}

/// A module that a source names by one name and that is compiled under another. Each place the
/// grammar names a module — the `module` declaration, an `import` statement, and the first name of
/// an absolute path — names the module `compiled` where it writes `written`.
///
/// # Examples
/// Under the renaming of `DocTest` to `DocTest.Example3.DocTest`, the source
/// `module DocTest; main : IO () = ::DocTest::helper;` declares the module
/// `DocTest.Example3.DocTest`, and its `main` refers to `::DocTest.Example3.DocTest::helper`.
#[derive(Clone)]
pub struct ModuleRenaming {
    /// The name the source writes.
    pub written: Name,
    /// The name the module is compiled as.
    pub compiled: Name,
}

/// Formats the fresh name `<prefix><counter>` and advances the counter.
fn next_prefixed_name(prefix: &str, counter: &mut u32) -> String {
    let name = format!("{}{}", prefix, *counter);
    *counter += 1;
    name
}

impl ParseContext {
    /// The context of parsing `source`, whose module `renaming`, if given, compiles under another
    /// name.
    fn from_source(
        source: SourceFile,
        config: &Configuration,
        renaming: Option<ModuleRenaming>,
    ) -> Self {
        Self {
            tuple_sizes: vec![],
            do_context: DoContext::default(),
            source,
            module_name: "".to_string(),
            namespace: NameSpace::local(),
            config: config.clone(),
            abs_path_uses: vec![],
            pattern_wildcard_counter: 0,
            type_wildcard_counter: 0,
            in_type_annotation: false,
            misplaced_type_wildcards: vec![],
            renaming,
        }
    }

    /// The context of parsing `source`, an input of `fix repl`, into `module`.
    fn of_repl_module(source: &SourceFile, module: &ReplModule, config: &Configuration) -> Self {
        let mut ctx = Self::from_source(source.clone(), config, None);
        ctx.enter_module(&module.name);
        ctx
    }

    /// Parses what follows as the content of the module `name`.
    fn enter_module(&mut self, name: &Name) {
        self.module_name = name.clone();
        self.namespace = NameSpace::new(vec![name.clone()]);
    }

    /// The name the module that the source writes as `written` is compiled as.
    fn compiled_module_name(&self, written: &str) -> Name {
        match &self.renaming {
            Some(renaming) if renaming.written == written => renaming.compiled.clone(),
            _ => written.to_string(),
        }
    }

    // Generate a fresh name for a pattern-wildcard (`_`) binder. Each `_`
    // gets a distinct name so that multiple `_`s in one pattern do not
    // collide. The `#` prefix cannot occur in a source identifier, so the
    // name never clashes with a user-written variable and the value bound
    // to it is left unreferenced (hence discarded).
    fn fresh_pattern_wildcard_name(&mut self) -> String {
        next_prefixed_name(
            PATTERN_WILDCARD_VAR_PREFIX,
            &mut self.pattern_wildcard_counter,
        )
    }

    // Generate a fresh type-variable name for a `_` type wildcard. Each
    // wildcard gets a distinct name so that independent wildcards (e.g. the two
    // in `(_, _)`) do not collide. See `TYPE_WILDCARD_VAR_PREFIX`.
    fn fresh_type_wildcard_name(&mut self) -> String {
        next_prefixed_name(TYPE_WILDCARD_VAR_PREFIX, &mut self.type_wildcard_counter)
    }

    /// The `_` type wildcard of kind `kind` written at `span`: a type variable under a fresh name.
    /// Unless the type being parsed is a type annotation, `span` is recorded as misplaced.
    fn make_type_wildcard(&mut self, kind: &Arc<Kind>, span: Span) -> Arc<TypeNode> {
        if !self.in_type_annotation {
            self.misplaced_type_wildcards.push(span.clone());
        }
        let tv = make_tyvar(&self.fresh_type_wildcard_name(), kind);
        type_from_tyvar(tv).set_source(Some(span))
    }
}

/// The `*`s met while an expression is parsed, which are turned into binds around it once it is
/// parsed.
#[derive(Default)]
struct DoContext {
    /// The number of `*`s pushed, which numbers the variable of the next one's result.
    counter: u32,
    /// The `*`s in the expression being parsed, in the order they were pushed.
    monads: Vec<BindOperatorInfo>,
}

/// One `*` met while an expression is parsed.
struct BindOperatorInfo {
    /// The span of the `*`.
    operator_src: Span,
    /// The monadic value the `*` is written before.
    operand: Arc<ExprNode>,
    /// The span of the source the operand was parsed from, which covers parentheses around it.
    operand_src: Span,
    /// The variable the result of the operand's action is bound to.
    result_var: Arc<Var>,
}

impl DoContext {
    /// Pushes a monadic value, and returns an expression for the result of its action, which
    /// stands where the `*` and its operand are written and spans them.
    ///
    /// # Arguments
    /// * `monad_src` — the span of the source `monad` was parsed from, parentheses around it
    ///   included.
    fn push_monad(
        &mut self,
        monad: Arc<ExprNode>,
        monad_src: Span,
        operator_src: Span,
    ) -> Arc<ExprNode> {
        let var_name = FullName::local(&next_prefixed_name(
            BIND_RESULT_VAR_PREFIX,
            &mut self.counter,
        ));
        let var_var = var_var(var_name.clone());
        let var_expr = expr_var(var_name, Some(operator_src.unite(&monad_src)));
        self.monads.push(BindOperatorInfo {
            operator_src,
            operand: monad,
            operand_src: monad_src,
            result_var: var_var,
        });
        var_expr
    }

    /// Wraps `expr` in a bind of each monadic value pushed so far, the one pushed last innermost.
    ///
    /// The binds stand in place of `expr`, so every expression they build spans `expr` and the
    /// source of each operand of a `*`. A parenthesized `expr` spans the text inside its
    /// parentheses, and so do the binds.
    fn expand_binds(&mut self, mut expr: Arc<ExprNode>) -> Arc<ExprNode> {
        let expr_src = expr
            .source
            .clone()
            .expect("an expression parsed from the source has a span");
        let src = Some(
            self.monads
                .iter()
                .fold(expr_src, |src, info| src.unite(&info.operand_src)),
        );
        while !self.monads.is_empty() {
            let BindOperatorInfo {
                operator_src,
                operand: monad,
                operand_src: _,
                result_var: var,
            } = self.monads.pop().unwrap();
            expr = expr_abs(vec![var], expr, src.clone());
            let mut bind_function = FullName::from_strs(&[STD_NAME, MONAD_NAME], MONAD_BIND_NAME);
            bind_function.global_to_absolute();
            let bind_function = expr_var(bind_function, Some(operator_src));
            expr = expr_app(bind_function, vec![expr], src.clone());
            expr = expr_app(expr, vec![monad], src.clone())
                .set_app_order(AppSourceCodeOrderType::XDotF);
        }
        expr
    }
}

/// Parses `pair` with `parser`, and returns the expression together with the span of the source
/// `pair` covers.
///
/// The two spans differ for a parenthesized expression: `(e)` parses into the expression `e`, whose
/// span leaves the parentheses out. An expression built around `e` takes its span from the source,
/// which covers the parentheses.
fn parse_with_src(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    parser: impl FnOnce(Pair<Rule>, &mut ParseContext) -> Result<Arc<ExprNode>, Errors>,
) -> Result<(Arc<ExprNode>, Span), Errors> {
    let src = Span::from_pair(&ctx.source, &pair);
    Ok((parser(pair, ctx)?, src))
}

/// Joins `operands`, each with the span of its source, right associatively.
///
/// `combine(lhs, rhs, span)` builds the expression of an operand `lhs` joined with the expression
/// `rhs` the operands after it make, where `span` covers the source of all of them.
///
/// # Examples
/// Operands `a`, `b`, `c` give `combine(a, combine(b, c, b..c), a..c)`, where `x..y` is the span from
/// the source of `x` to that of `y`.
fn fold_right_with_src(
    operands: Vec<(Arc<ExprNode>, Span)>,
    combine: impl Fn(Arc<ExprNode>, Arc<ExprNode>, Span) -> Arc<ExprNode>,
) -> Arc<ExprNode> {
    let mut operands = operands.into_iter().rev();
    let (mut rhs, mut rhs_span) = operands.next().unwrap();
    for (lhs, lhs_span) in operands {
        rhs_span = lhs_span.unite(&rhs_span);
        rhs = combine(lhs, rhs, rhs_span.clone());
    }
    rhs
}

/// Saves `source` in the temporary directory under `file_name`, with a digest of the content in the
/// name, and parses it into the program of the module it declares.
///
/// The debug information of a value names the file its source is written in, so a source the
/// compiler holds as a string — the standard library it carries, or a test program — is given a file
/// of its own here.
pub fn parse_and_save_to_temporary_file(
    source: &str,
    file_name: &str,
    config: &Configuration,
) -> Result<Program, Errors> {
    let src = save_temporary_source(source, file_name)?;
    parse_source_file(src, config)
}

/// Parses the source at `file_path` into the program of the module it declares, reading the content
/// from the file, or from the buffer the diagnostics settings hold for that path.
pub fn parse_file_path(file_path: PathBuf, config: &Configuration) -> Result<Program, Errors> {
    // If the LSP completion flow has stashed a repaired live-buffer for
    // this path in the diagnostics configuration, parse that string
    // instead of reading from disk. See
    // `DiagnosticsConfig::live_source_overrides`.
    //
    // The override is keyed by canonical absolute path (the LSP
    // completion handler uses `to_absolute_path` which canonicalises),
    // but `Configuration::source_files` from `proj_file.get_files`
    // can be relative (e.g. `main.fix` joined to a relative
    // `fixproj.toml`). Canonicalise here too so the lookup matches.
    let overrides = match &config.subcommand {
        SubCommand::Diagnostics(d) => Some(&d.live_source_overrides),
        _ => None,
    };
    let override_key = to_absolute_path(&file_path).ok();
    let override_content = overrides.and_then(|m| {
        override_key
            .as_ref()
            .and_then(|p| m.get(p))
            .or_else(|| m.get(&file_path))
    });
    let source = match override_content {
        Some(content) => SourceFile::from_file_path_and_content(file_path, content.clone()),
        None => SourceFile::from_file_path(file_path),
    };
    parse_source_file(source, config)
}

/// An identifier category `validate_token_str` checks a string against.
///
/// Each category maps onto a pest grammar rule whose shape is exactly "an identifier in the
/// corresponding category" — with `!keywords` and the right uppercase or lowercase head — so a
/// string is checked against the same tokenisation rules the parser applies to source code.
#[derive(Clone, Copy)]
pub enum TokenCategory {
    /// Value names: locals, global values, lambda parameters. A lowercase letter, `@`, or a `_`
    /// not followed by a capital letter starts them.
    Name,
    /// Struct field names and union variant names: the names of `Name` that do not start with `@`.
    TypeFieldName,
    /// Names of types, type aliases, traits, trait aliases, associated types, modules and
    /// namespaces. A capital letter, optionally preceded by a `_`, starts them.
    CapitalName,
}

/// Whether `text` is, in its entirety, an identifier of `category` — the question
/// `validate_token_str` answers, for a caller that has no use for the rejection's wording.
///
/// # Examples
/// `is_token_of("Box2", TokenCategory::CapitalName)` is `true`, and so is
/// `is_token_of("@v", TokenCategory::Name)`; `is_token_of("Lib::Box2", TokenCategory::CapitalName)`
/// is `false`, since a `capital_name` carries no namespace.
pub fn is_token_of(text: &str, category: TokenCategory) -> bool {
    validate_token_str(text, category).is_ok()
}

/// One `namespace_item` of a parsed fullname, with where it is written in the text it was parsed
/// from.
pub struct NamespaceItemSpan {
    /// The name of the item.
    pub name: Name,
    /// The byte offset the item starts at.
    pub start: usize,
    /// The byte offset one past the item's last byte.
    pub end: usize,
}

/// Parses `text` as a fullname, e.g. `"Foo::Point::act_x"`, and answers with each `namespace_item`
/// in it and the byte offsets it spans in `text`. This is what locates one component of a namespace,
/// the `Point` of `Point::@x` among others, inside a larger source span.
pub fn parse_namespace_items_in_fullname(text: &str) -> Option<Vec<NamespaceItemSpan>> {
    let mut pairs = FixParser::parse(Rule::fullname, text).ok()?;
    let outer = pairs.next()?;
    if outer.as_str() != text {
        return None;
    }
    let mut result = vec![];
    for inner in outer.into_inner() {
        if inner.as_rule() == Rule::namespace_item {
            let span = inner.as_span();
            result.push(NamespaceItemSpan {
                name: inner.as_str().to_string(),
                start: span.start(),
                end: span.end(),
            });
        }
    }
    Some(result)
}

// Validate that `s` is a syntactically valid identifier in the given
// category. Returns Ok(()) if pest accepts the entire string under the
// matching rule; otherwise an error describing the rejection.
pub fn validate_token_str(s: &str, category: TokenCategory) -> Result<(), String> {
    // The `type_field_name` grammar rule's `(name_head ~ !"@")` only
    // forbids `@@`-prefixed names, not leading `@`. Field and variant
    // names cannot start with `@` in practice (the auto-generated getter
    // `@x` would collide), so reject leading `@` here explicitly.
    if matches!(category, TokenCategory::TypeFieldName) && s.starts_with('@') {
        return Err(format!(
            "`{}` is not a valid field or variant name (leading `@` is reserved)",
            s
        ));
    }
    let rule = match category {
        TokenCategory::Name => Rule::name,
        TokenCategory::TypeFieldName => Rule::type_field_name,
        TokenCategory::CapitalName => Rule::capital_name,
    };
    // Why we append a trailing ` `:
    //   The grammar's `keywords` rule requires `keyword ~ sep+`, so a
    //   bare keyword like `"let"` is *not* matched by `keywords` and hence
    //   `!keywords` in the `name` rule incorrectly admits it. By appending
    //   a separator, the keyword check fires exactly as it would in source
    //   code, and the rule then rejects keywords as expected.
    let probe = format!("{} ", s);
    match FixParser::parse(rule, &probe) {
        Ok(mut pairs) => {
            let pair = pairs
                .next()
                .ok_or_else(|| "empty parse result".to_string())?;
            if pair.as_str() != s {
                return Err(format!("`{}` is not a valid identifier in this context", s));
            }
            Ok(())
        }
        Err(_) => Err(format!("`{}` is not a valid identifier in this context", s)),
    }
}

/// Run only the syntactic checks against `source`: the pest-level parse against the grammar, and
/// the rejection of the values, fields and variants named with `_` and a capital letter that follows
/// it. Returns `Ok` if both accept `source`, regardless of any later `Program`-build validation,
/// and the error text otherwise. Test-only — for acceptance / rejection assertions that should not
/// depend on later semantic checks.
#[cfg(test)]
pub fn check_grammar_accepts(source: &str) -> Result<(), String> {
    let file = FixParser::parse(Rule::file, source).map_err(|e| e.to_string())?;
    let source_file = SourceFile::from_file_path_and_content(
        PathBuf::from("grammar_check.fix"),
        source.to_string(),
    );
    reject_underscore_capital_value_names(file, &source_file).map_err(|errs| errs.to_string())
}

/// What kind of token the parser was looking for when it failed.
/// Drives the splice decision in the LSP completion repair loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairHintKind {
    /// Pest's expected set includes a `;` (or `in`-of-let, which the
    /// repair fills with `;` since that satisfies `in_of_let`).
    Semicolon,
    /// Pest expected an expression-like construct — somewhere a
    /// hole `?` belongs.
    Expression,
    /// The expected set matches none of the repairs, so the repair loop stops here.
    Unknown,
}

/// One iteration's worth of advice for the completion repair loop:
/// where to splice a character in, and what kind of character would
/// satisfy the parser at that point.
pub struct RepairHint {
    /// Byte offset (into the source string) where the insertion goes.
    pub insert_at: usize,
    /// What kind of token would satisfy the parser at `insert_at`.
    pub kind: RepairHintKind,
}

/// Probe-parse `source` as a full Fix file. On parse failure return a
/// `RepairHint` derived from the pest error so the caller can splice
/// in a character and try again.
pub fn probe_parse_for_completion_repair(source: &str) -> Result<(), RepairHint> {
    match FixParser::parse(Rule::file, source) {
        Ok(_) => Ok(()),
        Err(e) => Err(repair_hint_from_pest_error(&e)),
    }
}

/// The byte offset the pest parse error `e` is reported at: its position, or the start of its span.
pub fn error_offset(e: &PestError<Rule>) -> usize {
    match e.location {
        InputLocation::Pos(pos) => pos,
        InputLocation::Span((start, _)) => start,
    }
}

/// Build a `RepairHint` from a pest parse error: pull out the failure
/// location and classify the expected-rule set.
fn repair_hint_from_pest_error(e: &PestError<Rule>) -> RepairHint {
    let insert_at = error_offset(e);
    let positives: &[Rule] = match &e.variant {
        ErrorVariant::ParsingError { positives, .. } => positives.as_slice(),
        ErrorVariant::CustomError { .. } => &[],
    };
    let kind = classify_repair_hint(positives);
    RepairHint { insert_at, kind }
}

/// Map pest's expected-rule set to a `RepairHintKind`: `Semicolon`
/// when a `;` would satisfy the grammar, `Expression` when an
/// expression is wanted, otherwise `Unknown`.
fn classify_repair_hint(positives: &[Rule]) -> RepairHintKind {
    // `Rule::semicolon` is the "literal `;`" rule; `Rule::in_of_let`
    // accepts either `in` or `;`, so an inserted `;` satisfies it too.
    let wants_semicolon = positives
        .iter()
        .any(|r| matches!(r, Rule::semicolon | Rule::in_of_let));
    if wants_semicolon {
        return RepairHintKind::Semicolon;
    }
    // Any rule whose right-hand side opens with an expression position.
    // Listing the entry-points the pest grammar actually surfaces in
    // its `positives` set when an expression is missing — keep this in
    // sync with `grammer.pest`.
    let wants_expr = positives.iter().any(|r| {
        matches!(
            r,
            Rule::expr
                | Rule::expr_or_hole
                | Rule::expr_nlr
                | Rule::expr_app
                | Rule::expr_index
                | Rule::expr_dot_seq
                | Rule::expr_bind
                | Rule::expr_composition
                | Rule::expr_unary
                | Rule::expr_mul
                | Rule::expr_plus
                | Rule::expr_cmp
                | Rule::expr_and
                | Rule::expr_or
                | Rule::expr_rtl_app
                | Rule::expr_type_annotation
                | Rule::expr_and_then_sequence
                | Rule::expr_lit
                | Rule::expr_var
                | Rule::expr_hole
                | Rule::expr_let
                | Rule::expr_eval
                | Rule::expr_if
                | Rule::expr_match
                | Rule::expr_do
                | Rule::expr_lam
                | Rule::expr_tuple
                | Rule::expr_make_struct
        )
    });
    if wants_expr {
        return RepairHintKind::Expression;
    }
    RepairHintKind::Unknown
}

/// Parses `source` into the program of the one module it declares, with every span pointing into
/// `source`.
pub fn parse_source_file(source: SourceFile, config: &Configuration) -> Result<Program, Errors> {
    parse_renamed_source_file(source, None, config)
}

/// Parses `source` as `parse_source_file` does, compiling the module `renaming` names under the name
/// it gives.
pub fn parse_renamed_source_file(
    source: SourceFile,
    renaming: Option<ModuleRenaming>,
    config: &Configuration,
) -> Result<Program, Errors> {
    let source_code = source.string()?;
    let file = parse_as_rule(Rule::file, &source, &source_code)?;
    parse_file(file, source, renaming, config)
}

/// The pairs `rule` parses the whole of `source_code`, the content of `source`, into. An error is
/// the parse error, or one for each name the grammar reads and the language rejects.
fn parse_as_rule<'a>(
    rule: Rule,
    source: &SourceFile,
    source_code: &'a str,
) -> Result<Pairs<'a, Rule>, Errors> {
    let pairs = match FixParser::parse(rule, source_code) {
        Ok(res) => res,
        Err(e) => {
            let if_starts = ifs_that_may_be_missing_else(rule, &e, source_code);
            let mut err = message_parse_error(e, source, source_code);
            for start in if_starts {
                err.add_src(
                    "This `if` may be missing its `else`.".to_string(),
                    Span {
                        input: source.clone(),
                        start,
                        end: start + "if".len(),
                    },
                );
            }
            return Err(Errors::from_err(err));
        }
    };
    reject_underscore_capital_value_names(pairs.clone(), source)?;
    Ok(pairs)
}

/// The module of an input of `fix repl` that its text does not declare: its name, and the import
/// statements typed before the input.
pub struct ReplModule {
    /// The name the module is compiled under.
    pub name: Name,
    /// The import statements it holds, each with the module as its importer.
    pub imports: Vec<ImportStatement>,
}

/// Parses the whole of `source` as one expression, and answers with the expression and with the
/// program of `module` that it is compiled in, which defines nothing yet. Each `*` in the expression
/// is bound within it.
pub fn parse_repl_expression(
    source: SourceFile,
    module: ReplModule,
    config: &Configuration,
) -> Result<(Program, Arc<ExprNode>), Errors> {
    let source_code = source.string()?;
    let mut pairs = parse_as_rule(Rule::repl_expression, &source, &source_code)?;
    let input = pairs.next().unwrap();
    let mut ctx = ParseContext::of_repl_module(&source, &module, config);
    let expr = parse_expr(input.into_inner().next().unwrap(), &mut ctx)?;
    let expr = ctx.do_context.expand_binds(expr);
    let program = parse_repl_items(None, module, &mut ctx)?;
    Ok((program, expr))
}

/// Parses the whole of `source` as definitions, and answers with the program of `module` holding
/// them.
pub fn parse_repl_definition(
    source: SourceFile,
    module: ReplModule,
    config: &Configuration,
) -> Result<Program, Errors> {
    let source_code = source.string()?;
    let mut pairs = parse_as_rule(Rule::repl_definition, &source, &source_code)?;
    let mut ctx = ParseContext::of_repl_module(&source, &module, config);
    parse_repl_items(pairs.next(), module, &mut ctx)
}

/// Parses the whole of `source` as one import statement, and answers with the program of `module`
/// holding it beside the import statements `module` names, and with the statement.
pub fn parse_repl_import(
    source: SourceFile,
    mut module: ReplModule,
    config: &Configuration,
) -> Result<(Program, ImportStatement), Errors> {
    let source_code = source.string()?;
    let mut pairs = parse_as_rule(Rule::repl_import, &source, &source_code)?;
    let input = pairs.next().unwrap();
    let mut ctx = ParseContext::of_repl_module(&source, &module, config);
    let statement = parse_import_statement(input.into_inner().next().unwrap(), &mut ctx);
    module.imports.push(statement.clone());
    let program = parse_repl_items(None, module, &mut ctx)?;
    Ok((program, statement))
}

/// The program of `module`, holding the definitions of `input`, the pair an input of `fix repl` was
/// parsed into, if one is given. The module is declared at the beginning of the source.
fn parse_repl_items(
    input: Option<Pair<Rule>>,
    module: ReplModule,
    ctx: &mut ParseContext,
) -> Result<Program, Errors> {
    let declared_at = Span {
        input: ctx.source.clone(),
        start: 0,
        end: 0,
    };
    let items = input
        .into_iter()
        .flat_map(|input| input.into_inner())
        .filter(|pair| pair.as_rule() != Rule::EOI);
    parse_module_items(
        items,
        ModuleInfo::new(module.name, declared_at),
        module.imports,
        ctx,
    )
}

/// The byte offsets in `source_code` of the `if`s that may be missing their `else` and so have caused
/// the parse error `e` of parsing it as `rule`, in ascending order.
///
/// Such an `if` is in the bound expression of a `let`, or in the expression of an `eval`, in the form
/// `if c { a }; b`:
///
/// ```text
/// let x = if n > 0 { 1 };
/// x + 2
/// )
/// ```
///
/// The `;` after `{ 1 }` makes `x + 2`, the rest of the block, the else branch of the `if`. The
/// bound expression then runs up to the `)` that closes the block, and `e` says that the `;` of the
/// `let` is missing there.
///
/// The same parse error arises when the `if` is written in that form on purpose and the `;` after `b`
/// is missing, which only the layout tells apart, so the `if` is a guess to report beside `e`.
///
/// To find that `if`, this puts a `;` where `e` expected one and parses `source_code` again. It does
/// this again at each such error that follows, until the whole text parses: one token can close
/// several `let`s and `eval`s left without their `;`, and the text after `e` can hold more of them.
/// When the text holds a parse error of another kind, no `if` is reported. Each `;` put in at the
/// position of `e` ends a construct that reads a `;`, and leaves a hole after it. A `let` or an
/// `eval` has an `if` to report: of the expressions on the right end of the
/// expression the `;` ends, the first that reads a `;`. An `if` whose else branch follows `else`
/// reads none. When that first expression is a `let` or an `eval`, either of the two `;` could be the
/// one meant for the outer `let` or `eval`, and the outer one has no `if` to report.
fn ifs_that_may_be_missing_else(rule: Rule, e: &PestError<Rule>, source_code: &str) -> Vec<usize> {
    // The text put in. The spaces keep its `;` from joining a `;` beside it into a `;;`.
    const INSERTED: &str = " ; ";
    let Some(error_at) = semicolon_expected_before_a_closing_token(e, source_code) else {
        return vec![];
    };
    // Each `;` put in ends a construct that reads a `;`: a binding of a `let`, an `eval`, an `if` in
    // the form `if c { a }; b`, a declaration of the module or a member of a trait or an impl. Each of
    // them starts at a different byte of `source_code`, so there are no more of them than bytes.
    let max_insertions = source_code.len();
    let mut patched = source_code.to_string();
    // The byte offsets in `patched` of the `;`s put in at `error_at`, in ascending order.
    let mut semicolons_at_the_error = vec![];
    let mut insertion_count = 0;
    let mut last_inserted_at = None;
    let mut error = e.clone();
    let file = loop {
        let Some(at) = semicolon_expected_before_a_closing_token(&error, &patched) else {
            return vec![];
        };
        assert!(
            insertion_count < max_insertions,
            "{} `;`s are put in a text of {} bytes",
            insertion_count + 1,
            max_insertions
        );
        // The text before `at` is as it was in the parse that failed there, so the parse that fails
        // next reaches past the text put in last.
        assert!(
            last_inserted_at.map_or(true, |last| last < at),
            "a `;` is expected at {} before the text put in at {:?}",
            at,
            last_inserted_at
        );
        last_inserted_at = Some(at);
        // Every `;` put in before is before `at`, and each moved the text after it by the length of
        // the text put in.
        let original_at = at - INSERTED.len() * insertion_count;
        if original_at == error_at {
            semicolons_at_the_error.push(at + INSERTED.find(';').unwrap());
        }
        patched.insert_str(at, INSERTED);
        insertion_count += 1;
        match FixParser::parse(rule, &patched) {
            Ok(file) => break file,
            Err(e) => error = e,
        }
    };
    let lets_and_evals: Vec<Pair<Rule>> = file
        .flatten()
        .filter(|pair| matches!(pair.as_rule(), Rule::expr_let | Rule::expr_eval))
        .collect();
    let mut if_starts: Vec<usize> = semicolons_at_the_error
        .iter()
        .filter_map(|&semicolon| {
            let ended = lets_and_evals
                .iter()
                .find_map(|pair| expression_ended_at(pair.clone(), semicolon))?;
            let expr_if = first_expression_reading_a_semicolon_at_the_end(ended)?;
            (expr_if.as_rule() == Rule::expr_if).then(|| expr_if.as_span().start())
        })
        .collect();
    // The `if`s are inside expressions that end at `error_at`, before every `;` put in, so
    // their offsets in `patched` are those in `source_code`.
    assert!(
        if_starts.iter().all(|&start| start < error_at),
        "an `if` at {:?} is past the parse error at {}",
        if_starts,
        error_at
    );
    if_starts.sort();
    if_starts
}

/// The byte offset in `source_code` at which the parse error `e` expected a `;`, when the token
/// there ends the block: a `)`, a `}`, a `]` or a `,`. `None` says `e` is some other error.
fn semicolon_expected_before_a_closing_token(
    e: &PestError<Rule>,
    source_code: &str,
) -> Option<usize> {
    let RepairHint {
        insert_at: at,
        kind,
    } = repair_hint_from_pest_error(e);
    if kind != RepairHintKind::Semicolon {
        return None;
    }
    // The rest of the block runs into the else branch only up to the token that closes the block.
    matches!(
        source_code[at..].chars().next(),
        Some(')' | '}' | ']' | ',')
    )
    .then_some(at)
}

/// Whether the `expr_if` pair `expr_if` is written in the form `if c { a }; b`, with a `;` between
/// its then branch and its else branch.
fn reads_a_semicolon_before_its_else_branch(expr_if: &Pair<Rule>) -> bool {
    expr_if.clone().into_inner().any(|pair| {
        pair.as_rule() == Rule::else_of_if_with_space
            && pair.into_inner().any(|p| p.as_rule() == Rule::semicolon)
    })
}

/// The expression that the `in` or `;` at the byte offset `at` ends in `let_or_eval`, an `expr_let` or
/// `expr_eval` pair: the bound expression of a binding of the `let`, or the expression of the `eval`.
/// `None` says that `let_or_eval` has no `in` or `;` there.
fn expression_ended_at(let_or_eval: Pair<Rule>, at: usize) -> Option<Pair<Rule>> {
    let mut previous = None;
    for pair in let_or_eval.into_inner() {
        if matches!(pair.as_rule(), Rule::in_of_let | Rule::semicolon)
            && pair.as_span().start() == at
        {
            return previous;
        }
        previous = Some(pair);
    }
    None
}

/// Of the expressions on the right end of `expr` — `expr` itself, its last part when `expr` ends with
/// that part, and so on down — the first that reads a `;` followed by an expression open to its
/// right: an `if` in the form `if c { a }; b`, a `let` or an `eval`. `None` says that none does.
fn first_expression_reading_a_semicolon_at_the_end(mut expr: Pair<Rule>) -> Option<Pair<Rule>> {
    loop {
        match expr.as_rule() {
            Rule::expr_let | Rule::expr_eval => return Some(expr),
            Rule::expr_if => {
                if reads_a_semicolon_before_its_else_branch(&expr) {
                    return Some(expr);
                }
            }
            _ => {}
        }
        let last = expr.clone().into_inner().last()?;
        if last.as_span().end() != expr.as_span().end() {
            return None;
        }
        expr = last;
    }
}

/// Reports every value, field and variant of the parsed `file` named with `_` followed by a capital
/// letter, which is the head of the name of a type, a trait, a namespace or a module. `source` is the
/// source `file` was parsed from.
fn reject_underscore_capital_value_names(
    file: Pairs<Rule>,
    source: &SourceFile,
) -> Result<(), Errors> {
    let mut errors = Errors::empty();
    for pair in file.flatten() {
        if pair.as_rule() != Rule::underscore_capital_value_name {
            continue;
        }
        let name = pair.as_str();
        errors.append(Errors::from_msg_srcs(
            format!(
                "A value, a field or a variant cannot be named `{}`: `_` followed by a capital letter starts the name of a type, a trait, a namespace or a module.\n\
                 HINT: write a lowercase letter or another `_` after the leading `_`, as in `_{}`.",
                name, name
            ),
            &[&Some(Span::from_pair(source, &pair))],
        ));
    }
    errors.to_result()
}

/// The program the parsed file `file` declares, which is the one module it is made of. `src` is the
/// source it was parsed from, which its spans point into, and `renaming` renames its module.
fn parse_file(
    mut file: Pairs<Rule>,
    src: SourceFile,
    renaming: Option<ModuleRenaming>,
    config: &Configuration,
) -> Result<Program, Errors> {
    let pair = file.next().unwrap();
    match pair.as_rule() {
        Rule::module => return parse_module(pair, src, renaming, config),
        _ => unreachable!(),
    }
}

/// The import statements written in `src`, read from those statements alone so that the rest of the
/// source is left unparsed. Their spans point into `file_path`.
pub fn parse_str_import_statements(
    file_path: PathBuf,
    src: &str,
) -> Result<Vec<ImportStatement>, Errors> {
    parse_source_as_rule(
        SourceFile::from_file_path_and_content(file_path, src.to_string()),
        Rule::file_only_import_statements,
        parse_import_statements,
    )
}

/// The byte ranges of the comments of `source`, in order, as the parser reads the source: a string
/// or a character literal holds no comment, and the range of a `//` comment ends before the line
/// break that ends it.
///
/// # Examples
/// `comment_ranges("x = \"//\"; // a\n/* b */")` is `[10..14, 15..22]`.
pub fn comment_ranges(source: &str) -> Vec<Range<usize>> {
    let pairs = FixParser::parse(Rule::source_comments, source)
        .expect("the scan of the comments accepts every source");
    pairs
        .flatten()
        .filter(|pair| {
            matches!(
                pair.as_rule(),
                Rule::source_line_comment | Rule::source_block_comment
            )
        })
        .map(|pair| pair.as_span().start()..pair.as_span().end())
        .collect()
}

/// The module `src` declares, read from its `module` declaration alone so that the rest of the
/// source is left unparsed. Its span points into `file_path`.
pub fn parse_str_module_defn(file_path: PathBuf, src: &str) -> Result<ModuleInfo, Errors> {
    parse_source_module_defn(SourceFile::from_file_path_and_content(
        file_path,
        src.to_string(),
    ))
}

/// The module `source` declares, read from the `module` declaration it begins with so that the rest
/// of it is left unparsed. An error says that it does not begin with one.
pub fn parse_source_module_defn(source: SourceFile) -> Result<ModuleInfo, Errors> {
    parse_source_as_rule(source, Rule::file_only_module_defn, |rule, ctx| {
        let rule = rule.into_inner().next().unwrap();
        Ok(parse_module_defn(rule, ctx))
    })
}

/// The byte offset of `text` at which the code after the import statements it begins with starts,
/// past the spaces and comments that follow them, or `None` where `text` begins with no import
/// statement. The offset is the length of `text` where nothing follows them.
///
/// # Examples
/// `start_of_code_after_import_statements("import A;\nimport B;\nfoo()")` is `Some(20)`, and
/// `start_of_code_after_import_statements("foo()")` is `None`.
pub fn start_of_code_after_import_statements(text: &str) -> Option<usize> {
    let mut file = FixParser::parse(Rule::file_leading_import_statements, text)
        .expect("any text begins with zero or more import statements");
    let mut has_import = false;
    for pair in file.next().unwrap().into_inner() {
        match pair.as_rule() {
            Rule::import_statement => has_import = true,
            Rule::code_after_import_statements => {
                return has_import.then(|| pair.as_span().start());
            }
            // A line comment that ends the text ends at `EOI`, which stands before the code after it.
            Rule::EOI => {}
            rule => unreachable!(
                "the leading import statements of a text hold no rule `{:?}`",
                rule
            ),
        }
    }
    unreachable!("the code after the import statements of a text is matched, if empty")
}

/// Parses the whole of `source` as `rule` and reads the result with `parser`, whose spans point
/// into `source`.
fn parse_source_as_rule<T>(
    source: SourceFile,
    rule: Rule,
    parser: impl Fn(Pair<Rule>, &mut ParseContext) -> Result<T, Errors>,
) -> Result<T, Errors> {
    let src = source.string()?;
    let mut file = match FixParser::parse(rule, &src) {
        Ok(res) => res,
        Err(e) => {
            return Err(Errors::from_msg(format!(
                "Failed to parse string as rule {:?}: {}",
                rule, e
            )));
        }
    };
    let config = Configuration::diagnostics_mode(DiagnosticsConfig::default())?; // Use any Configuration
    let mut ctx = ParseContext::from_source(source, &config, None);
    parser(file.next().unwrap(), &mut ctx)
}

/// The program of the one module `pair` declares: its declaration, its import statements, and
/// everything defined in it. `src` is the source it was parsed from, which its spans point into,
/// and `renaming` renames the module.
fn parse_module(
    pair: Pair<Rule>,
    src: SourceFile,
    renaming: Option<ModuleRenaming>,
    config: &Configuration,
) -> Result<Program, Errors> {
    assert_eq!(pair.as_rule(), Rule::module);
    let mut ctx = ParseContext::from_source(src, config, renaming);

    let mut pairs = pair.into_inner();
    let mod_info = parse_module_defn(pairs.next().unwrap(), &mut ctx);
    ctx.enter_module(&mod_info.name);
    parse_module_items(pairs, mod_info, vec![], &mut ctx)
}

/// The program of the module `mod_info`, holding `import_statements`, the import statements and the
/// definitions `pairs` hold, and what `ctx` gathered from parsing the module.
fn parse_module_items<'a>(
    pairs: impl Iterator<Item = Pair<'a, Rule>>,
    mod_info: ModuleInfo,
    mut import_statements: Vec<ImportStatement>,
    ctx: &mut ParseContext,
) -> Result<Program, Errors> {
    let mut errors = Errors::empty();

    let mut fix_mod = Program::single_module(mod_info);

    let mut items = ModuleItems::default();

    for pair in pairs {
        match pair.as_rule() {
            Rule::global_defns => errors.eat_err(parse_global_defns(pair, ctx, &mut items)),
            Rule::import_statement => {
                import_statements.push(parse_import_statement(pair, ctx));
            }
            _ => unreachable!(),
        }
    }

    errors.eat_err(fix_mod.add_global_values(items.global_value_defns, items.global_value_decls));
    fix_mod.add_type_defns(items.type_defns);
    errors.eat_err(fix_mod.add_traits(items.trait_defns, items.trait_impls, items.trait_aliases));
    errors.eat_err(fix_mod.add_import_statements(import_statements));
    fix_mod.used_tuple_sizes.append(&mut ctx.tuple_sizes);
    fix_mod.export_statements = items.export_statements;
    fix_mod.deprecation_statements = items.deprecation_statements;
    fix_mod.test_statements = items.test_statements;

    fix_mod.inject_abs_path_implicit_imports(&ctx.module_name, take(&mut ctx.abs_path_uses));

    for span in take(&mut ctx.misplaced_type_wildcards) {
        errors.append(Errors::from_msg_srcs(
            "A type wildcard `_` stands for a type to be inferred, and is written only in the type annotation of an expression or a pattern.\n\
             HINT: To leave a type unnamed in a signature or an `impl`, write a type variable such as `a`; in a type definition, also declare it as a parameter, as in `type S a = ...`."
                .to_string(),
            &[&Some(span)],
        ));
    }

    errors.to_result().map(|_| fix_mod)
}

/// The items the top level of a module and the namespaces in it hold, in the order the parser
/// reads them.
#[derive(Default)]
struct ModuleItems {
    /// The type signatures of global values, as in `x : I64;`.
    global_value_decls: Vec<GlobalValueDecl>,
    /// The definitions of global values, as in `x = 1;`, including those written with their type
    /// signatures, as in `x : I64 = 1;`.
    global_value_defns: Vec<GlobalValueDefn>,
    /// The definitions of structs, unions and type aliases.
    type_defns: Vec<TypeDefn>,
    /// The trait definitions, as in `trait a : ToFoo { ... }`.
    trait_defns: Vec<TraitDefn>,
    /// The trait aliases, as in `trait Foo = Bar + Baz;`.
    trait_aliases: Vec<TraitAlias>,
    /// The trait implementations, as in `impl I64 : ToFoo { ... }`.
    trait_impls: Vec<TraitImpl>,
    /// The `FFI_EXPORT[...]` pragmas.
    export_statements: Vec<ExportStatement>,
    /// The `DEPRECATED[...]` pragmas, including those written in trait bodies.
    deprecation_statements: Vec<DeprecationStatement>,
    /// The `TEST[...]` pragmas.
    test_statements: Vec<TestStatement>,
}

/// Parse one `global_defns` node and add the items it holds to `items`.
fn parse_global_defns(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    items: &mut ModuleItems,
) -> Result<(), Errors> {
    assert_eq!(pair.as_rule(), Rule::global_defns);
    let mut errors = Errors::empty();

    let pairs = pair.into_inner();
    for pair in pairs {
        match pair.as_rule() {
            Rule::global_defns_in_namespace => {
                errors.eat_err(parse_global_defns_in_namespace(pair, ctx, items));
            }
            Rule::type_defn => {
                errors.eat_err_or(parse_type_defn(pair, ctx), |td| items.type_defns.push(td));
            }
            Rule::global_name_type_sign => {
                errors.eat_err_or(parse_global_value_decl(pair, ctx), |(gvt, gvd)| {
                    items.global_value_decls.push(gvt);
                    if let Some(gvd) = gvd {
                        items.global_value_defns.push(gvd)
                    }
                });
            }
            Rule::global_name_defn => {
                errors.eat_err_or(parse_global_name_defn(pair, ctx), |gvd| {
                    items.global_value_defns.push(gvd)
                });
            }
            Rule::trait_defn => {
                errors.eat_err_or(
                    parse_trait_defn(pair, ctx, &mut items.deprecation_statements),
                    |trait_defn| items.trait_defns.push(trait_defn),
                );
            }
            Rule::trait_alias_defn => {
                items.trait_aliases.push(parse_trait_alias(pair, ctx));
            }
            Rule::trait_impl => {
                errors.eat_err_or(parse_trait_impl(pair, ctx), |trait_impl| {
                    items.trait_impls.push(trait_impl)
                });
            }
            Rule::export_statement => {
                items
                    .export_statements
                    .push(parse_export_statement(pair, ctx));
            }
            Rule::deprecated_statement => {
                errors.eat_err_or(parse_deprecated_statement(pair, ctx), |stmt| {
                    items.deprecation_statements.push(stmt);
                });
            }
            Rule::test_statement => {
                errors.eat_err_or(parse_test_statement(pair, ctx), |stmt| {
                    items.test_statements.push(stmt);
                });
            }
            _ => unreachable!(),
        }
    }
    errors.to_result()
}

/// Parse a `namespace Foo { ... }` block by extending `ctx.namespace` with
/// the declared namespace name and recursing into the contained `global_defns`.
fn parse_global_defns_in_namespace(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    items: &mut ModuleItems,
) -> Result<(), Errors> {
    assert_eq!(pair.as_rule(), Rule::global_defns_in_namespace);
    let src = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let namespace = parse_namespace(pairs.next().unwrap(), ctx);
    // Do not allow period in namepsace: it is allowed only in module name.
    if namespace.names.iter().any(|s| s.contains(MODULE_SEPARATOR)) {
        let src = src.to_head_character();
        return Err(Errors::from_msg_srcs(
            "Using \".\"  in namespace is not allowed; it is only allowed in module name."
                .to_string(),
            &[&Some(src)],
        ));
    }
    let outer_namespace = ctx.namespace.clone();
    ctx.namespace = ctx.namespace.append(namespace);
    for pair in pairs {
        parse_global_defns(pair, ctx, items)?;
    }
    ctx.namespace = outer_namespace;
    Ok(())
}

fn parse_trait_alias(pair: Pair<Rule>, ctx: &mut ParseContext) -> TraitAlias {
    assert_eq!(pair.as_rule(), Rule::trait_alias_defn);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    assert_eq!(pairs.peek().unwrap().as_rule(), Rule::trait_name);
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let id = TraitId::from_fullname(FullName::new(
        &ctx.namespace,
        &name_pair.as_str().to_string(),
    ));
    let mut values = vec![];
    for pair in pairs {
        if pair.as_rule() != Rule::trait_fullname {
            break;
        }
        let span = Span::from_pair(&ctx.source, &pair);
        values.push((parse_trait_fullname(pair, ctx), span));
    }
    TraitAlias {
        id,
        value: values,
        source: Some(span),
        name_src: Some(name_span),
        kind: kind_star(), // Will be set to a correct value in TraitEnv::set_kinds.
    }
}

/// Parse a `trait <ctx> => <var> : Name { ... }` declaration, including its
/// member value/type signatures and any `DEPRECATED[...]` pragmas appearing
/// inside the trait body.
fn parse_trait_defn(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    deprecation_statements: &mut Vec<DeprecationStatement>,
) -> Result<TraitDefn, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_defn);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let kinds = if pairs.peek().unwrap().as_rule() == Rule::constraints {
        let pair = pairs.next().unwrap();
        let (preds, eqs, kinds) = parse_constraints(pair, ctx)?;
        if !preds.is_empty() || !eqs.is_empty() {
            return Err(Errors::from_msg_srcs(
                "In the constraint of trait definition, only kind signature is allowed. Fix does not support \"super-traits\".".to_string(),
                &[one_constraint_src(&preds, &eqs)],
            ));
        }
        kinds
    } else {
        vec![]
    };
    let trait_tyvar = pairs.next().unwrap().as_str().to_string();
    let impl_type = type_tyvar_star(&trait_tyvar);
    assert_eq!(pairs.peek().unwrap().as_rule(), Rule::trait_name);
    let trait_name_pair = pairs.next().unwrap();
    let trait_name_span = Span::from_pair(&ctx.source, &trait_name_pair);
    let trait_name = trait_name_pair.as_str().to_string();
    // Push the trait name onto `ctx.namespace` for the duration of the body
    // so that pragmas like `DEPRECATED[member, ...]` resolve their relative
    // path against `<ctx.namespace>::<trait>`.
    let outer_namespace = ctx.namespace.clone();
    ctx.namespace = ctx
        .namespace
        .append(NameSpace::new(vec![trait_name.clone()]));
    let mut methods: Vec<TraitMember> = vec![];
    let mut assoc_types: Map<Name, AssocTypeDefn> = Map::default();
    let mut body_errors = Errors::empty();
    for pair in pairs {
        match parse_trait_member_defn(pair, &impl_type, ctx, deprecation_statements) {
            Ok(None) => {} // Already pushed (deprecated_statement).
            Ok(Some(Either::Left(method_info))) => {
                if methods.iter().any(|mi| mi.name == method_info.name) {
                    body_errors.append(Errors::from_msg_srcs(
                        format!("Duplicate definitions of member `{}`.", method_info.name),
                        &[&Some(span.clone())],
                    ));
                } else {
                    methods.push(method_info);
                }
            }
            Ok(Some(Either::Right(assoc_type))) => {
                if assoc_types.contains_key(&assoc_type.name.to_string()) {
                    body_errors.append(Errors::from_msg_srcs(
                        format!(
                            "Duplicate definitions of associated type `{}`.",
                            assoc_type.name.to_string()
                        ),
                        &[&Some(span.clone())],
                    ));
                } else {
                    assoc_types.insert(assoc_type.name.to_string(), assoc_type);
                }
            }
            Err(errs) => body_errors.append(errs),
        }
    }
    ctx.namespace = outer_namespace;
    body_errors.to_result()?;
    Ok(TraitDefn {
        trait_: TraitId::from_fullname(FullName::new(&ctx.namespace, &trait_name)),
        type_var: make_tyvar(&trait_tyvar, &kind_star()),
        members: methods,
        assoc_types,
        kind_signs: kinds,
        source: Some(span),
        name_src: Some(trait_name_span),
        document: None,
    })
}

/// Parse one item appearing inside a trait body. Returns `Ok(Some(..))` for
/// a value or associated-type member; returns `Ok(None)` when the item was a
/// `DEPRECATED[...]` pragma, which is pushed into `deprecation_statements`
/// rather than yielded as a member.
fn parse_trait_member_defn(
    pair: Pair<Rule>,
    impl_type: &Arc<TypeNode>,
    ctx: &mut ParseContext,
    deprecation_statements: &mut Vec<DeprecationStatement>,
) -> Result<Option<Either<TraitMember, AssocTypeDefn>>, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_defn);
    let pair = pair.into_inner().next().unwrap();
    Ok(match pair.as_rule() {
        Rule::trait_member_value_defn => {
            Some(Either::Left(parse_trait_member_value_defn(pair, ctx)?))
        }
        Rule::trait_member_type_defn => Some(Either::Right(parse_trait_member_type_defn(
            pair, impl_type, ctx,
        )?)),
        Rule::deprecated_statement => {
            deprecation_statements.push(parse_deprecated_statement(pair, ctx)?);
            None
        }
        _ => unreachable!(),
    })
}

fn parse_trait_member_value_defn(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<TraitMember, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_value_defn);
    let _span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let method_name_pair = pairs.next().unwrap();
    let method_name_span = Span::from_pair(&ctx.source, &method_name_pair);
    let method_name = method_name_pair.as_str().to_string();
    let qual_type = parse_type_qualified(pairs.next().unwrap(), ctx)?;
    Ok(TraitMember {
        name: method_name,
        qual_ty: qual_type,
        syn_qual_ty: None,
        decl_src: Some(method_name_span),
        document: None,    // Document can be obtained from `source`
        deprecation: None, // Set later in elaboration if a `DEPRECATED[...]` pragma matches.
    })
}

fn parse_trait_member_type_defn(
    pair: Pair<Rule>,
    impl_type: &Arc<TypeNode>,
    ctx: &mut ParseContext,
) -> Result<AssocTypeDefn, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_type_defn);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let kind_signs = if pairs.peek().unwrap().as_rule() == Rule::constraints {
        let (preds, eqs, kind_signs) = parse_constraints(pairs.next().unwrap(), ctx)?;
        if !preds.is_empty() || !eqs.is_empty() {
            return Err(Errors::from_msg_srcs(
                "In the constraint of associated type definition, only kind signature is allowed."
                    .to_string(),
                &[one_constraint_src(&preds, &eqs)],
            ));
        }
        kind_signs
    } else {
        vec![]
    };
    let assoc_type_defn = parse_type(pairs.next().unwrap(), ctx);
    // Validate form of `assoc_type_defn`
    let head = assoc_type_defn.validate_as_associated_type_impl_defn(
        impl_type,
        &Some(span.clone()),
        false,
    )?;
    let (assoc_type_name, assoc_type_name_src, assoc_type_params) =
        (head.name, head.name_src, head.params);
    let kind_applied = if let Some(pair) = pairs.next() {
        if pair.as_rule() == Rule::kind {
            parse_kind(pair, ctx)
        } else {
            kind_star()
        }
    } else {
        kind_star()
    };
    Ok(AssocTypeDefn {
        name: assoc_type_name,
        kind_applied,
        src: Some(span),
        name_src: assoc_type_name_src,
        params: assoc_type_params,
        kind_signs,
    })
}

fn parse_trait_impl(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<TraitImpl, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_impl);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let qual_pred = parse_predicate_qualified(pairs.next().unwrap(), ctx)?;
    let impl_type = qual_pred.predicate.ty.clone();
    let mut value_impls: Map<Name, Arc<ExprNode>> = Map::default();
    let mut value_lhs_srcs: Map<Name, Vec<Span>> = Map::default();
    let mut value_type_sigs: Map<Name, QualType> = Map::default();
    let mut assoc_types: Map<Name, AssocTypeImpl> = Map::default();
    for pair in pairs {
        match parse_trait_member_impl(pair, &impl_type, ctx)? {
            TraitMemberImpl::Value {
                name,
                expr,
                name_span,
            } => {
                if value_impls.contains_key(&name) {
                    return Err(Errors::from_msg_srcs(
                        format!("Duplicate implementation of member `{}`.", name),
                        &[&Some(span)],
                    ));
                }
                value_lhs_srcs
                    .entry(name.clone())
                    .or_default()
                    .push(name_span);
                value_impls.insert(name, expr);
            }
            TraitMemberImpl::TypeSig {
                name,
                type_sign,
                opt_expr,
                name_span,
            } => {
                if value_type_sigs.contains_key(&name) {
                    return Err(Errors::from_msg_srcs(
                        format!("Duplicate the type signature of member `{}`.", name),
                        &[&Some(span)],
                    ));
                }
                value_lhs_srcs
                    .entry(name.clone())
                    .or_default()
                    .push(name_span);
                value_type_sigs.insert(name.clone(), type_sign);
                if let Some(expr) = opt_expr {
                    if value_impls.contains_key(&name) {
                        return Err(Errors::from_msg_srcs(
                            format!("Duplicate implementation of member `{}`.", name),
                            &[&Some(span)],
                        ));
                    }
                    value_impls.insert(name, expr);
                }
            }
            TraitMemberImpl::Type(assoc_type_impl) => {
                let name = &assoc_type_impl.name;
                if assoc_types.contains_key(name) {
                    return Err(Errors::from_msg_srcs(
                        format!("Duplicate implementation of associated type `{}`.", name),
                        &[&Some(span)],
                    ));
                }
                assoc_types.insert(name.clone(), assoc_type_impl);
            }
        }
    }
    Ok(TraitImpl {
        qual_pred,
        members: value_impls,
        member_lhs_srcs: value_lhs_srcs,
        member_sigs: value_type_sigs,
        assoc_types,
        define_module: ctx.module_name.clone(),
        source: Some(span),
        is_user_defined: true,
    })
}

enum TraitMemberImpl {
    Value {
        name: Name,
        expr: Arc<ExprNode>,
        name_span: Span,
    },
    TypeSig {
        name: Name,
        type_sign: QualType,
        opt_expr: Option<Arc<ExprNode>>,
        name_span: Span,
    },
    Type(AssocTypeImpl),
}

fn parse_trait_member_impl(
    pair: Pair<Rule>,
    impl_type: &Arc<TypeNode>,
    ctx: &mut ParseContext,
) -> Result<TraitMemberImpl, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_impl);
    let pair = pair.into_inner().next().unwrap();
    Ok(match pair.as_rule() {
        Rule::trait_member_value_impl => {
            let (name, expr, name_span) = parse_trait_member_value_impl(pair, ctx)?;
            TraitMemberImpl::Value {
                name,
                expr,
                name_span,
            }
        }
        Rule::trait_member_value_type_sign => {
            let (name, type_sign, opt_expr, name_span) =
                parse_trait_member_value_type_sign(pair, ctx)?;
            TraitMemberImpl::TypeSig {
                name,
                type_sign,
                opt_expr,
                name_span,
            }
        }
        Rule::trait_member_type_impl => {
            TraitMemberImpl::Type(parse_trait_member_type_impl(pair, impl_type, ctx)?)
        }
        _ => unreachable!(),
    })
}

fn parse_trait_member_value_impl(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Name, Arc<ExprNode>, Span), Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_value_impl);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let method_name = name_pair.as_str().to_string();
    let expr = parse_expr_or_hole_with_new_do(pairs.next().unwrap(), ctx)?;
    Ok((method_name, expr, name_span))
}

fn parse_trait_member_value_type_sign(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Name, QualType, Option<Arc<ExprNode>>, Span), Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_value_type_sign);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let method_name = name_pair.as_str().to_string();
    let qual_type = parse_type_qualified(pairs.next().unwrap(), ctx)?;
    let mut opt_expr = None;
    if let Some(pair) = pairs.peek() {
        if pair.as_rule() == Rule::expr_or_hole {
            opt_expr = Some(parse_expr_or_hole_with_new_do(pairs.next().unwrap(), ctx)?);
        }
    }
    Ok((method_name, qual_type, opt_expr, name_span))
}

fn parse_trait_member_type_impl(
    pair: Pair<Rule>,
    impl_type: &Arc<TypeNode>,
    ctx: &mut ParseContext,
) -> Result<AssocTypeImpl, Errors> {
    assert_eq!(pair.as_rule(), Rule::trait_member_type_impl);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let assoc_type_application = parse_type(pairs.next().unwrap(), ctx);
    let head = assoc_type_application.validate_as_associated_type_impl_defn(
        impl_type,
        &Some(span.clone()),
        true,
    )?;
    let type_value = parse_type(pairs.next().unwrap(), ctx);
    Ok(AssocTypeImpl {
        name: head.name,
        params: head.params,
        value: type_value,
        impl_type_as_written: head.impl_type_as_written,
        source: Some(span),
        name_src: head.name_src,
    })
}

fn parse_export_statement(pair: Pair<Rule>, ctx: &mut ParseContext) -> ExportStatement {
    assert_eq!(pair.as_rule(), Rule::export_statement);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    pairs.next().unwrap(); // Skip `FFI_EXPORT`.
    let fullname_pair = pairs.next().unwrap();
    let (relative_path, name_span) = parse_fullname(fullname_pair, ctx);
    let fix_value_name = relative_path.join_under(&ctx.namespace);
    let c_function_name = pairs.next().unwrap().as_str().to_string();
    let mut stmt = ExportStatement::new(fix_value_name, c_function_name, Some(span));
    stmt.value_name_src = Some(name_span);
    stmt
}

/// Parse a `DEPRECATED[<path>, "<message>"];` pragma into a
/// `DeprecationStatement` recording the (relative) target path, the message,
/// and the spans needed for later diagnostics and LSP support.
fn parse_deprecated_statement(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<DeprecationStatement, Errors> {
    assert_eq!(pair.as_rule(), Rule::deprecated_statement);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    pairs.next().unwrap(); // Skip `DEPRECATED`.
    let fullname_pair = pairs.next().unwrap();
    let (relative_path, name_span) = parse_fullname(fullname_pair, ctx);
    let target_path = relative_path.join_under(&ctx.namespace);
    // The message's escape sequences are resolved here, and an invalid one
    // (e.g. `\uXXXX` naming no character) is reported.
    let (message, _) = parse_string_lit_content(pairs.next().unwrap(), ctx)?;
    Ok(DeprecationStatement {
        target_path,
        target_name_src: Some(name_span),
        origin_namespace: ctx.namespace.clone(),
        message,
        src: Some(span),
    })
}

/// Parse a `TEST[<path>];` or `TEST[<path>, ignore];` pragma into a `TestStatement`. A mark other
/// than `ignore` is reported.
fn parse_test_statement(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<TestStatement, Errors> {
    assert_eq!(pair.as_rule(), Rule::test_statement);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    pairs.next().unwrap(); // Skip `TEST`.
    let (relative_path, name_span) = parse_fullname(pairs.next().unwrap(), ctx);
    let marked = pairs.peek().unwrap().as_rule() == Rule::test_mark;
    if marked {
        let mark = pairs.next().unwrap();
        if mark.as_str() != TEST_IGNORE_MARK {
            return Err(Errors::from_msg_srcs(
                format!(
                    "`{}` is not a valid mark for `TEST`.\n\
                     HINT: To skip the test, write `{}`.",
                    mark.as_str(),
                    TEST_IGNORE_MARK
                ),
                &[&Some(Span::from_pair(&ctx.source, &mark))],
            ));
        }
    }
    Ok(TestStatement {
        value_name: relative_path.join_under(&ctx.namespace),
        value_name_src: Some(name_span),
        origin_namespace: ctx.namespace.clone(),
        ignore: marked,
        src: Some(span),
    })
}

fn parse_predicate_qualified(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<QualPred, Errors> {
    assert_eq!(pair.as_rule(), Rule::predicate_qualified);
    let mut pairs = pair.into_inner();
    let (predicates, eqs, kinds) = if pairs.peek().unwrap().as_rule() == Rule::constraints {
        parse_constraints(pairs.next().unwrap(), ctx)?
    } else {
        (vec![], vec![], vec![])
    };
    let predicate = parse_predicate(pairs.next().unwrap(), ctx);
    let qp = QualPred {
        pred_constraints: predicates,
        eq_constraints: eqs,
        kind_constraints: kinds,
        predicate,
    };
    Ok(qp)
}

// Parse `name : Type;` or `name : Type = expr;`
fn parse_global_value_decl(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(GlobalValueDecl, Option<GlobalValueDefn>), Errors> {
    assert_eq!(pair.as_rule(), Rule::global_name_type_sign);
    let _span = Span::from_pair(&ctx.source, &pair);

    // Parse name.
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_src = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str().to_string();
    let name = FullName::new(&ctx.namespace, &name);

    // Parse type.
    let qual_type = parse_type_qualified(pairs.next().unwrap(), ctx)?;
    let kind_signs = qual_type.kind_signs.clone();
    let preds = qual_type.preds.clone();
    let eqs = qual_type.eqs.clone();
    let ty = qual_type.ty.clone();
    let ty = Scheme::generalize(&kind_signs, preds, eqs, ty);

    // Parse expression (if exists).
    let mut gvd = None;
    if let Some(pair) = pairs.peek() {
        if pair.as_rule() == Rule::expr_or_hole {
            let expr = parse_expr_or_hole_with_new_do(pairs.next().unwrap(), ctx)?;
            gvd = Some(GlobalValueDefn {
                name: name.clone(),
                expr,
                src: Some(name_src.clone()),
            });
        }
    }

    Ok((
        GlobalValueDecl {
            name: name,
            ty,
            src: Some(name_src),
        },
        gvd,
    ))
}

fn parse_global_name_defn(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<GlobalValueDefn, Errors> {
    assert_eq!(pair.as_rule(), Rule::global_name_defn);
    let _span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_src = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str().to_string();
    let expr = parse_expr_or_hole_with_new_do(pairs.next().unwrap(), ctx)?;
    Ok(GlobalValueDefn {
        name: FullName::new(&ctx.namespace, &name),
        expr: expr,
        src: Some(name_src),
    })
}

fn parse_type_qualified(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<QualType, Errors> {
    assert_eq!(pair.as_rule(), Rule::type_qualified);
    let mut pairs = pair.into_inner();
    let (preds, eqs, kinds) = if pairs.peek().unwrap().as_rule() == Rule::constraints {
        parse_constraints(pairs.next().unwrap(), ctx)?
    } else {
        (vec![], vec![], vec![])
    };
    let ty = parse_type(pairs.next().unwrap(), ctx);
    let qt = QualType {
        preds,
        ty,
        kind_signs: kinds,
        eqs,
    };
    Ok(qt)
}

/// Parses the constraints written in brackets before a type, such as
/// `[iter : Iterator, Item iter = a]`, and sorts what they hold into the trait predicates, the
/// equalities between types, and the kind signatures. The three come back in the order they are
/// written within each kind.
fn parse_constraints(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Vec<Predicate>, Vec<Equality>, Vec<KindSignature>), Errors> {
    assert_eq!(pair.as_rule(), Rule::constraints);
    let pairs = pair.into_inner();
    let mut preds: Vec<Predicate> = Default::default();
    let mut kind_signs: Vec<KindSignature> = Default::default();
    let mut eqs: Vec<Equality> = Default::default();
    for pair in pairs {
        if pair.as_rule() == Rule::predicate {
            preds.push(parse_predicate(pair, ctx));
        } else if pair.as_rule() == Rule::kind_signature {
            kind_signs.push(parse_kind_signature(pair, ctx));
        } else if pair.as_rule() == Rule::equality {
            eqs.push(parse_equality(pair, ctx)?);
        } else {
            unreachable!()
        }
    }
    Ok((preds, eqs, kind_signs))
}

/// The source of one of the constraints written among `preds` and `eqs`, at which a report of a
/// constraint the context does not admit points.
///
/// Panics where both `preds` and `eqs` are empty.
fn one_constraint_src<'a>(preds: &'a [Predicate], eqs: &'a [Equality]) -> &'a Option<Span> {
    if !preds.is_empty() {
        &preds.first().unwrap().src
    } else {
        &eqs.first().unwrap().src
    }
}

/// Parses one kind signature of a constraint, such as `f : * -> *`, which gives the kind of a
/// type variable.
fn parse_kind_signature(pair: Pair<Rule>, ctx: &mut ParseContext) -> KindSignature {
    assert_eq!(pair.as_rule(), Rule::kind_signature);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let name = pairs.next().unwrap().as_str().to_string();
    let kind = parse_kind(pairs.next().unwrap(), ctx);
    KindSignature {
        tyvar: name,
        kind,
        source: Some(span),
    }
}

/// Parses one equality of a constraint, such as `Item iter = a`, which asks that an associated
/// type be a given type.
fn parse_equality(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Equality, Errors> {
    assert_eq!(pair.as_rule(), Rule::equality);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let lhs = parse_type(pairs.next().unwrap(), ctx);
    let rhs = parse_type(pairs.next().unwrap(), ctx);
    let lhs_seq = lhs.flatten_type_application();
    if lhs_seq.len() < 2 || !lhs_seq[0].is_tycon() {
        return Err(Errors::from_msg_srcs(
            "The left side of an equality constraint should be the application of an associated type."
                .to_string(),
            &[lhs.get_source()],
        ));
    }
    Ok(Equality {
        assoc_type: AssocType {
            name: lhs_seq[0].as_tycon().name.clone(),
            src: lhs_seq[0].get_source().clone(),
        },
        args: lhs_seq[1..].iter().cloned().collect(),
        value: rhs,
        src: Some(span),
    })
}

fn parse_predicate(pair: Pair<Rule>, ctx: &mut ParseContext) -> Predicate {
    assert_eq!(pair.as_rule(), Rule::predicate);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let ty = parse_type(pairs.next().unwrap(), ctx);
    let trait_pair = pairs.next().unwrap();
    let trait_span = Span::from_pair(&ctx.source, &trait_pair);
    let trait_id = parse_trait_fullname(trait_pair, ctx);
    let mut pred = Predicate::make(trait_id, ty);
    pred.set_source(span);
    pred.trait_src = Some(trait_span);
    pred
}

fn parse_trait_fullname(pair: Pair<Rule>, ctx: &mut ParseContext) -> TraitId {
    assert_eq!(pair.as_rule(), Rule::trait_fullname);
    let mut pairs = pair.into_inner();
    let fullname = parse_capital_fullname(pairs.next().unwrap(), ctx);
    TraitId { name: fullname }
}

fn parse_kind(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<Kind> {
    assert_eq!(pair.as_rule(), Rule::kind);
    let pairs = pair.into_inner();
    let mut kinds = pairs
        .map(|pair| parse_kind_nlr(pair, ctx))
        .collect::<Vec<_>>();
    let mut res: Arc<Kind> = kinds.pop().unwrap();
    while kinds.len() > 0 {
        let kind = kinds.pop().unwrap();
        res = kind_arrow(kind, res);
    }
    res
}

fn parse_kind_nlr(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<Kind> {
    assert_eq!(pair.as_rule(), Rule::kind_nlr);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    if pair.as_rule() == Rule::kind_star {
        parse_kind_star(pair, ctx)
    } else if pair.as_rule() == Rule::kind_braced {
        parse_kind_braced(pair, ctx)
    } else {
        unreachable!()
    }
}

fn parse_kind_star(pair: Pair<Rule>, _ctx: &mut ParseContext) -> Arc<Kind> {
    assert_eq!(pair.as_rule(), Rule::kind_star);
    kind_star()
}

fn parse_kind_braced(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<Kind> {
    assert_eq!(pair.as_rule(), Rule::kind_braced);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    parse_kind(pair, ctx)
}

/// The module a `module` declaration declares. It is made of the source the declaration is written
/// in; the sources that extend it are the ones linked into it later.
fn parse_module_defn(pair: Pair<Rule>, ctx: &mut ParseContext) -> ModuleInfo {
    assert_eq!(pair.as_rule(), Rule::module_defn);
    let span = Span::from_pair(&ctx.source, &pair);
    let mod_name = ctx.compiled_module_name(pair.into_inner().next().unwrap().as_str());
    ModuleInfo::new(mod_name, span)
}

fn parse_type_defn(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<TypeDefn, Errors> {
    assert_eq!(pair.as_rule(), Rule::type_defn);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();

    // Parse constraints to specify kinds of type variables.
    let mut kinds: Map<Name, Arc<Kind>> = Map::default();
    if pairs.peek().unwrap().as_rule() == Rule::constraints {
        let pair = pairs.next().unwrap();
        let (preds, eqs, kind_signs) = parse_constraints(pair, ctx)?;
        if preds.len() > 0 || eqs.len() > 0 {
            return Err(Errors::from_msg_srcs(
                "In the constraint of type definition, only kind signature is allowed.".to_string(),
                &[one_constraint_src(&preds, &eqs)],
            ));
        }
        for kind_sign in kind_signs {
            if kinds.contains_key(&kind_sign.tyvar) {
                return Err(Errors::from_msg_srcs(
                    format!(
                        "Kind of type variable `{}` is specified more than once.",
                        kind_sign.tyvar
                    ),
                    &[&kind_sign.source],
                ));
            }
            kinds.insert(kind_sign.tyvar, kind_sign.kind);
        }
    }
    assert_eq!(pairs.peek().unwrap().as_rule(), Rule::type_name);
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str();
    let mut tyvars: Vec<Arc<TyVar>> = vec![];
    while pairs.peek().unwrap().as_rule() == Rule::type_var {
        let tyvar_name_pair = pairs.next().unwrap();
        let tyvar_name = tyvar_name_pair.as_str();
        let kind = kinds.get(tyvar_name).unwrap_or(&kind_star()).clone();
        let tv = make_tyvar(tyvar_name, &kind);
        tyvars.push(tv);
    }
    let pair = pairs.next().unwrap();
    let type_value = if pair.as_rule() == Rule::struct_defn {
        parse_struct_defn(pair, ctx)
    } else if pair.as_rule() == Rule::union_defn {
        parse_union_defn(pair, ctx)
    } else if pair.as_rule() == Rule::type_alias_defn {
        parse_type_alias_defn(pair, ctx)
    } else {
        unreachable!();
    };
    Ok(TypeDefn {
        name: FullName::new(&ctx.namespace, name),
        value: type_value,
        tyvars,
        source: Some(span),
        name_src: Some(name_span),
    })
}

fn parse_struct_defn(pair: Pair<Rule>, ctx: &mut ParseContext) -> TypeDeclValue {
    assert_eq!(pair.as_rule(), Rule::struct_defn);
    let mut pairs = pair.into_inner();
    let mut fields: Vec<Field> = Vec::new();
    let mut is_unbox = true; // Default value
    if let Some(pair) = pairs.peek() {
        if pair.as_rule() == Rule::box_or_unbox {
            is_unbox = parse_box_unbox(pairs.next().unwrap(), ctx);
        }
    }
    for pair in pairs {
        fields.push(parse_type_field(pair, ctx));
    }
    TypeDeclValue::Struct(Struct { fields, is_unbox })
}

fn parse_union_defn(pair: Pair<Rule>, ctx: &mut ParseContext) -> TypeDeclValue {
    assert_eq!(pair.as_rule(), Rule::union_defn);
    let mut pairs = pair.into_inner();
    let mut fields: Vec<Field> = Vec::new();
    let mut is_unbox = true; // Default value
    if pairs.peek().unwrap().as_rule() == Rule::box_or_unbox {
        is_unbox = parse_box_unbox(pairs.next().unwrap(), ctx);
    }
    for pair in pairs {
        fields.push(parse_type_field(pair, ctx));
    }
    TypeDeclValue::Union(Union { fields, is_unbox })
}

fn parse_type_alias_defn(pair: Pair<Rule>, ctx: &mut ParseContext) -> TypeDeclValue {
    assert_eq!(pair.as_rule(), Rule::type_alias_defn);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    let aliased_type = parse_type(pair, ctx);
    TypeDeclValue::Alias(TypeAlias {
        value: aliased_type,
    })
}

// Return true if unbox.
fn parse_box_unbox(pair: Pair<Rule>, _ctx: &mut ParseContext) -> bool {
    assert_eq!(pair.as_rule(), Rule::box_or_unbox);
    if pair.as_str() == "box" {
        return false;
    } else if pair.as_str() == "unbox" {
        return true;
    }
    unreachable!();
}

fn parse_type_field(pair: Pair<Rule>, ctx: &mut ParseContext) -> Field {
    assert_eq!(pair.as_rule(), Rule::type_field);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str();
    let ty = parse_type(pairs.next().unwrap(), ctx);
    let mut field = Field::make(name.to_string(), ty, Some(span));
    field.name_src = Some(name_span);
    field
}

fn parse_expr(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr);
    let pair = pair.into_inner().next().unwrap();
    parse_expr_and_then_sequence(pair, ctx)
}

/// Parse an `expr_or_hole` pair (which contains either an inner `expr`
/// or a zero-width `hole`). For the hole case, returns
/// `expr_or_hole(Some(span))` where `span` is the zero-width span of the
/// `hole` pair itself; downstream code is responsible for widening
/// that point to a visible underline (e.g. 1 character at the start
/// position).
fn parse_expr_or_hole(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_or_hole);
    let inner = pair.into_inner().next().unwrap();
    match inner.as_rule() {
        Rule::expr => parse_expr(inner, ctx),
        Rule::hole => Ok(expr_hole(Some(Span::from_pair(&ctx.source, &inner)))),
        _ => unreachable!(),
    }
}

/// Same as `parse_expr_or_hole` but pushes/pops a fresh `DoContext`
/// for the parsed sub-expression, so monadic-bind operators (`*`)
/// inside the sub-expression do not leak into the surrounding
/// context. The hole case has no `*` operators, so `expand_binds` is
/// a no-op for it.
fn parse_expr_or_hole_with_new_do(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    let old_doctx = replace(&mut ctx.do_context, DoContext::default());
    let expr = parse_expr_or_hole(pair, ctx)?;
    let expr = ctx.do_context.expand_binds(expr);
    ctx.do_context = old_doctx;
    Ok(expr)
}

fn parse_expr_type_annotation(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_type_annotation);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let mut expr = parse_expr_rtl_app(pairs.next().unwrap(), ctx)?;
    match pairs.next() {
        None => {}
        Some(ty) => {
            expr = expr_tyanno(expr, parse_annotation_type(ty, ctx), Some(span));
        }
    }
    Ok(expr)
}

/// Parses a sequence of expressions joined by `;;`, each run after the one before it through
/// `Std::Monad::bind`.
fn parse_expr_and_then_sequence(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    let mut exprs = vec![];
    let mut op_spans = vec![];
    let mut pairs = pair.into_inner();
    while pairs.peek().is_some() {
        let pair = pairs.next().unwrap();
        let expr = if exprs.len() == 0 {
            parse_with_src(pair, ctx, parse_expr_type_annotation)?
        } else {
            // Right operand of `;;` is `expr_or_hole`.
            parse_with_src(pair, ctx, parse_expr_or_hole_with_new_do)?
        };
        exprs.push(expr);
        if pairs.peek().is_some() {
            let pair = pairs.next().unwrap();
            assert!(pair.as_rule() == Rule::operator_and_then);
            op_spans.push(Span::from_pair(&ctx.source, &pair));
        }
    }
    exprs.reverse();
    op_spans.reverse();
    let (mut expr, mut expr_span) = exprs.pop().unwrap();
    while exprs.len() > 0 {
        let (next_expr, next_expr_span) = exprs.pop().unwrap();
        let op_span = op_spans.pop().unwrap();
        let mut bind_function = FullName::from_strs(&[STD_NAME, MONAD_NAME], MONAD_BIND_NAME);
        bind_function.global_to_absolute();
        let bind_function = expr_var(bind_function, Some(op_span.clone()));
        let bind_next_expr_span = op_span.unite(&next_expr_span);
        let lazy_next_expr = expr_abs(vec![var_local(PARAM_NAME)], next_expr, Some(next_expr_span));
        let bind_next_expr = expr_app(
            bind_function,
            vec![lazy_next_expr],
            Some(bind_next_expr_span.clone()),
        )
        .set_app_order(AppSourceCodeOrderType::FX);
        expr_span = bind_next_expr_span.unite(&expr_span);
        expr = expr_app(bind_next_expr, vec![expr], Some(expr_span.clone()))
            .set_app_order(AppSourceCodeOrderType::XDotF);
    }
    Ok(expr)
}

/// Parses a combinator sequence, e.g., `f $ x $ y`, into each operand with the span of its source.
fn parse_combinator_sequence(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    inner_parser: fn(Pair<Rule>, &mut ParseContext) -> Result<Arc<ExprNode>, Errors>,
) -> Result<Vec<(Arc<ExprNode>, Span)>, Errors> {
    pair.into_inner()
        .map(|pair| parse_with_src(pair, ctx, inner_parser))
        .collect()
}

/// The absolute name of the method `method_name` of the trait `trait_name` of `Std`, such as
/// `::Std::Add::add`.
fn std_trait_method_fullname(trait_name: &str, method_name: &str) -> FullName {
    let mut fullname = FullName::from_strs(&[STD_NAME, trait_name], method_name);
    fullname.global_to_absolute();
    fullname
}

/// What a binary operator compiles to: the method of a `Std` trait, and the shape of the
/// application built around it.
#[derive(Default, Clone)]
struct BinaryOpInfo {
    /// The `Std` trait the method belongs to, such as `Add`.
    trait_name: Name,
    /// The method the operator applies, such as `add`.
    method_name: Name,
    /// Whether the method takes the operand written on the right as its first argument, which lets
    /// `>` apply the method of `Std::LessThan`.
    reverse: bool,
    /// A unary operator applied to the result, which lets `!=` apply the method of `Std::Eq`.
    post_unary: Option<UnaryOpInfo>,
}

impl BinaryOpInfo {
    /// An operator applying that method of that `Std` trait, taking its operands in the order they
    /// are written and leaving the result as the method gives it.
    fn new(trait_name: &str, method_name: &str) -> BinaryOpInfo {
        BinaryOpInfo {
            trait_name: trait_name.to_string(),
            method_name: method_name.to_string(),
            reverse: false,
            post_unary: None,
        }
    }

    /// The absolute name of the trait method the operator applies, such as `::Std::Add::add`.
    fn method_fullname(&self) -> FullName {
        std_trait_method_fullname(&self.trait_name, &self.method_name)
    }

    /// The same operator, with `unary_op` applied to the result of the method.
    fn add_post_unary(mut self, unary_op: UnaryOpInfo) -> BinaryOpInfo {
        self.post_unary = Some(unary_op);
        self
    }

    /// The same operator, handing the method the operand written on the right as its first
    /// argument.
    fn reverse(mut self) -> BinaryOpInfo {
        self.reverse = !self.reverse;
        return self;
    }
}

/// Parses a sequence of operands joined by the binary operators of one precedence level, left
/// associative, into the applications of trait methods the operators stand for.
///
/// # Arguments
/// * `ops` — the operator each spelling at this level stands for, keyed by the spelling, such as
///   `"+"`.
/// * `operator_rule` — the grammar rule the operators of this level match.
/// * `inner_parser` — parses one operand, an expression of the level that binds tighter.
fn parse_binary_operator_sequence(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
    ops: Map<&str, BinaryOpInfo>,
    operator_rule: Rule,
    inner_parser: fn(Pair<Rule>, &mut ParseContext) -> Result<Arc<ExprNode>, Errors>,
) -> Result<Arc<ExprNode>, Errors> {
    let mut pairs = pair.into_inner();
    let (mut expr, mut expr_span) = parse_with_src(pairs.next().unwrap(), ctx, inner_parser)?;
    let mut next_operation = BinaryOpInfo::default();
    let mut next_op_span: Option<Span> = None;
    for pair in pairs {
        if pair.as_rule() == operator_rule {
            next_operation = ops[pair.as_str()].clone();
            next_op_span = Some(Span::from_pair(&ctx.source, &pair));
        } else {
            let mut lhs = expr;
            let (mut rhs, rhs_span) = parse_with_src(pair, ctx, inner_parser)?;
            if next_operation.reverse {
                swap(&mut lhs, &mut rhs);
            }
            // A reversed operator hands the method its operands the other way round, which puts the
            // operand written first in the outer application's argument position -- the shape
            // `XDotF` denotes.
            let outer_order = if next_operation.reverse {
                AppSourceCodeOrderType::XDotF
            } else {
                AppSourceCodeOrderType::FX
            };
            expr_span = expr_span.unite(&rhs_span);
            let span = Some(expr_span.clone());
            expr = expr_app(
                expr_app(
                    expr_var(next_operation.method_fullname(), next_op_span.clone()),
                    vec![lhs],
                    span.clone(),
                ),
                vec![rhs],
                span.clone(),
            )
            .set_app_order(outer_order);
            match next_operation.post_unary.as_ref() {
                Some(op) => {
                    expr = expr_app(
                        expr_var(op.method_fullname(), next_op_span.clone()),
                        vec![expr.clone()],
                        span,
                    );
                }
                None => {}
            }
        }
    }
    Ok(expr)
}

/// Parses a sequence of operands joined by `==`, `!=`, `<`, `>`, `<=` and `>=`, left associative.
/// Each of the six applies a method of `Std::Eq`, `Std::LessThan` or `Std::LessThanOrEq`.
fn parse_expr_cmp(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_cmp);
    parse_binary_operator_sequence(
        pair,
        ctx,
        make_map([
            (
                "==",
                BinaryOpInfo::new(EQ_TRAIT_NAME, EQ_TRAIT_EQ_NAME).reverse(),
            ),
            (
                "!=",
                BinaryOpInfo::new(EQ_TRAIT_NAME, EQ_TRAIT_EQ_NAME)
                    .add_post_unary(UnaryOpInfo::new(NOT_TRAIT_NAME, NOT_TRAIT_OP_NAME)),
            ),
            (
                "<",
                BinaryOpInfo::new(LESS_THAN_TRAIT_NAME, LESS_THAN_TRAIT_LT_NAME),
            ),
            (
                ">",
                BinaryOpInfo::new(LESS_THAN_TRAIT_NAME, LESS_THAN_TRAIT_LT_NAME).reverse(),
            ),
            (
                "<=",
                BinaryOpInfo::new(
                    LESS_THAN_OR_EQUAL_TO_TRAIT_NAME,
                    LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
                ),
            ),
            (
                ">=",
                BinaryOpInfo::new(
                    LESS_THAN_OR_EQUAL_TO_TRAIT_NAME,
                    LESS_THAN_OR_EQUAL_TO_TRAIT_OP_NAME,
                )
                .reverse(),
            ),
        ]),
        Rule::operator_cmp,
        parse_expr_plus,
    )
}

/// Parses a sequence of operands joined by `&&`, right associative, into nested `if`s.
fn parse_expr_and(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_and);
    let exprs = pair
        .into_inner()
        .map(|p| parse_with_src(p, ctx, parse_expr_cmp))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(fold_right_with_src(exprs, |lhs, rhs, span| {
        expr_if(
            lhs,
            rhs,
            expr_bool_lit(false, Some(span.clone())),
            Some(span),
        )
    }))
}

/// Parses a sequence of operands joined by `||`, right associative, into nested `if`s.
fn parse_expr_or(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_or);
    let exprs = pair
        .into_inner()
        .map(|p| parse_with_src(p, ctx, parse_expr_and))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(fold_right_with_src(exprs, |lhs, rhs, span| {
        expr_if(
            lhs,
            expr_bool_lit(true, Some(span.clone())),
            rhs,
            Some(span),
        )
    }))
}

// Operator +/- (left associative)
fn parse_expr_plus(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_plus);
    parse_binary_operator_sequence(
        pair,
        ctx,
        make_map([
            ("+", BinaryOpInfo::new(ADD_TRAIT_NAME, ADD_TRAIT_ADD_NAME)),
            (
                "-",
                BinaryOpInfo::new(SUBTRACT_TRAIT_NAME, SUBTRACT_TRAIT_SUBTRACT_NAME),
            ),
        ]),
        Rule::operator_plus,
        parse_expr_mul,
    )
}

// Operator *,/,% (left associative)
fn parse_expr_mul(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_mul);
    parse_binary_operator_sequence(
        pair,
        ctx,
        make_map([
            (
                "*",
                BinaryOpInfo::new(MULTIPLY_TRAIT_NAME, MULTIPLY_TRAIT_MULTIPLY_NAME),
            ),
            (
                "/",
                BinaryOpInfo::new(DIVIDE_TRAIT_NAME, DIVIDE_TRAIT_DIVIDE_NAME),
            ),
            (
                "%",
                BinaryOpInfo::new(REMAINDER_TRAIT_NAME, REMAINDER_TRAIT_REMAINDER_NAME),
            ),
        ]),
        Rule::operator_mul,
        parse_expr_unary,
    )
}

/// What a unary operator compiles to: the method of a `Std` trait, applied to the one operand.
#[derive(Default, Clone)]
struct UnaryOpInfo {
    /// The `Std` trait the method belongs to, such as `Neg`.
    trait_name: Name,
    /// The method the operator applies, such as `neg`.
    method_name: Name,
}

impl UnaryOpInfo {
    /// An operator applying that method of that `Std` trait.
    fn new(trait_name: &str, method_name: &str) -> UnaryOpInfo {
        UnaryOpInfo {
            trait_name: trait_name.to_string(),
            method_name: method_name.to_string(),
        }
    }

    /// The absolute name of the trait method the operator applies, such as `::Std::Neg::neg`.
    fn method_fullname(&self) -> FullName {
        std_trait_method_fullname(&self.trait_name, &self.method_name)
    }
}

/// Parses an operand preceded by any number of the unary operators `-` and `!`, applying them
/// from the one written nearest the operand outwards.
fn parse_expr_unary(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    let pairs = pair.into_inner();
    let mut ops: Vec<UnaryOpInfo> = vec![];
    let mut spans: Vec<Span> = vec![];
    for pair in pairs {
        match pair.as_rule() {
            Rule::operator_unary => {
                spans.push(Span::from_pair(&ctx.source, &pair));
                if pair.as_str() == "-" {
                    ops.push(UnaryOpInfo::new(
                        NEGATE_TRAIT_NAME,
                        NEGATE_TRAIT_NEGATE_NAME,
                    ))
                } else if pair.as_str() == "!" {
                    ops.push(UnaryOpInfo::new(NOT_TRAIT_NAME, NOT_TRAIT_OP_NAME))
                } else {
                    panic!("unknown unary operator: `{}`", pair.as_str());
                }
            }
            _ => {
                let (mut expr, mut expr_span) = parse_with_src(pair, ctx, parse_expr_composition)?;
                for (i, op) in ops.iter().enumerate().rev() {
                    let op_span = spans[i].clone();
                    expr_span = op_span.unite(&expr_span);
                    expr = expr_app(
                        expr_var(op.method_fullname(), Some(op_span)),
                        vec![expr],
                        Some(expr_span.clone()),
                    );
                }
                return Ok(expr);
            }
        }
    }
    unreachable!()
}

/// Parses a right-to-left application sequence, e.g., `g $ f $ x`, right associative.
fn parse_expr_rtl_app(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_rtl_app);
    let exprs = parse_combinator_sequence(pair, ctx, parse_expr_or)?;
    Ok(fold_right_with_src(exprs, |f, arg, span| {
        expr_app(f, vec![arg], Some(span))
    }))
}

/// Parses a sequence of functions joined by the composition operators `>>` and `<<`, left
/// associative.
fn parse_expr_composition(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_composition);
    let mut pairs = pair.into_inner();
    let (mut expr, mut expr_span) = parse_with_src(pairs.next().unwrap(), ctx, parse_expr_bind)?;
    while pairs.peek().is_some() {
        let op = pairs.next().unwrap();
        assert_eq!(op.as_rule(), Rule::operator_composition);
        let op_span = Span::from_pair(&ctx.source, &op);
        let mut compose_function = FullName::from_strs(&[STD_NAME], COMPOSE_FUNCTION_NAME);
        compose_function.global_to_absolute();
        let compose = expr_var(compose_function, Some(op_span.clone()));
        let (rhs, rhs_span) = parse_with_src(pairs.next().unwrap(), ctx, parse_expr_bind)?;
        let lhs_span = expr_span;
        expr_span = lhs_span.unite(&rhs_span);
        match op.as_str() {
            ">>" => {
                let span = lhs_span.unite(&op_span);
                expr = expr_app(compose, vec![expr], Some(span))
                    .set_app_order(AppSourceCodeOrderType::XDotF);
                expr = expr_app(expr, vec![rhs], Some(expr_span.clone()))
                    .set_app_order(AppSourceCodeOrderType::FX);
            }
            "<<" => {
                let span = op_span.unite(&rhs_span);
                let right_expr = expr_app(compose, vec![rhs], Some(span))
                    .set_app_order(AppSourceCodeOrderType::XDotF);
                expr = expr_app(right_expr, vec![expr], Some(expr_span.clone()))
                    .set_app_order(AppSourceCodeOrderType::FX);
            }
            _ => {
                unreachable!()
            }
        }
    }
    Ok(expr)
}

// Parse monadic bind syntax `*x`.
fn parse_expr_bind(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_bind);
    let mut stars = vec![];
    let mut pairs = pair.into_inner();
    while pairs.peek().unwrap().as_rule() == Rule::operator_bind {
        let star_pair = pairs.next().unwrap();
        stars.push(Span::from_pair(&ctx.source, &star_pair));
    }
    let (mut expr, mut expr_src) =
        parse_with_src(pairs.next().unwrap(), ctx, parse_expr_dot_sequence_of_index)?;
    while !stars.is_empty() {
        let star_src = stars.pop().unwrap();
        expr = ctx
            .do_context
            .push_monad(expr, expr_src.clone(), star_src.clone());
        expr_src = star_src.unite(&expr_src);
    }
    Ok(expr)
}

/// Parses a sequence of dot applications and index syntax, e.g., `a.b[c].d[e][^f]`.
///
/// The sequence is parsed left to right: `(((a.b)[c]).d)([e]<<[^f])`, where `<<` is lens
/// composition.
fn parse_expr_dot_sequence_of_index(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_dot_seq);
    // The expression the components so far make, with the span of their source.
    let mut expr: Option<(Arc<ExprNode>, Span)> = None;
    for pair in pair.into_inner() {
        let component_src = Span::from_pair(&ctx.source, &pair);
        // Parse one component of dot sequence, e.g., `a`, `b[c]`, `d[e][^f]`
        let (x, x_src, indices) = parse_expr_index(pair, ctx)?;
        // Example1: `expr` = `Some(obj)`, `x` = `arr`, `indices` = `vec![ [i], [^field] ]`
        // In this case, we need to create expression like `(obj.arr)([i]<<[^field])` where `<<` represents lens composition.
        //
        // Example2: `expr` = `None`, `x` = `arr`, `indices` = `vec![ [i], [^field] ]`
        // In this case, we need to create expression like `arr([i]<<[^field])
        //
        // Set `x` = `obj.x` in case of Example1.
        let (x, x_src) = match expr {
            Some((expr, expr_src)) => {
                let span = expr_src.unite(&x_src);
                let x = expr_app(x, vec![expr], Some(span.clone()))
                    .set_app_order(AppSourceCodeOrderType::XDotF);
                (x, span)
            }
            None => (x, x_src),
        };

        // Then, construct index syntax `x([i]<<[^field])` from `x` and `indices`.
        let src = x_src.unite(&component_src);
        expr = Some((construct_expr_index(x, indices, Some(src.clone()))?, src));
    }

    Ok(expr.unwrap().0)
}

// `[i]` or `[^field]`
struct IndexSyntax {
    accessor: IndexAccessor,
    source: Option<Span>,
}

// `i` or `field` in IndexSyntax
enum IndexAccessor {
    Expr(Arc<ExprNode>),
    Field(FullName, Option<Span>),
}

/// Parses an expression with index syntax, e.g., `arr[expr][^field][^0]`, into the expression
/// before the indices with the span of its source, and the indices.
fn parse_expr_index(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Arc<ExprNode>, Span, Vec<IndexSyntax>), Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_index);
    let mut pairs = pair.into_inner();
    let (expr, expr_src) = parse_with_src(pairs.next().unwrap(), ctx, parse_expr_app)?;
    let mut indices = vec![];
    for pair in pairs {
        indices.push(parse_index_syntax(pair, ctx)?);
    }
    Ok((expr, expr_src, indices))
}

// Given expression `x` and possibly empty list of index syntax `vec![[i], [^field]]`,
// construct expression `x([i]<<[^field])` where `<<` represents lens composition.
//
// More specifically, construct expression like:
// ```
// |#a| x.(act_at_index(i) $ act_field $ #a)
// ```
fn construct_expr_index(
    expr: Arc<ExprNode>,
    indices: Vec<IndexSyntax>,
    expr_index_src: Option<Span>, // span covering expr and indices
) -> Result<Arc<ExprNode>, Errors> {
    if indices.len() == 0 {
        return Ok(expr);
    }
    const ACTION_NAME: &str = "#a";
    let action_arg = var_local(ACTION_NAME);
    let action_var = expr_var(FullName::local(ACTION_NAME), None);
    let mut action = action_var;
    for index in indices.into_iter().rev() {
        match index.accessor {
            IndexAccessor::Expr(index_expr) => {
                let mut act_at_index = FullName::from_strs(
                    &[STD_NAME, INDEXABLE_TRAIT_NAME],
                    INDEXABLE_TRAIT_ACT_NAME,
                );
                act_at_index.set_absolute();
                // The synthetic `Indexable::act_at_index` Var is pure
                // desugaring glue, but if we gave it a source span equal
                // to the index expression's span, `find_node_at` for
                // hover/rename/refs at the index position would land on
                // this synthetic Std reference instead of the user-written
                // expression inside the brackets. Leaving its source as
                // None lets `find_node_at` skip it and recurse into
                // `index_expr` where the user actually clicked.
                let act_func = expr_app(
                    expr_var(act_at_index, None),
                    vec![index_expr],
                    index.source.clone(),
                );
                let new_action_span = Span::unite_present(&index.source, &action.source);
                action = expr_app(act_func, vec![action], new_action_span);
            }
            IndexAccessor::Field(field_name, field_span) => {
                let mut act_func_name = field_name.clone();
                // field_name = `Std::Box::value` => act_func_name = `Std::Box::act_value`
                *act_func_name.name_as_mut() = format!("{}{}", STRUCT_ACT_SYMBOL, field_name.name);
                let act_func = expr_var(act_func_name, field_span.clone())
                    .set_struct_act_func_in_index_syntax(true);
                let new_action_span = Span::unite_present(&field_span, &action.source);
                action = expr_app(act_func, vec![action], new_action_span);
            }
        }
    }
    let expr = expr_abs(
        vec![action_arg],
        expr_app(action, vec![expr], expr_index_src.clone())
            .set_app_order(AppSourceCodeOrderType::XDotF),
        expr_index_src,
    );
    Ok(expr)
}

// Parse index syntax, e.g., `[expr]`, `[^field]`, `[^0]`
fn parse_index_syntax(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<IndexSyntax, Errors> {
    // Parse index accessor inside `[...]`
    fn parse_index_accessor(
        pair: Pair<Rule>,
        ctx: &mut ParseContext,
    ) -> Result<IndexAccessor, Errors> {
        assert_eq!(pair.as_rule(), Rule::index_accessor);
        let mut pairs = pair.into_inner();
        let pair = pairs.next().unwrap();
        let src = Span::from_pair(&ctx.source, &pair);
        let accessor = match pair.as_rule() {
            Rule::expr => {
                let expr = parse_expr(pair, ctx)?;
                IndexAccessor::Expr(expr)
            }
            Rule::field_accessor => {
                let pair = pair.into_inner().next().unwrap();
                let (field_name, _) = parse_fullname(pair, ctx);
                IndexAccessor::Field(field_name, Some(src))
            }
            Rule::tuple_accessor => {
                let pair = pair.into_inner().next().unwrap();
                let field_name = parse_number_fullname(pair, ctx);
                IndexAccessor::Field(field_name, Some(src))
            }
            _ => unreachable!(),
        };
        Ok(accessor)
    }

    assert_eq!(pair.as_rule(), Rule::index_syntax);
    let pairs = pair.into_inner();
    let pair = pairs.into_iter().next().unwrap();
    let span = Span::from_pair(&ctx.source, &pair);
    Ok(IndexSyntax {
        accessor: parse_index_accessor(pair, ctx)?,
        source: Some(span),
    })
}

/// Parses an application sequence, e.g., `f(x, y)`, left associative.
fn parse_expr_app(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_app);
    let mut pairs = pair.into_inner();
    let (mut expr, mut expr_span) = parse_with_src(pairs.next().unwrap(), ctx, parse_expr_nlr)?;
    while pairs.peek().is_some() {
        // If parentheses for arguments are given,
        let pair = pairs.next().unwrap();
        let args_span = Span::from_pair(&ctx.source, &pair);
        let mut args = parse_arg_list(pair, ctx)?;
        if args.len() == 0 {
            // `f()` is interpreted as application to unit: `f $ ()`.
            args.push((
                expr_unit().set_source(Some(args_span.clone())),
                args_span.clone(),
            ))
        }
        // An application to an argument other than the last of the list spans the source up to that
        // argument, and the application to the last spans the closing parenthesis too.
        let last = args.len() - 1;
        for (i, (arg, arg_span)) in args.into_iter().enumerate() {
            let arg_span = if i == last {
                args_span.clone()
            } else {
                arg_span
            };
            expr_span = expr_span.unite(&arg_span);
            expr = expr_app(expr, vec![arg], Some(expr_span.clone()));
        }
    }
    Ok(expr)
}

/// Parses the parenthesized arguments of a call, e.g., `(x, y)`, each with the span of its source.
fn parse_arg_list(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Vec<(Arc<ExprNode>, Span)>, Errors> {
    assert_eq!(pair.as_rule(), Rule::arg_list);
    parse_combinator_sequence(pair, ctx, parse_expr)
}

fn parse_expr_nlr(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_nlr);
    let pair = pair.into_inner().next().unwrap();
    Ok(match pair.as_rule() {
        Rule::expr_lit => parse_expr_lit(pair, ctx)?,
        Rule::expr_hole => parse_expr_hole(pair, ctx),
        Rule::expr_var => parse_expr_var(pair, ctx),
        Rule::expr_let => parse_expr_let(pair, ctx)?,
        Rule::expr_eval => parse_expr_eval(pair, ctx)?,
        Rule::expr_if => parse_expr_if(pair, ctx)?,
        Rule::expr_match => parse_expr_match(pair, ctx)?,
        Rule::expr_do => parse_expr_do(pair, ctx)?,
        Rule::expr_lam => parse_expr_lam(pair, ctx)?,
        Rule::expr_tuple => parse_expr_tuple(pair, ctx)?,
        Rule::expr_make_struct => parse_expr_make_struct(pair, ctx)?,
        Rule::expr_call_c => parse_expr_call_c(pair, ctx)?,
        _ => unreachable!(),
    })
}

/// Parse a user-written hole expression (`?` or `?label`). The label,
/// when present, is currently retained only as source text — the AST
/// reduces both forms to a `Std::#hole` reference (the same node the
/// parser inserts in empty `expr_or_hole` positions).
fn parse_expr_hole(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<ExprNode> {
    assert_eq!(pair.as_rule(), Rule::expr_hole);
    let span = Span::from_pair(&ctx.source, &pair);
    expr_hole(Some(span))
}

fn parse_expr_var(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<ExprNode> {
    assert_eq!(pair.as_rule(), Rule::expr_var);
    let span = Span::from_pair(&ctx.source, &pair);
    let pair = pair.into_inner().next().unwrap();
    let (name, _) = parse_fullname(pair, ctx);
    expr_var(name, Some(span))
}

/// Parses a `fullname` rule into the full name it writes, together with the span of its trailing
/// `name` token alone, which covers the bare name and leaves the namespace prefix outside it. That
/// span is what a rename or a find-references over such a name works with.
fn parse_fullname(pair: Pair<Rule>, ctx: &mut ParseContext) -> (FullName, Span) {
    assert_eq!(pair.as_rule(), Rule::fullname);
    // The rule `fullname` ends with its `name`, so the last inner pair is that name.
    let name_pair = pair.clone().into_inner().last().unwrap();
    assert_eq!(name_pair.as_rule(), Rule::name);
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    (parse_fullname_or_capital_fullname(pair, ctx), name_span)
}

fn parse_capital_fullname(pair: Pair<Rule>, ctx: &mut ParseContext) -> FullName {
    assert_eq!(pair.as_rule(), Rule::capital_fullname);
    parse_fullname_or_capital_fullname(pair, ctx)
}

fn parse_number_fullname(pair: Pair<Rule>, ctx: &mut ParseContext) -> FullName {
    assert_eq!(pair.as_rule(), Rule::number_fullname);
    parse_fullname_or_capital_fullname(pair, ctx)
}

fn parse_fullname_or_capital_fullname(pair: Pair<Rule>, ctx: &mut ParseContext) -> FullName {
    assert!(
        pair.as_rule() == Rule::fullname
            || pair.as_rule() == Rule::capital_fullname
            || pair.as_rule() == Rule::number_fullname
    );
    let mut pairs = pair.into_inner();
    let mut fullname = FullName::local("");
    // For an absolute path `::A::B::...::name`, the source spans of
    // each path token in order: `[A_span, B_span, ..., name_span]`.
    // Collected only when the path is absolute; threaded onto the
    // synthesized implicit import so each component (module name,
    // intermediate namespaces, leaf) ends up at the same `Span` slot
    // a user-written `import A::B::...::name;` would populate.
    let mut path_spans: Vec<Span> = Vec::new();
    while let Some(pair) = pairs.next() {
        if pair.as_rule() == Rule::namespace_item {
            if fullname.namespace.is_absolute {
                path_spans.push(Span::from_pair(&ctx.source, &pair));
            }
            // The first name of an absolute path is a module's.
            let name = if fullname.namespace.is_absolute && fullname.namespace.names.is_empty() {
                ctx.compiled_module_name(pair.as_str())
            } else {
                pair.as_str().to_string()
            };
            fullname.namespace.names.push(name);
        } else if pair.as_rule() == Rule::double_colon {
            if fullname.namespace.names.is_empty() {
                // If the namespace starts with `::`, it is an absolute namespace.
                fullname.namespace.set_absolute();
            }
        } else {
            assert!(
                pair.as_rule() == Rule::name
                    || pair.as_rule() == Rule::capital_name
                    || pair.as_rule() == Rule::number_name
            );
            if fullname.namespace.is_absolute {
                path_spans.push(Span::from_pair(&ctx.source, &pair));
            }
            fullname.name = pair.as_str().to_string();
            break;
        }
    }
    if fullname.is_absolute() && !fullname.namespace.names.is_empty() {
        assert_eq!(
            path_spans.len(),
            fullname.namespace.names.len() + 1,
            "an absolute name carries one span per namespace it names and one for the name itself"
        );
        ctx.abs_path_uses.push((fullname.clone(), path_spans));
    }
    fullname
}

fn parse_namespace(pair: Pair<Rule>, _ctx: &mut ParseContext) -> NameSpace {
    assert_eq!(pair.as_rule(), Rule::namespace);
    let pairs = pair.into_inner();
    let mut ret: Vec<String> = Vec::new();
    for pair in pairs {
        if pair.as_rule() == Rule::namespace_item {
            ret.push(pair.as_str().to_string());
        } else {
            assert_eq!(pair.as_rule(), Rule::double_colon);
        }
    }
    NameSpace::new(ret)
}

fn parse_expr_lit(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    let pair = pair.into_inner().next().unwrap();
    Ok(match pair.as_rule() {
        Rule::expr_number_lit => parse_expr_number_lit(pair, ctx)?,
        Rule::expr_bool_lit => parse_expr_bool_lit(pair, ctx),
        Rule::expr_string_lit => parse_expr_string_lit(pair, ctx)?,
        Rule::expr_array_lit => parse_expr_array_lit(pair, ctx)?,
        Rule::expr_nullptr_lit => parse_expr_nullptr_lit(pair, ctx),
        Rule::expr_u8_lit => parse_expr_u8_lit(pair, ctx),
        _ => unreachable!(),
    })
}

/// Parses the expression `let {pat1} = {bound1}; let {pat2} = {bound2}; ...; {value}`.
fn parse_expr_let(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    let pairs = pair.into_inner();
    Ok(parse_expr_let_recursively(pairs, ctx)?.0)
}

/// Parses the expression `let {pat1} = {bound1}; let {pat2} = {bound2}; ...; {value}`, with the span
/// of its source.
fn parse_expr_let_recursively(
    mut pairs: Pairs<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Arc<ExprNode>, Span), Errors> {
    let pair = pairs.next().unwrap();
    if pair.as_rule() != Rule::keyword_let {
        // `pair` is `{value}` (an `expr_or_hole`).
        parse_with_src(pair, ctx, parse_expr_or_hole)
    } else {
        // `pair` is `let` keyword.
        assert_eq!(pair.as_rule(), Rule::keyword_let);
        let let_span = Span::from_pair(&ctx.source, &pair);

        // Parse `{pat}` part.
        let pat = parse_pattern_nounion(pairs.next().unwrap(), ctx);
        let _eq = pairs.next().unwrap(); // Skip "=".
        assert_eq!(_eq.as_rule(), Rule::eq_of_let);

        // Parse `{bound}` part.
        let bound = parse_expr(pairs.next().unwrap(), ctx)?;
        let _semicolon = pairs.next().unwrap(); // Skip ";" or "in".
        assert_eq!(_semicolon.as_rule(), Rule::in_of_let);

        // Parse the rest of the expression recursively. Its `*`s are bound around it, apart from
        // those of the expression the `let` is in.
        let old_doctx = replace(&mut ctx.do_context, DoContext::default());
        let (value, value_span) = parse_expr_let_recursively(pairs, ctx)?;
        let value = ctx.do_context.expand_binds(value);
        ctx.do_context = old_doctx;

        // Create the let expression.
        let span = let_span.unite(&value_span);
        let expr = expr_let(pat, bound, value, Some(span.clone()));
        Ok((expr, span))
    }
}

fn parse_expr_eval(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_eval);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let sub = parse_expr(pairs.next().unwrap(), ctx)?;
    pairs.next().unwrap(); // Skip `Rule::semicolon`.
    let main = parse_expr_or_hole_with_new_do(pairs.next().unwrap(), ctx)?;
    Ok(expr_eval(sub, main, Some(span)))
}

/// Parses a lambda, e.g., `|x, (y, z)| x + y`, into one abstraction per parameter. Each abstraction
/// receives its argument as `#param` and binds the parameter's pattern to it with a `let`.
fn parse_expr_lam(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let mut pats = vec![];
    while pairs.peek().unwrap().as_rule() == Rule::pattern_nounion {
        let pat = parse_pattern_nounion(pairs.next().unwrap(), ctx);
        pats.push(pat);
    }
    let (mut expr, body_span) =
        parse_with_src(pairs.next().unwrap(), ctx, parse_expr_or_hole_with_new_do)?;
    let mut pat_body_span = Some(body_span);
    let var = var_local(PARAM_NAME);
    for pat in pats.iter().rev() {
        pat_body_span = Span::unite_both(&pat_body_span, &pat.info.source);
        expr = expr_abs_param_src(
            vec![var.clone()],
            expr_let(
                pat.clone(),
                expr_var(FullName::local(PARAM_NAME), pat.info.source.clone()),
                expr,
                pat_body_span.clone(),
            ),
            pat_body_span.clone(),
            pat.info.source.clone(),
        )
    }
    Ok(expr.set_source(Some(span)))
}

fn parse_expr_if(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_if);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let cond = pairs.next().unwrap();
    let then_val = pairs.next().unwrap();
    pairs.next().unwrap().as_rule(); // Skip `Rule::else_of_if` or `Rule::else_of_if_with_space`.
    let else_val = pairs.next().unwrap();
    Ok(expr_if(
        parse_expr(cond, ctx)?,
        parse_expr_or_hole_with_new_do(then_val, ctx)?,
        parse_expr_or_hole_with_new_do(else_val, ctx)?,
        Some(span),
    ))
}

fn parse_expr_match(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_match);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let cond = pairs.next().unwrap();
    let cond = parse_expr(cond, ctx)?;
    let mut cases = vec![];
    while pairs.peek().is_some() {
        let pair = pairs.next().unwrap();
        let pat = parse_pattern_case(pair, ctx); // Parse pattern.
        let pair = pairs.next().unwrap();
        assert_eq!(pair.as_rule(), Rule::match_arrow); // Skip `=>`.
        let pair = pairs.next().unwrap();
        let expr = parse_expr_or_hole_with_new_do(pair, ctx)?; // Parse value expression.
        if pairs.peek().is_some() {
            // Skip `,` if exists.
            let pair = pairs.next().unwrap();
            assert_eq!(pair.as_rule(), Rule::comma_);
        }
        cases.push((pat, expr));
    }
    // Forbid empty match.
    if cases.is_empty() {
        return Err(Errors::from_msg_srcs(
            "Empty `match` is not allowed.".to_string(),
            &[&Some(span)],
        ));
    }
    Ok(expr_match(cond, cases, Some(span)))
}

fn parse_expr_do(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert!(pair.as_rule() == Rule::expr_do);
    let pair = pair.into_inner().next().unwrap();
    parse_expr_or_hole_with_new_do(pair, ctx)
}

fn parse_expr_tuple(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_tuple);
    let span = Span::from_pair(&ctx.source, &pair);
    let pairs = pair.into_inner();
    let mut exprs = vec![];
    let mut extra_comma = false;
    for pair in pairs {
        if pair.as_rule() == Rule::comma_ {
            extra_comma = true;
            break;
        }
        exprs.push(parse_expr(pair, ctx)?);
    }
    let is_bracketed_expr = exprs.len() == 1 && !extra_comma;
    if is_bracketed_expr {
        Ok(exprs[0].clone())
    } else {
        let tuple_size = exprs.len();
        ctx.tuple_sizes.push(tuple_size as u32);
        let expr = expr_make_struct(
            tycon(make_tuple_name_abs(tuple_size as u32)),
            exprs
                .iter()
                .cloned()
                .enumerate()
                .map(|(i, expr)| (i.to_string(), expr))
                .collect(),
        )
        .set_source(Some(span));
        Ok(expr)
    }
}

fn parse_expr_make_struct(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_make_struct);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let tycon_pair = pairs.next().unwrap();
    let tycon_span = Span::from_pair(&ctx.source, &tycon_pair);
    let tycon = parse_tycon(tycon_pair, ctx);
    let fields = pairs
        .map(|pair| parse_expr_make_struct_field(pair, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(expr_make_struct_with_srcs(tycon, fields)
        .set_source(Some(span))
        .set_aux_src(Some(tycon_span)))
}

/// Parses a field of a struct construction into its name, where it is written, and its value. A
/// field written as its name alone, `x`, is given the expression `x` as its value.
fn parse_expr_make_struct_field(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(Name, Option<FieldSrc>, Arc<ExprNode>), Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_make_struct_field);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str().to_string();
    let (value, is_shorthand) = match pairs.next() {
        Some(value_pair) => (parse_expr(value_pair, ctx)?, false),
        None => (
            expr_var(FullName::local(&name), Some(name_span.clone())),
            true,
        ),
    };
    let field_src = FieldSrc {
        name_src: name_span,
        is_shorthand,
    };
    Ok((name, Some(field_src), value))
}

// Parses an `FFI_CALL`, `FFI_CALL_IO` or `FFI_CALL_IOS` expression, i.e. a call to a C function
// written with its C signature. `FFI_CALL_IO` produces an `IO` action that performs the call;
// `FFI_CALL_IOS` takes the `IOState` token as one further argument and returns it with the result.
// A signature ending in `, ...` is variadic, so arguments beyond the declared parameters are
// accepted.
fn parse_expr_call_c(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_call_c);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();

    // Get type of FFI_CALL (pure, IO, or IOS).
    let call_ffi_pair = pairs.next().unwrap();
    let is_io = call_ffi_pair.as_rule() == Rule::ffi_call_c_io_symbol;
    let is_ios = call_ffi_pair.as_rule() == Rule::ffi_call_c_ios_symbol;

    let ret_ty = parse_ffi_c_fun_ty(pairs.next().unwrap(), ctx)?;
    let fun_name = pairs.next().unwrap().as_str().to_string();
    let param_tys = parse_ffi_param_tys(pairs.next().unwrap(), ctx)?;

    let mut is_var_args = false;
    if let Some(pair) = pairs.peek() {
        if pair.as_rule() == Rule::ffi_va_args {
            is_var_args = true;
            pairs.next();
        }
    }

    let mut args = pairs
        .map(|pair| parse_expr(pair, ctx))
        .collect::<Result<Vec<_>, _>>()?;

    // Validate number of arguments.
    let required_arg_num = param_tys.len() + if is_ios { 1 } else { 0 };
    let has_wrong_arg_num = (!is_var_args && args.len() != required_arg_num)
        || (is_var_args && args.len() < required_arg_num);
    if has_wrong_arg_num {
        return Err(Errors::from_msg_srcs(
            format!(
                "Wrong number of arguments in FFI_CALL{} expression.",
                if is_io {
                    "_IO"
                } else if is_ios {
                    "_IOS"
                } else {
                    ""
                }
            ),
            &[&Some(span)],
        ));
    }

    let expr = if is_io {
        // Wrap the function call with IO.
        const IOS_NAME: &str = "#ios";
        args.push(expr_var(FullName::local(IOS_NAME), None));
        let ffi_call = expr_ffi_call(
            fun_name,
            ret_ty,
            param_tys,
            is_var_args,
            args,
            true,
            Some(span.clone()),
        );
        let runner = expr_abs(vec![var_local(IOS_NAME)], ffi_call, Some(span.clone()));
        expr_make_struct(
            make_io_tycon().global_to_absolute(),
            vec![(IO_DATA_NAME.to_string(), runner)],
        )
        .set_source(Some(span))
    } else {
        expr_ffi_call(
            fun_name,
            ret_ty,
            param_tys,
            is_var_args,
            args,
            is_ios,
            Some(span),
        )
    };
    Ok(expr)
}

/// Parses one type written in a C function signature into the Fix type constructor that represents
/// it. A C type name such as `CInt` becomes the sized type it has on the target, and `()` becomes
/// the unit type, which stands for `void`. A 128-bit integer type, which FFI does not support, is an
/// error.
fn parse_ffi_c_fun_ty(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<TyCon>, Errors> {
    assert_eq!(pair.as_rule(), Rule::ffi_c_fun_ty);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut name = if pair.as_str() == "()" {
        make_tuple_name_abs(0)
    } else {
        let mut name = pair.as_str().to_string();
        for (c_type_name, sign, size) in ctx.config.c_numeric_types.get_c_types() {
            if c_type_name == pair.as_str() {
                name = format!("{}{}", sign, size);
            }
        }
        FullName::from_strs(&[STD_NAME], &name)
    };
    name.set_absolute();
    let ty = tycon(name);
    if !ty.is_unit() && !ty.is_c_scalar() {
        // The grammar admits the C type names, `Ptr`, `()` and the numeric types, and of these the
        // 128-bit integers alone are not C scalars.
        assert!(ty.is_128_bit_integer());
        return Err(Errors::from_msg_srcs(
            unsupported_128_bit_integer_msg(pair.as_str()),
            &[&Some(span)],
        ));
    }
    Ok(ty)
}

// Parses the parameter types of a C function signature written in `FFI_CALL`. A parameter written
// as `()` is an error, since `()` stands for `void`.
fn parse_ffi_param_tys(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Vec<Arc<TyCon>>, Errors> {
    assert_eq!(pair.as_rule(), Rule::ffi_param_tys);
    let mut param_tys = vec![];
    for pair in pair.into_inner() {
        let span = Span::from_pair(&ctx.source, &pair);
        let param_ty = parse_ffi_c_fun_ty(pair, ctx)?;
        if param_ty.is_unit() {
            return Err(Errors::from_msg_srcs(
                "`()` stands for `void`, which a C function cannot take as a parameter. It is available as the return type.".to_string(),
                &[&Some(span)],
            ));
        }
        param_tys.push(param_ty);
    }
    Ok(param_tys)
}

/// Parses a number literal. A `_`-suffix such as `_U8` gives the literal's type; without one, a
/// literal containing a decimal point is `F64` and a literal without one is `I64`. The value the
/// literal takes at that type, and the report where the type does not hold it, come from
/// `integral_literal_value` and `floating_literal_value`.
fn parse_expr_number_lit(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_number_lit);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    assert_eq!(pair.as_rule(), Rule::number_lit_body);
    let raw = pair.as_str();
    let is_float = raw.contains(".");
    let (ty, ty_name) = match pairs.next() {
        Some(pair) => {
            // Type of literal is explicitly specified.
            assert_eq!(pair.as_rule(), Rule::number_lit_type);
            let ty_name = pair.as_str();
            let (ty, is_float_type) = make_numeric_ty(ty_name);
            if is_float != is_float_type {
                return Err(Errors::from_msg_srcs(
                    "Mismatch between literal format and specified type. Note that floating point literals must contain a decimal point.".to_string(),
                    &[&Some(span)],
                ));
            }
            (ty, ty_name)
        }
        None => {
            // Type of literal is implicit.
            if is_float {
                (make_f64_ty(), F64_NAME)
            } else {
                (make_i64_ty(), I64_NAME)
            }
        }
    };
    let ty = ty.set_source(Some(span.clone()));
    let expr = if is_float {
        floating_literal_value(ty_name, raw).map(|val| expr_float_lit(val, ty, Some(span.clone())))
    } else {
        integral_literal_value(ty_name, raw).map(|val| expr_int_lit(val, ty, Some(span.clone())))
    };
    expr.map_err(|msg| Errors::from_msg_srcs(msg, &[&Some(span)]))
}

fn parse_expr_nullptr_lit(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<ExprNode> {
    assert_eq!(pair.as_rule(), Rule::expr_nullptr_lit);
    let span = Span::from_pair(&ctx.source, &pair);
    expr_nullptr_lit(Some(span))
}

fn parse_expr_bool_lit(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<ExprNode> {
    assert_eq!(pair.as_rule(), Rule::expr_bool_lit);
    let val = pair.as_str().parse::<bool>().unwrap();
    let span = Span::from_pair(&ctx.source, &pair);
    expr_bool_lit(val, Some(span))
}

fn parse_expr_array_lit(pair: Pair<Rule>, ctx: &mut ParseContext) -> Result<Arc<ExprNode>, Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_array_lit);
    let span = Span::from_pair(&ctx.source, &pair);
    let elems = pair
        .into_inner()
        .map(|pair| parse_expr(pair, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(expr_array_lit(elems, Some(span)))
}

/// Reads an `expr_string_lit` pair into the string it writes, with its escape sequences
/// resolved, and the span of the literal.
fn parse_string_lit_content(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<(String, Span), Errors> {
    assert_eq!(pair.as_rule(), Rule::expr_string_lit);
    let span = Span::from_pair(&ctx.source, &pair);
    let inner_pair = pair.into_inner().next().unwrap();
    let inner_span = Span::from_pair(&ctx.source, &inner_pair);
    let string = unescape_string_lit_inner(inner_pair.as_str(), &Some(inner_span))?;
    Ok((string, span))
}

/// Parses a string literal into the expression that builds the `String` value it writes,
/// with its escape sequences resolved.
fn parse_expr_string_lit(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Arc<ExprNode>, Errors> {
    let (string, span) = parse_string_lit_content(pair, ctx)?;
    Ok(make_string_lit(string, Some(span)))
}

/// Read `digits` hexadecimal digits from `chars` and return the number they spell,
/// the first digit being the most significant one.
/// The grammar admits a `\x` or `\u` escape sequence only when all of its hexadecimal
/// digits follow it, so every character read here is present and is a hexadecimal digit.
///
/// # Examples
/// `take_hex_number(&mut "7f".chars(), 2)` is 127, and `take_hex_number(&mut "2764".chars(), 4)`
/// is 10084.
fn take_hex_number(chars: &mut impl Iterator<Item = char>, digits: u32) -> u32 {
    let mut code: u32 = 0;
    for _ in 0..digits {
        let digit = chars.next().unwrap().to_digit(16).unwrap();
        code = code * 16 + digit;
    }
    code
}

/// Decode escape sequences inside a `string_lit_inner` body (the characters
/// between the surrounding double quotes). `raw_span` is where `raw` lies in the source, and each
/// report points at the part of `raw` it is about.
///
/// A null character, written `\u0000` or directly, is refused: a `String` ends at its null
/// terminator.
fn unescape_string_lit_inner(raw: &str, raw_span: &Option<Span>) -> Result<String, Errors> {
    // The span of `raw[start..end]`.
    let part_span = |start: usize, end: usize| -> Option<Span> {
        raw_span.as_ref().map(|span| span.part(start, end))
    };
    let mut chars = raw.char_indices();
    let mut out: Vec<char> = vec![];
    while let Some((start, c)) = chars.next() {
        let decoded = if c != '\\' {
            c
        } else {
            match chars.next().unwrap().1 {
                '"' => '"',
                '\'' => '\'',
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'u' => {
                    let code = take_hex_number(&mut chars.by_ref().map(|(_, c)| c), 4);
                    match char::from_u32(code) {
                        None => {
                            return Err(Errors::from_msg_srcs(
                                format!("Invalid unicode character: u{:X}", code),
                                &[&part_span(start, chars.offset())],
                            ));
                        }
                        Some(c) => c,
                    }
                }
                c => unreachable!("`string_char` admits no escape sequence `\\{}`.", c),
            }
        };
        if decoded == '\0' {
            return Err(Errors::from_msg_srcs(
                "A string literal cannot hold a null character, since a `String` ends at its null terminator. Where a null byte is needed, build an `Array U8`.".to_string(),
                &[&part_span(start, chars.offset())],
            ));
        }
        out.push(decoded);
    }
    Ok(String::from_iter(out.iter()))
}

/// Parses a character literal into the expression for the `U8` value of the byte between the
/// single quotes. An escape sequence stands for the byte it names, `'\n'` for 10 and `'\x7f'`
/// for 127.
fn parse_expr_u8_lit(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<ExprNode> {
    assert_eq!(pair.as_rule(), Rule::expr_u8_lit);
    let span = Span::from_pair(&ctx.source, &pair);
    let raw = pair.into_inner().next().unwrap().as_str().to_string();
    let mut chars = raw.chars();
    let byte: u8 = match chars.next().unwrap() {
        '\\' => match chars.next().unwrap() {
            '\'' => 39,
            '"' => 34,
            '\\' => 92,
            'n' => 10,
            'r' => 13,
            't' => 9,
            '0' => 0,
            'x' => take_hex_number(&mut chars, 2) as u8,
            c => unreachable!("`u8_lit_char` admits no escape sequence `\\{}`.", c),
        },
        c => {
            assert!(
                c.is_ascii(),
                "`u8_lit_char` admits only ASCII characters outside of escape sequences, found `{}`.",
                c
            );
            c as u8
        }
    };
    expr_int_lit(byte as u128, make_u8_ty(), Some(span))
}

fn parse_type(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_expr);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    match pair.as_rule() {
        Rule::type_fun => parse_type_fun(pair, ctx),
        _ => unreachable!(),
    }
    .set_source(Some(span))
}

fn parse_type_fun(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_fun);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let src_ty = parse_type_tyapp(pairs.next().unwrap(), ctx);
    if pairs.peek().is_some() {
        let pair = pairs.next().unwrap();
        assert_eq!(pair.as_rule(), Rule::type_arrow);
        let arrow_span = Span::from_pair(&ctx.source, &pair);
        let pair = pairs.next().unwrap();
        let dst_ty = parse_type(pair, ctx);
        type_arrow_with_arrow_src(src_ty, dst_ty, Some(arrow_span))
    } else {
        src_ty
    }
    .set_source(Some(span))
}

fn parse_type_tyapp(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_tyapp);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    let mut ret = parse_type_nlr(pair, ctx);
    for pair in pairs {
        let arg = parse_type_nlr(pair, ctx);
        let span = Span::unite_present(ret.get_source(), arg.get_source());
        ret = type_tyapp(ret, arg).set_source(span);
    }
    ret.set_source(Some(span))
}

fn parse_type_nlr(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_nlr);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let pair = pairs.next().unwrap();
    match pair.as_rule() {
        Rule::type_tycon => parse_type_tycon(pair, ctx),
        Rule::type_var => parse_type_var(pair, ctx),
        Rule::type_wildcard => parse_type_wildcard(pair, ctx),
        Rule::type_wildcard_kinded => parse_type_wildcard_kinded(pair, ctx),
        Rule::type_tuple => parse_type_tuple(pair, ctx),
        _ => unreachable!(),
    }
    .set_source(Some(span))
}

fn parse_type_var(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_var);
    let tv_name = pair.as_str();
    let span = Span::from_pair(&ctx.source, &pair);
    let tv = make_tyvar(tv_name, &kind_star());
    type_from_tyvar(tv).set_source(Some(span))
}

/// Parses the type annotation of an expression or a pattern, where a `_` type wildcard may stand.
fn parse_annotation_type(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    let outer = replace(&mut ctx.in_type_annotation, true);
    let ty = parse_type(pair, ctx);
    ctx.in_type_annotation = outer;
    ty
}

/// Parse a `_` type wildcard as a fresh type variable of kind `*`.
fn parse_type_wildcard(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_wildcard);
    let span = Span::from_pair(&ctx.source, &pair);
    ctx.make_type_wildcard(&kind_star(), span)
}

/// Parse a `(_ : k)` type wildcard as a fresh type variable of the given kind.
fn parse_type_wildcard_kinded(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_wildcard_kinded);
    let span = Span::from_pair(&ctx.source, &pair);
    let kind = parse_kind(pair.into_inner().next().unwrap(), ctx);
    ctx.make_type_wildcard(&kind, span)
}

fn parse_type_tycon(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_tycon);
    let span = Span::from_pair(&ctx.source, &pair);
    type_tycon(&parse_tycon(pair, ctx)).set_source(Some(span))
}

fn parse_tycon(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TyCon> {
    assert_eq!(pair.as_rule(), Rule::type_tycon);
    tycon(parse_capital_fullname(
        pair.into_inner().next().unwrap(),
        ctx,
    ))
}

fn parse_type_tuple(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<TypeNode> {
    assert_eq!(pair.as_rule(), Rule::type_tuple);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut types = vec![];
    let mut extra_comma = false;
    for pair in pair.into_inner() {
        if pair.as_rule() == Rule::comma_ {
            extra_comma = true;
            break;
        }
        types.push(parse_type(pair, ctx));
    }
    // Is it just a bracketed type?, e.g., (I64)
    let is_bracketed_type = types.len() == 1 && !extra_comma;
    if is_bracketed_type {
        types[0].clone()
    } else {
        // It is a genuine tuple type.
        let tuple_size = types.len();
        ctx.tuple_sizes.push(tuple_size as u32);
        let mut res = type_tycon(&tycon(make_tuple_name_abs(tuple_size as u32)))
            .set_source(Some(span.clone()));
        for ty in types {
            res = type_tyapp(res, ty).set_source(Some(span.clone()));
        }
        res
    }
    .set_source(Some(span))
}

fn parse_pattern_nounion(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_nounion);
    let span = Span::from_pair(&ctx.source, &pair);
    let pair = pair.into_inner().next().unwrap();
    match pair.as_rule() {
        Rule::pattern_var => parse_pattern_var(pair, ctx),
        Rule::pattern_tuple => parse_pattern_tuple(pair, ctx),
        Rule::pattern_struct => parse_pattern_struct(pair, ctx),
        _ => unreachable!(),
    }
    .set_source(span)
}

fn parse_pattern_case(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_case);
    let span = Span::from_pair(&ctx.source, &pair);
    let pair = pair.into_inner().next().unwrap();
    match pair.as_rule() {
        Rule::pattern_var => parse_pattern_var(pair, ctx),
        Rule::pattern_union => parse_pattern_union(pair, ctx),
        Rule::pattern_struct => parse_pattern_struct(pair, ctx),
        Rule::pattern_tuple => parse_pattern_tuple(pair, ctx),
        _ => unreachable!(),
    }
    .set_source(span)
}

fn parse_pattern_var(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_var);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let var_name = pairs.next().unwrap().as_str();
    let ty = pairs.next().map(|ty| parse_annotation_type(ty, ctx));
    make_pattern_var(var_name, ty, span, ctx)
}

/// The pattern that binds the variable `var_name`, annotated with the type `ty`, written at `span`.
fn make_pattern_var(
    var_name: &str,
    ty: Option<Arc<TypeNode>>,
    span: Span,
    ctx: &mut ParseContext,
) -> Arc<PatternNode> {
    // `_` is a wildcard: it binds a fresh, unreferenceable name so that a
    // pattern such as `(x, _, _)` has no duplicate binders and the matched
    // value is discarded.
    let var = if var_name == "_" {
        var_local(&ctx.fresh_pattern_wildcard_name())
    } else {
        var_local(var_name)
    };
    PatternNode::make_var(var, ty).set_source(span)
}

fn parse_pattern_tuple(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_tuple);
    let span = Span::from_pair(&ctx.source, &pair);
    let pairs = pair.into_inner();
    let pats = pairs
        .map(|pair| parse_pattern_nounion(pair, ctx))
        .collect::<Vec<_>>();
    let tuple_size = pats.len();
    ctx.tuple_sizes.push(tuple_size as u32);
    PatternNode::make_struct(
        tycon(make_tuple_name_abs(tuple_size as u32)),
        pats.iter()
            .enumerate()
            .map(|(i, pat)| (i.to_string(), pat.clone()))
            .collect(),
    )
    .set_source(span)
}

fn parse_pattern_struct(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_struct);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.clone().into_inner();
    let tycon_pair = pairs.next().unwrap();
    let tycon_span = Span::from_pair(&ctx.source, &tycon_pair);
    let tycon = parse_tycon(tycon_pair, ctx);
    let mut field_to_pats = vec![];
    let mut has_rest = false;
    for pair in pairs {
        if pair.as_rule() == Rule::pattern_struct_rest {
            has_rest = true;
        } else {
            field_to_pats.push(parse_pattern_struct_field(pair, ctx));
        }
    }
    PatternNode::make_struct_with_srcs(tycon, field_to_pats, has_rest)
        .set_source(span)
        .set_aux_src(tycon_span)
}

/// Parses a field of a struct pattern into its name, where it is written, and its sub-pattern. A
/// field written as its name alone, `x`, is given the sub-pattern `x`, which binds the variable its
/// name writes.
fn parse_pattern_struct_field(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> (Name, Option<FieldSrc>, Arc<PatternNode>) {
    assert_eq!(pair.as_rule(), Rule::pattern_struct_field);
    let mut pairs = pair.into_inner();
    let name_pair = pairs.next().unwrap();
    let name_span = Span::from_pair(&ctx.source, &name_pair);
    let name = name_pair.as_str().to_string();
    let (pat, is_shorthand) = match pairs.next() {
        Some(pat_pair) => (parse_pattern_nounion(pat_pair, ctx), false),
        None => (make_pattern_var(&name, None, name_span.clone(), ctx), true),
    };
    let field_src = FieldSrc {
        name_src: name_span,
        is_shorthand,
    };
    (name, Some(field_src), pat)
}

fn parse_pattern_union(pair: Pair<Rule>, ctx: &mut ParseContext) -> Arc<PatternNode> {
    assert_eq!(pair.as_rule(), Rule::pattern_union);
    let span = Span::from_pair(&ctx.source, &pair);
    let mut pairs = pair.into_inner();
    let mut names = vec![];
    while pairs.peek().unwrap().as_rule() == Rule::capital_name {
        names.push(pairs.next().unwrap().as_str().to_string());
    }
    let pair = pairs.next().unwrap();
    assert_eq!(pair.as_rule(), Rule::type_field_name);
    let variant_span = Span::from_pair(&ctx.source, &pair);
    let variant = FullName::new(&NameSpace::new(names), pair.as_str());
    let pat = if let Some(pair) = pairs.next() {
        parse_pattern_nounion(pair, ctx)
    } else {
        PatternNode::make_struct(tycon(make_tuple_name_abs(0 as u32)), vec![])
    };
    PatternNode::make_union_with_span(variant, Some(variant_span), pat).set_source(span)
}

fn parse_import_statement(pair: Pair<Rule>, ctx: &mut ParseContext) -> ImportStatement {
    assert_eq!(pair.as_rule(), Rule::import_statement);
    let span = Span::from_pair(&ctx.source, &pair);
    let pair = pair.into_inner().next().unwrap();
    assert_eq!(pair.as_rule(), Rule::importee);
    let mut importee_pairs = pair.into_inner();
    let module_pair = importee_pairs.next().unwrap();
    let module_span = Span::from_pair(&ctx.source, &module_pair);
    let module = ctx.compiled_module_name(module_pair.as_str());
    let mut stmt = ImportStatement {
        importer: ctx.module_name.clone(),
        module_name: module,
        module_span: Some(module_span.clone()),
        items: vec![ImportTreeNode::Any(Some(module_span))],
        hiding: vec![],
        source: Some(span),
        implicit: false,
    };
    for pair in importee_pairs {
        match pair.as_rule() {
            Rule::import_items_positive => {
                stmt.items = parse_import_items_positive(pair, ctx);
            }
            Rule::import_items_negative => {
                stmt.hiding = parse_import_items_negative(pair, ctx);
            }
            _ => unreachable!(),
        }
    }
    stmt
}

fn parse_import_items_positive(pair: Pair<Rule>, ctx: &mut ParseContext) -> Vec<ImportTreeNode> {
    assert_eq!(pair.as_rule(), Rule::import_items_positive);
    let pair = pair.into_inner().next().unwrap();
    parse_import_items(pair, ctx)
}

fn parse_import_items_negative(pair: Pair<Rule>, ctx: &mut ParseContext) -> Vec<ImportTreeNode> {
    assert_eq!(pair.as_rule(), Rule::import_items_negative);
    let pair = pair.into_inner().next().unwrap();
    parse_import_items(pair, ctx)
}

fn parse_import_items(pair: Pair<Rule>, ctx: &mut ParseContext) -> Vec<ImportTreeNode> {
    assert!(pair.as_rule() == Rule::import_items);
    pair.into_inner()
        .map(|pair| parse_import_item_node(pair, ctx))
        .collect()
}

fn parse_import_item_node(pair: Pair<Rule>, ctx: &mut ParseContext) -> ImportTreeNode {
    assert_eq!(pair.as_rule(), Rule::import_item_node);
    let pair = pair.into_inner().next().unwrap();
    let span = Span::from_pair(&ctx.source, &pair);
    match pair.as_rule() {
        Rule::import_item_any => ImportTreeNode::Any(Some(span)),
        Rule::import_item_symbol => ImportTreeNode::Symbol(pair.as_str().to_string(), Some(span)),
        Rule::import_item_capital_item => {
            let mut pairs = pair.into_inner();
            let capital_name = pairs.next().unwrap().as_str().to_string();
            if let Some(pair) = pairs.next() {
                ImportTreeNode::NameSpace(capital_name, parse_import_items(pair, ctx), Some(span))
            } else {
                ImportTreeNode::TypeOrTrait(capital_name, Some(span))
            }
        }
        _ => unreachable!(),
    }
}

/// The import statements a `file_only_import_statements` pair holds, each imported into the module
/// the pair declares.
fn parse_import_statements(
    pair: Pair<Rule>,
    ctx: &mut ParseContext,
) -> Result<Vec<ImportStatement>, Errors> {
    assert_eq!(pair.as_rule(), Rule::file_only_import_statements);
    let mut pairs = pair.into_inner();
    let mod_info = parse_module_defn(pairs.next().unwrap(), ctx);
    ctx.module_name = mod_info.name;
    let import_stmts = pairs
        .filter_map(|pair| match pair.as_rule() {
            Rule::import_statement => Some(parse_import_statement(pair, ctx)),
            // The literals read outside the statements, and the end of the source.
            Rule::expr_string_lit | Rule::expr_u8_lit | Rule::EOI => None,
            rule => unreachable!("{:?} between import statements", rule),
        })
        .collect();
    Ok(import_stmts)
}

/// The prose a parse error uses for a grammar rule it expected. A rule the table leaves out is
/// written as its own name, which the reader of a Fix program has no way to look up.
///
/// The words of the rules expected at one position are joined with ` or `, so each reads as
/// one alternative of `Expected ...`.
fn rule_to_string(r: &Rule) -> String {
    fn join_by_or(tokens: &[&str]) -> String {
        tokens
            .iter()
            .map(|s| "`".to_string() + s + "`")
            .collect::<Vec<_>>()
            .join(" or ")
    }
    match r {
        Rule::EOI => "end-of-input".to_string(),
        Rule::expr_number_lit => "number literal".to_string(),
        Rule::u8_lit_char => "an ASCII character or an escape sequence such as `\\'`".to_string(),
        Rule::string_char => "a character or an escape sequence such as `\\n`".to_string(),
        Rule::expr_bool_lit => "boolean".to_string(),
        Rule::expr_nlr => "expression".to_string(),
        Rule::expr_unary => "expression".to_string(),
        Rule::name => "name".to_string(),
        Rule::type_field_name => "field or variant name".to_string(),
        Rule::pattern_struct_rest => "`_`".to_string(),
        Rule::in_of_let => "`in` or `;`".to_string(),
        Rule::eq_of_let => "`=`".to_string(),
        Rule::type_expr => "type".to_string(),
        Rule::arg_list => "list of arguments".to_string(),
        Rule::operator_mul => "`*`".to_string(),
        Rule::operator_plus => "`+`".to_string(),
        Rule::operator_and => "`&&`".to_string(),
        Rule::operator_or => "`||`".to_string(),
        Rule::type_nlr => "type".to_string(),
        Rule::operator_composition => join_by_or(&["<<", ">>"]),
        Rule::operator_cmp => join_by_or(&["==", "!=", "<=", ">=", "<", ">"]),
        Rule::trait_impl => "`impl`".to_string(),
        Rule::import_statement => "`import`".to_string(),
        Rule::module_defn => "module definition".to_string(),
        Rule::import_items_positive => "`::`".to_string(),
        Rule::import_items_negative => "`hiding`".to_string(),
        Rule::semicolon => "`;`".to_string(),
        Rule::comma_ => ",".to_string(),
        Rule::export_symbol => "FFI_EXPORT".to_string(),
        Rule::global_defns => "definitions".to_string(),
        Rule::exported_c_function_name => "C function name".to_string(),
        Rule::operator_and_then => "`;;`".to_string(),
        Rule::match_arrow => "`=>`".to_string(),
        Rule::double_colon => "`::`".to_string(),
        _ => format!("{:?}", r),
    }
}

/// The error reporting the parse error `e` of `source_code`, the text of `src`: the rules pest expected,
/// at the position it failed at.
fn message_parse_error(e: PestError<Rule>, src: &SourceFile, source_code: &str) -> Error {
    let mut msg: String = Default::default();

    // Show error content.
    msg += "Expected ";
    match &e.variant {
        ErrorVariant::ParsingError {
            positives,
            negatives,
        } => {
            fn concat_words(words: Vec<String>, sep: &str) -> String {
                let mut msg = String::from("");
                for (i, word) in words.iter().enumerate() {
                    let i = i as i32;
                    msg += word;
                    if i <= words.len() as i32 - 2 {
                        msg += &format!(" {} ", sep);
                    }
                }
                msg
            }
            if positives.len() > 0 {
                let words: Vec<String> = positives.iter().map(rule_to_string).collect();
                msg += &concat_words(words, "or");
                if negatives.len() > 0 {
                    msg += " and ";
                }
                msg += ".";
            }
        }
        ErrorVariant::CustomError { message: _ } => unreachable!(),
    };

    // Create span (source location).
    let span = match e.location {
        InputLocation::Pos(s) => Span {
            input: src.clone(),
            start: s,
            end: min(s + 1, source_code.len()),
        },
        InputLocation::Span((s, e)) => Span {
            input: src.clone(),
            start: s,
            end: e,
        },
    };

    Error::from_msg_srcs(msg, &[&Some(span)])
}
