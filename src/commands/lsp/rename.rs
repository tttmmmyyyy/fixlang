//! LSP "Rename Symbol" implementation.
//!
//! Renames every occurrence the occurrence index (`occurrences`) lists for the symbol at the
//! cursor: a local variable, a global value, a type or a type alias, a trait or a trait alias, an
//! associated type, a struct field or a union variant. Renaming a struct or a union also moves the
//! namespace of the accessors the compiler defines for it. Rename is refused on a stale buffer, on a
//! symbol declared outside the project, on an accessor the compiler defines, and on a module.

use super::occurrences::{
    classify_child, classify_namespace_children, occurrence_at, occurrence_index, occurrences_of,
    NamespaceClassification, Occurrence, OccurrenceIndex, ShorthandRole, Symbol,
};
use super::server::{
    run_diagnostics, send_response, DiagnosticsResult, LatestContent, ResponseError,
};
use super::util::{get_current_dir, path_to_uri, resolve_source_pos, span_to_range};
use crate::ast::import::{ImportOrigin, ImportStatement, ImportTreeNode};
use crate::ast::name::{Name, NameSpace};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Arc;
use crate::ast::program::Program;
use crate::ast::typedecl::TypeDeclValue;
use crate::ast::name::FullName;
use crate::ast::traits::TraitId;
use crate::ast::types::{AssocType, TyCon};
use crate::elaboration::typecheckcache::SharedTypeCheckCache;
use crate::misc::Set;
use crate::constants::{
    STRUCT_ACT_SYMBOL, STRUCT_GETTER_SYMBOL, STRUCT_MODIFIER_SYMBOL, STRUCT_SETTER_SYMBOL,
    UNION_AS_SYMBOL, UNION_IS_SYMBOL, UNION_MOD_SYMBOL,
};
use crate::misc::{to_absolute_path, Map};
use crate::parse::parser::{validate_token_str, TokenCategory};
use crate::parse::sourcefile::Span;
use lsp_types::{
    PrepareRenameResponse, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

/// Answers a `textDocument/prepareRename` request: whether the symbol at the cursor can be renamed.
///
/// LSP clients usually surface the result like this:
/// - `null` => "This element can't be renamed." (a generic, not-very-helpful message)
/// - `ResponseError { message }` => the message verbatim, in a popup
/// - `DefaultBehavior { true }` => proceed to the rename input box
///
/// So we use `ResponseError` whenever there is a clear, actionable reason to refuse (stale buffer,
/// external symbol, auto-method click). We keep `null` for a position that names nothing renameable
/// in the first place.
pub(super) fn handle_prepare_rename(
    id: u32,
    params: &TextDocumentPositionParams,
    diag: &DiagnosticsResult,
    uri_to_content: &Map<Uri, LatestContent>,
) {
    let program = &diag.program;

    // Stale-buffer check first: if the editor buffer has drifted from the AST the program was built
    // against, the position can land on the wrong name.
    if let Err(msg) = check_buffer_in_sync(&diag.user_source_contents, uri_to_content) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let Some(pos) = resolve_source_pos(params, program, uri_to_content) else {
        send_response(id, Ok::<_, ()>(None::<PrepareRenameResponse>));
        return;
    };
    let index = occurrence_index(program);
    let Some(target) = occurrence_at(&index.occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<PrepareRenameResponse>));
        return;
    };
    if matches!(target.symbol, Symbol::Module(_)) {
        send_response(id, Ok::<_, ()>(None::<PrepareRenameResponse>));
        return;
    }
    if let Err(msg) = check_rename_allowed(diag, &index, &target.symbol) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let resp = PrepareRenameResponse::DefaultBehavior {
        default_behavior: true,
    };
    send_response(id, Ok::<_, ()>(Some(resp)));
}

/// Answers a `textDocument/rename` request with the `WorkspaceEdit` that renames the symbol at the
/// cursor across the project, or with the error message the client shows when it cannot be renamed.
pub(super) fn handle_rename(
    id: u32,
    params: &RenameParams,
    diag: &DiagnosticsResult,
    uri_to_content: &Map<Uri, LatestContent>,
    typecheck_cache: SharedTypeCheckCache,
) {
    let program = &diag.program;
    let new_name = &params.new_name;

    // Stale-buffer check first (see handle_prepare_rename for reasoning).
    if let Err(msg) = check_buffer_in_sync(&diag.user_source_contents, uri_to_content) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let Some(pos) = resolve_source_pos(&params.text_document_position, program, uri_to_content)
    else {
        send_response(id, Ok::<_, ()>(None::<WorkspaceEdit>));
        return;
    };
    let index = occurrence_index(program);
    let Some(target) = occurrence_at(&index.occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<WorkspaceEdit>));
        return;
    };
    let symbol = &target.symbol;

    if matches!(symbol, Symbol::Module(_)) {
        let msg = "Renaming modules is not supported.";
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }
    if let Err(msg) = check_rename_allowed(diag, &index, symbol) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }
    if let Err(msg) = validate_token_str(new_name, token_category_for(symbol)) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let edits = rename_edits(program, &index.occurrences, symbol, new_name);
    if let Err(msg) = check_meanings_kept(diag, typecheck_cache, &index, symbol, new_name, &edits) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let Some(cdir) = get_current_dir() else {
        send_response(id, Ok::<_, ()>(None::<WorkspaceEdit>));
        return;
    };
    let workspace_edit = build_workspace_edit(edits, &cdir);
    send_response(id, Ok::<_, ()>(Some(workspace_edit)));
}

/// The edits that rename `symbol` to `new_name`: one per occurrence, and, for a struct or a union,
/// the import statements rebuilt where they import the type's accessors together with other items
/// of the namespace the type's name also names.
fn rename_edits(
    program: &Program,
    occurrences: &[Occurrence],
    symbol: &Symbol,
    new_name: &Name,
) -> Vec<(Span, String)> {
    let mut edits: Vec<(Span, String)> = occurrences_of(occurrences, symbol)
        .map(|occ| (occ.span.clone(), occurrence_text(occ, new_name)))
        .collect();
    if let Symbol::Type(tc) = symbol {
        if is_struct_or_union_type(program, tc) {
            let rebuilt = rebuild_mixed_imports_for_type(program, tc, new_name);
            // A rebuilt statement carries the edits inside it.
            edits.retain(|(span, _)| !rebuilt.iter().any(|(stmt, _)| stmt.includes(span)));
            edits.extend(rebuilt);
        }
    }
    edits
}

/// The text an edit writes over `occ` to rename what it refers to to `new_name`. A field written as
/// its name alone (`S { x }`) is written out with its value or its binder, so that the field and
/// the variable each keep the name the rename leaves them.
fn occurrence_text(occ: &Occurrence, new_name: &Name) -> String {
    let new_text = format!("{}{}", occ.prefix, new_name);
    let Some(role) = occ.shorthand else {
        return new_text;
    };
    let old_text = occ
        .span
        .input
        .string()
        .map(|content| content[occ.span.start..occ.span.end].to_string())
        .unwrap_or_default();
    match role {
        ShorthandRole::Field => field_written_with_value(&new_text, &old_text),
        ShorthandRole::Value => field_written_with_value(&old_text, &new_text),
    }
}

/// The text of a struct field written with its value or binder.
///
/// # Examples
/// `field_written_with_value("x", "a")` is `x: a`.
fn field_written_with_value(field: &Name, value: &Name) -> String {
    format!("{}: {}", field, value)
}

/// Refuses a rename of an accessor the compiler defines, of a symbol declared outside this
/// project's source files (those `fixproj.toml`'s `files` section lists), and of a symbol a name
/// the compiler could not resolve may refer to. The error is the message the client shows the
/// user.
///
/// For an accessor, the user renames the field or the variant itself instead, where they don't
/// have to think about whether the new name should include the `@`, `set_`, etc. prefix.
fn check_rename_allowed(
    diag: &DiagnosticsResult,
    index: &OccurrenceIndex,
    symbol: &Symbol,
) -> Result<(), String> {
    if let Symbol::Global(name) = symbol {
        let is_accessor = diag
            .program
            .global_values
            .get(name)
            .map_or(false, |gv| gv.compiler_defined_method);
        if is_accessor {
            return Err("Cannot rename an auto-generated accessor. \
                        Rename the field or variant declaration instead."
                .to_string());
        }
    }
    let declared_in_project = occurrences_of(&index.occurrences, symbol)
        .any(|occ| occ.is_declaration && is_in_project(diag, &occ.span));
    if !declared_in_project {
        return Err("Cannot rename a symbol defined outside this project.".to_string());
    }
    // A name outside the project's source files cannot refer to a symbol the project declares.
    let names = names_written_for(symbol);
    if let Some(unresolved) = index.unresolved.iter().find(|unresolved| {
        names.contains(&unresolved.name) && is_in_project(diag, &unresolved.span)
    }) {
        let span = &unresolved.span;
        let (line, col) = span.start_line_col();
        return Err(format!(
            "Cannot rename: `{}` at {}:{}:{} may refer to this symbol, but the errors around it \
             keep the compiler from telling what it refers to. Fix those errors first.",
            unresolved.name,
            span.input.file_path.display(),
            line,
            col
        ));
    }
    Ok(())
}

/// Whether `span` lies in one of the project's source files.
fn is_in_project(diag: &DiagnosticsResult, span: &Span) -> bool {
    to_absolute_path(&span.input.file_path)
        .map_or(false, |path| diag.user_source_contents.contains_key(&path))
}

/// The names a program writes to refer to `symbol`, each without the namespace written before it:
/// the symbol's name, and for a field or a variant, the names of the accessors the compiler defines
/// for it. A local variable has none to compare with an unresolved name, since a name a binder in
/// scope binds is resolved.
fn names_written_for(symbol: &Symbol) -> Vec<Name> {
    let with_prefixes = |name: &Name, prefixes: &[&str]| {
        prefixes
            .iter()
            .map(|prefix| format!("{}{}", prefix, name))
            .collect()
    };
    match symbol {
        Symbol::Local(_) | Symbol::Module(_) => vec![],
        Symbol::Global(name) => vec![name.name.clone()],
        Symbol::Type(tc) => vec![tc.name.name.clone()],
        Symbol::Trait(trait_id) => vec![trait_id.name.name.clone()],
        Symbol::AssocType(assoc_type) => vec![assoc_type.name.name.clone()],
        Symbol::Field(_, name) => with_prefixes(
            name,
            &[
                "",
                STRUCT_GETTER_SYMBOL,
                STRUCT_SETTER_SYMBOL,
                STRUCT_MODIFIER_SYMBOL,
                STRUCT_ACT_SYMBOL,
            ],
        ),
        Symbol::Variant(_, name) => with_prefixes(
            name,
            &["", UNION_AS_SYMBOL, UNION_IS_SYMBOL, UNION_MOD_SYMBOL],
        ),
    }
}

/// Refuses a rename whose edits would change what a name of the project refers to, or would add an
/// error: the edits are applied to the project's sources, the result is elaborated as a diagnostics
/// run does, and every name the project wrote before the rename has to refer, at the place the
/// edits move it to, to what it referred to before, with `symbol` itself renamed to `new_name`.
fn check_meanings_kept(
    diag: &DiagnosticsResult,
    typecheck_cache: SharedTypeCheckCache,
    index: &OccurrenceIndex,
    symbol: &Symbol,
    new_name: &Name,
    edits: &[(Span, String)],
) -> Result<(), String> {
    let moves = EditMoves::new(edits, &diag.user_source_contents)?;
    let renamed = RenamedSymbols {
        program: &diag.program,
        occurrences: &index.occurrences,
        target: symbol,
        new_name,
        moves: &moves,
    };
    let overrides = moves.edited_sources(&diag.user_source_contents);
    let after = catch_unwind(AssertUnwindSafe(|| {
        run_diagnostics(typecheck_cache, Arc::new(overrides))
    }))
    .map_err(|_| "Cannot rename: checking the program after the rename failed.".to_string())?;
    let after = after.map_err(|errs| {
        format!(
            "Cannot rename: the program would no longer compile: {}.",
            errs.messages()
        )
    })?;
    if after.error_count > diag.error_count {
        let first = after.program.deferred_errors.errors().next();
        return Err(format!(
            "Cannot rename: the program would have more errors: {}.",
            first.map_or(String::new(), |err| err.msg.trim_end_matches('.').to_string())
        ));
    }
    let after_index = occurrence_index(&after.program);
    let after_occurrences: Set<(PathBuf, usize, usize, Symbol)> = after_index
        .occurrences
        .iter()
        .map(|occ| {
            let span = &occ.span;
            (span.input.file_path.clone(), span.start, span.end, occ.symbol.clone())
        })
        .collect();
    for occ in &index.occurrences {
        if !is_in_project(diag, &occ.span) {
            continue;
        }
        let Some((start, end)) = moves.moved_span(&occ.span, occ.shorthand) else {
            // Written inside an import statement the rename writes anew.
            continue;
        };
        let expected = (
            occ.span.input.file_path.clone(),
            start,
            end,
            renamed.symbol_after(&occ.symbol),
        );
        if !after_occurrences.contains(&expected) {
            let (line, col) = occ.span.start_line_col();
            return Err(format!(
                "Cannot rename: after the rename, the name at {}:{}:{} would refer to something \
                 else.",
                occ.span.input.file_path.display(),
                line,
                col
            ));
        }
    }
    Ok(())
}

/// Where the edits of a rename move the text of each source file of the project.
struct EditMoves {
    /// The edits of each file, as the byte range each replaces and the text it writes there,
    /// ordered by position.
    edits: Map<PathBuf, Vec<(usize, usize, String)>>,
    /// The files the edits change, as their spans name them, by their absolute path.
    paths: Map<PathBuf, PathBuf>,
}

impl EditMoves {
    /// The moves of `edits`, each of which has to lie in one of `user_sources`.
    fn new(edits: &[(Span, String)], user_sources: &Map<PathBuf, String>) -> Result<Self, String> {
        let mut by_file: Map<PathBuf, Vec<(usize, usize, String)>> = Map::default();
        let mut paths = Map::default();
        for (span, text) in edits {
            let path = to_absolute_path(&span.input.file_path)
                .ok()
                .filter(|path| user_sources.contains_key(path))
                .ok_or_else(|| {
                    format!(
                        "Cannot rename: it would edit `{}`, which is not a source file of this \
                         project.",
                        span.input.file_path.display()
                    )
                })?;
            paths.insert(span.input.file_path.clone(), path.clone());
            by_file
                .entry(path)
                .or_default()
                .push((span.start, span.end, text.clone()));
        }
        for edits in by_file.values_mut() {
            edits.sort();
        }
        Ok(EditMoves {
            edits: by_file,
            paths,
        })
    }

    /// The text of every source file of the project with the edits applied, by absolute path.
    fn edited_sources(&self, user_sources: &Map<PathBuf, String>) -> Map<PathBuf, String> {
        let mut sources = user_sources.clone();
        for (path, edits) in &self.edits {
            let source = sources.get_mut(path).unwrap();
            for (start, end, text) in edits.iter().rev() {
                source.replace_range(*start..*end, text);
            }
        }
        sources
    }

    /// The byte range `span` covers after the edits. An occurrence the edits rewrite is found in the
    /// text the edit writes: for a field written as its name alone and written out as `field: value`,
    /// the field or the value as `shorthand` says. `None` for a span inside, or partly inside, an
    /// edit that it is not the whole of.
    fn moved_span(&self, span: &Span, shorthand: Option<ShorthandRole>) -> Option<(usize, usize)> {
        let Some(edits) = self
            .paths
            .get(&span.input.file_path)
            .and_then(|path| self.edits.get(path))
        else {
            return Some((span.start, span.end));
        };
        let mut shift: isize = 0;
        for (start, end, text) in edits {
            if *end <= span.start && (*start, *end) != (span.start, span.end) {
                shift += text.len() as isize - (*end - *start) as isize;
                continue;
            }
            if (*start, *end) == (span.start, span.end) {
                let new_start = (*start as isize + shift) as usize;
                let (offset, len) = match (shorthand, text.split_once(": ")) {
                    (Some(ShorthandRole::Field), Some((field, _))) => (0, field.len()),
                    (Some(ShorthandRole::Value), Some((field, value))) => {
                        (field.len() + 2, value.len())
                    }
                    _ => (0, text.len()),
                };
                return Some((new_start + offset, new_start + offset + len));
            }
            if *start < span.end {
                return None;
            }
            break;
        }
        let new_start = (span.start as isize + shift) as usize;
        Some((new_start, new_start + span.end - span.start))
    }
}

/// What each symbol is after `target` is renamed to `new_name`.
struct RenamedSymbols<'a> {
    program: &'a Program,
    occurrences: &'a [Occurrence],
    target: &'a Symbol,
    new_name: &'a Name,
    moves: &'a EditMoves,
}

impl<'a> RenamedSymbols<'a> {
    /// What `symbol` is after the rename: `target` itself under its new name, a field, an accessor,
    /// a member or an associated type under the new name of the type or the trait it belongs to,
    /// and a local variable identified by where its binder is written after the edits.
    fn symbol_after(&self, symbol: &Symbol) -> Symbol {
        if let Symbol::Local(binder) = symbol {
            let role = self
                .occurrences
                .iter()
                .find(|occ| occ.is_declaration && &occ.symbol == symbol)
                .and_then(|occ| occ.shorthand);
            return match self.moves.moved_span(binder, role) {
                Some((start, end)) => {
                    let mut moved = binder.clone();
                    moved.start = start;
                    moved.end = end;
                    Symbol::Local(moved)
                }
                None => symbol.clone(),
            };
        }
        if symbol == self.target {
            return self.renamed_target();
        }
        match (self.target, symbol) {
            (Symbol::Type(tc), Symbol::Field(owner, name)) if owner == tc => {
                Symbol::Field(self.renamed_tycon(tc), name.clone())
            }
            (Symbol::Type(tc), Symbol::Variant(owner, name)) if owner == tc => {
                Symbol::Variant(self.renamed_tycon(tc), name.clone())
            }
            (Symbol::Type(tc), Symbol::Global(name))
                if name.namespace == tc.name.to_namespace() && self.is_accessor(name) =>
            {
                Symbol::Global(FullName::new(&self.renamed_tycon(tc).name.to_namespace(), &name.name))
            }
            (Symbol::Trait(trait_id), Symbol::Global(name))
                if name.namespace == trait_id.name.to_namespace() =>
            {
                Symbol::Global(FullName::new(&self.renamed(&trait_id.name).to_namespace(), &name.name))
            }
            (Symbol::Trait(trait_id), Symbol::AssocType(assoc_type))
                if assoc_type.trait_id() == *trait_id =>
            {
                Symbol::AssocType(AssocType {
                    name: FullName::new(
                        &self.renamed(&trait_id.name).to_namespace(),
                        &assoc_type.name.name,
                    ),
                    src: None,
                })
            }
            (Symbol::Field(tc, field) | Symbol::Variant(tc, field), Symbol::Global(name))
                if name.namespace == tc.name.to_namespace() && self.is_accessor(name) =>
            {
                match name.name.strip_suffix(field.as_str()) {
                    Some(prefix) => Symbol::Global(FullName::new(
                        &name.namespace,
                        &format!("{}{}", prefix, self.new_name),
                    )),
                    None => symbol.clone(),
                }
            }
            _ => symbol.clone(),
        }
    }

    /// `target` under its new name.
    fn renamed_target(&self) -> Symbol {
        match self.target {
            Symbol::Local(_) => unreachable!("a local variable is renamed through its binder"),
            Symbol::Global(name) => Symbol::Global(self.renamed(name)),
            Symbol::Type(tc) => Symbol::Type(self.renamed_tycon(tc)),
            Symbol::Trait(trait_id) => {
                Symbol::Trait(TraitId::from_fullname(self.renamed(&trait_id.name)))
            }
            Symbol::AssocType(assoc_type) => Symbol::AssocType(AssocType {
                name: self.renamed(&assoc_type.name),
                src: None,
            }),
            Symbol::Field(tc, _) => Symbol::Field(tc.clone(), self.new_name.clone()),
            Symbol::Variant(tc, _) => Symbol::Variant(tc.clone(), self.new_name.clone()),
            Symbol::Module(_) => unreachable!("modules are not renamed"),
        }
    }

    /// `name` with its last name replaced by the new name.
    fn renamed(&self, name: &FullName) -> FullName {
        FullName::new(&name.namespace, self.new_name)
    }

    /// The type constructor `tc` under the new name.
    fn renamed_tycon(&self, tc: &TyCon) -> TyCon {
        TyCon::new(self.renamed(&tc.name))
    }

    /// Whether `name` is an accessor the compiler defines.
    fn is_accessor(&self, name: &FullName) -> bool {
        self.program
            .global_values
            .get(name)
            .map_or(false, |gv| gv.compiler_defined_method)
    }
}

/// Whether `tc` is declared by a struct or a union definition, which gives it a namespace of
/// accessors the compiler defines.
fn is_struct_or_union_type(program: &Program, tc: &TyCon) -> bool {
    program
        .type_defns
        .iter()
        .find(|td| td.tycon() == *tc)
        .map_or(false, |td| {
            matches!(td.value, TypeDeclValue::Struct(_) | TypeDeclValue::Union(_))
        })
}

/// The grammar token category a new name for `symbol` must satisfy.
fn token_category_for(symbol: &Symbol) -> TokenCategory {
    match symbol {
        Symbol::Local(_) | Symbol::Global(_) => TokenCategory::Name,
        Symbol::Type(_) | Symbol::Trait(_) | Symbol::AssocType(_) | Symbol::Module(_) => {
            TokenCategory::CapitalName
        }
        Symbol::Field(_, _) | Symbol::Variant(_, _) => TokenCategory::TypeFieldName,
    }
}

/// Groups `(Span, new_text)` pairs by URI and produces a `WorkspaceEdit`. Spans whose paths cannot
/// be converted to URIs are dropped.
fn build_workspace_edit(edits: Vec<(Span, String)>, cdir: &PathBuf) -> WorkspaceEdit {
    let mut by_uri: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for (span, new_text) in edits {
        let uri = match path_to_uri(&cdir.join(&span.input.file_path)) {
            Ok(u) => u,
            Err(_) => continue,
        };
        let range = span_to_range(&span);
        by_uri
            .entry(uri)
            .or_default()
            .push(TextEdit { range, new_text });
    }
    for edits in by_uri.values_mut() {
        edits.sort_by(|a, b| (a.range.start, a.range.end).cmp(&(b.range.start, b.range.end)));
    }
    WorkspaceEdit {
        changes: Some(by_uri),
        document_changes: None,
        change_annotations: None,
    }
}

/// The edits that rebuild each import statement written in source that imports, under the
/// namespace the struct or union `tc` names, both accessors the compiler defines for `tc` and other
/// items. Renaming the type moves the accessors to the namespace of the new name and leaves the
/// other items where they are, so such a statement is written again with the accessors under
/// `new_name` and the other items under the old name. Each edit replaces a whole statement.
fn rebuild_mixed_imports_for_type(
    program: &Program,
    tc: &TyCon,
    new_name: &Name,
) -> Vec<(Span, String)> {
    let type_ns = tc.name.to_namespace();
    let mut rebuilt = vec![];
    for stmts in program.mod_to_import_stmts.values() {
        for stmt in stmts {
            if stmt.origin != ImportOrigin::Written {
                continue;
            }
            let Some(stmt_span) = &stmt.source else {
                continue;
            };
            let module_ns = NameSpace::new(vec![stmt.module_name.clone()]);
            let has_mixed = stmt
                .items
                .iter()
                .chain(stmt.hiding.iter())
                .any(|node| has_mixed_namespace(program, &type_ns, &module_ns, node));
            if !has_mixed {
                continue;
            }
            let mut new_stmt: ImportStatement = stmt.clone();
            rewrite_import_tree_for_type(program, &type_ns, new_name, &module_ns, &mut new_stmt.items);
            rewrite_import_tree_for_type(program, &type_ns, new_name, &module_ns, &mut new_stmt.hiding);
            rebuilt.push((stmt_span.clone(), new_stmt.stringify()));
        }
    }
    rebuilt
}

/// Whether `node`, written under `parent`, holds a namespace whose path is `type_ns` and whose
/// children are classified `Mixed`.
fn has_mixed_namespace(
    program: &Program,
    type_ns: &NameSpace,
    parent: &NameSpace,
    node: &ImportTreeNode,
) -> bool {
    let ImportTreeNode::NameSpace(name, children, _) = node else {
        return false;
    };
    let mut names = parent.names.clone();
    names.push(name.clone());
    let path = NameSpace::new(names);
    if &path == type_ns {
        return classify_namespace_children(program, &path, children)
            == NamespaceClassification::Mixed;
    }
    children
        .iter()
        .any(|child| has_mixed_namespace(program, type_ns, &path, child))
}

/// Rewrites an import tree in place for the rename of the type whose full name, read as a path, is
/// `type_ns`: an item naming the type is renamed, and a namespace whose path is `type_ns` is
/// renamed where its children all name accessors, or split in two where they are mixed.
fn rewrite_import_tree_for_type(
    program: &Program,
    type_ns: &NameSpace,
    new_name: &Name,
    parent: &NameSpace,
    nodes: &mut Vec<ImportTreeNode>,
) {
    let type_name = type_ns.names.last().unwrap();
    let type_parent = &type_ns.names[..type_ns.names.len() - 1];
    let mut new_nodes: Vec<ImportTreeNode> = Vec::with_capacity(nodes.len());
    for node in nodes.drain(..) {
        match node {
            ImportTreeNode::NameSpace(name, mut children, span) => {
                let mut names = parent.names.clone();
                names.push(name.clone());
                let path = NameSpace::new(names);
                if &path != type_ns {
                    rewrite_import_tree_for_type(program, type_ns, new_name, &path, &mut children);
                    new_nodes.push(ImportTreeNode::NameSpace(name, children, span));
                    continue;
                }
                match classify_namespace_children(program, &path, &children) {
                    NamespaceClassification::AllAuto => {
                        new_nodes.push(ImportTreeNode::NameSpace(new_name.clone(), children, span));
                    }
                    NamespaceClassification::AllUser => {
                        new_nodes.push(ImportTreeNode::NameSpace(name, children, span));
                    }
                    NamespaceClassification::Mixed => {
                        let (auto_children, user_children) =
                            split_children_auto_user(program, &path, children);
                        new_nodes.push(ImportTreeNode::NameSpace(
                            new_name.clone(),
                            auto_children,
                            None,
                        ));
                        if !user_children.is_empty() {
                            new_nodes.push(ImportTreeNode::NameSpace(name, user_children, None));
                        }
                    }
                }
            }
            ImportTreeNode::TypeOrTrait(name, span) => {
                if &name == type_name && parent.names == type_parent {
                    new_nodes.push(ImportTreeNode::TypeOrTrait(new_name.clone(), span));
                } else {
                    new_nodes.push(ImportTreeNode::TypeOrTrait(name, span));
                }
            }
            other @ (ImportTreeNode::Symbol(_, _) | ImportTreeNode::Any(_)) => {
                new_nodes.push(other);
            }
        }
    }
    *nodes = new_nodes;
}

/// Partitions the children of a namespace into those naming accessors the compiler defines and
/// those naming other items. A `*` naming both goes into each half.
fn split_children_auto_user(
    program: &Program,
    namespace_path: &NameSpace,
    children: Vec<ImportTreeNode>,
) -> (Vec<ImportTreeNode>, Vec<ImportTreeNode>) {
    let mut auto_children = vec![];
    let mut user_children = vec![];
    for child in children {
        let (auto, user) = classify_child(program, namespace_path, &child);
        if auto && user {
            auto_children.push(child.clone());
            user_children.push(child);
        } else if auto {
            auto_children.push(child);
        } else if user {
            user_children.push(child);
        }
    }
    (auto_children, user_children)
}

/// Compares each user source file's current content (from the editor buffer
/// if open, otherwise from disk) against the content recorded at
/// elaboration time. If any mismatch is found, returns an error message
/// suitable for surfacing to the user.
///
/// The check covers the whole project because rename touches AST spans in
/// every file, and any drift between the AST and a buffer can produce
/// silently corrupt edits.
fn check_buffer_in_sync(
    user_source_contents: &Map<PathBuf, String>,
    uri_to_content: &Map<Uri, LatestContent>,
) -> Result<(), String> {
    if user_source_contents.is_empty() {
        // The diagnostics thread didn't (or couldn't) record source
        // contents; treat that as "we don't know" and refuse rather than
        // produce edits we can't validate.
        return Err(
            "Cannot rename: source contents from the last build are not available. \
             Save the file and wait for diagnostics to refresh."
                .to_string(),
        );
    }

    // Collect (absolute path -> current buffer content) from `uri_to_content`
    // so we can look up by path below.
    let mut buffer_by_path: Map<PathBuf, String> = Map::default();
    for lc in uri_to_content.values() {
        if let Ok(abs) = to_absolute_path(&lc.path) {
            buffer_by_path.insert(abs, lc.content.clone());
        }
    }

    for (path, elaborated) in user_source_contents {
        let current_owned: String;
        let current: &str = if let Some(buf) = buffer_by_path.get(path) {
            buf.as_str()
        } else {
            // No editor buffer — read from disk.
            current_owned = fs::read_to_string(path).unwrap_or_default();
            current_owned.as_str()
        };

        if current != elaborated {
            return Err(format!(
                "Cannot rename: `{}` has been edited since the last successful build. \
                 Save the file and wait for diagnostics to refresh.",
                path.display()
            ));
        }
    }
    Ok(())
}

