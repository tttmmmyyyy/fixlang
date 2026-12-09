//! LSP "Rename Symbol" implementation.
//!
//! Renames every occurrence the occurrence index (`occurrences`) lists for the symbol at the
//! cursor: a local variable, a global value, a type or a type alias, a trait or a trait alias, an
//! associated type, a struct field or a union variant. Renaming a struct or a union also moves the
//! namespace of the accessors the compiler defines for it. Rename is refused on a stale buffer, on a
//! module, on an accessor the compiler defines, on a symbol declared outside the project, where a
//! name the compiler could not resolve may refer to the symbol, and where the edits would change
//! what a name refers to or add an error.

use super::occurrences::{
    classify_child, classify_namespace_children, occurrence_at, occurrence_index, occurrences_of,
    NamespaceClassification, Occurrence, OccurrenceIndex, ShorthandRole, Symbol,
};
use super::server::{
    run_diagnostics, send_response, DiagnosticsResult, LatestContent, ResponseError,
};
use super::util::{get_current_dir, path_to_uri, resolve_source_pos, span_to_range};
use crate::ast::import::{ImportOrigin, ImportStatement, ImportTreeNode};
use crate::ast::name::{FullName, Name, NameSpace};
use crate::ast::program::Program;
use crate::ast::traits::TraitId;
use crate::ast::types::{AssocType, TyCon};
use crate::constants::{
    MAIN_FUNCTION_NAME, MAIN_MODULE_NAME, STRUCT_ACCESSOR_PREFIXES, TEST_FUNCTION_NAME,
    TEST_MODULE_NAME, UNION_ACCESSOR_PREFIXES,
};
use crate::elaboration::typecheckcache::SharedTypeCheckCache;
use crate::misc::{to_absolute_path, Map, Set};
use crate::parse::parser::{validate_token_str, TokenCategory};
use crate::parse::sourcefile::Span;
use lsp_types::{
    PrepareRenameResponse, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
};
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::Arc;

/// Answers a `textDocument/prepareRename` request: whether the symbol at the cursor can be renamed.
///
/// LSP clients usually surface the result like this:
/// - `null` => "This element can't be renamed." (a generic, not-very-helpful message)
/// - `ResponseError { message }` => the message verbatim, in a popup
/// - `DefaultBehavior { true }` => proceed to the rename input box
///
/// So a refusal with a reason the user can act on, such as a stale buffer, a symbol declared outside
/// the project or an accessor the compiler defines, is answered with `ResponseError`, and a position
/// that names nothing that can be renamed with `null`.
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

    let edits = match rename_edits(
        program,
        &index.occurrences,
        symbol,
        new_name,
        &diag.user_source_contents,
    ) {
        Ok(edits) => edits,
        Err(msg) => {
            send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
            return;
        }
    };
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

/// One edit of a rename.
struct RenameEdit {
    /// The span the edit replaces.
    span: Span,
    /// The text the edit writes there.
    text: String,
    /// Where in `text` the edit writes each name the span wrote, each with the role its occurrences
    /// have at a field written as its name alone, or with `None` at any other span. `None` as a
    /// whole for an edit that writes an import statement anew, whose names are not tracked one by
    /// one.
    name_ranges: Option<Vec<(Option<ShorthandRole>, Range<usize>)>>,
}

/// The edits that rename `symbol` to `new_name`: one per occurrence, and, for a struct or a union,
/// the import statements rebuilt where they import the type's accessors together with other items
/// of the namespace the type's name also names. Refused where an edit would lie outside the
/// project's source files, which `user_sources` holds by absolute path.
fn rename_edits(
    program: &Program,
    occurrences: &[Occurrence],
    symbol: &Symbol,
    new_name: &Name,
    user_sources: &Map<PathBuf, String>,
) -> Result<Vec<RenameEdit>, String> {
    let mut edits: Vec<RenameEdit> = occurrences_of(occurrences, symbol)
        .map(|occ| {
            let source = source_of(user_sources, &occ.span).ok_or_else(|| {
                format!(
                    "Cannot rename: it would edit `{}`, which is not a source file of this \
                     project.",
                    occ.span.input.file_path.display()
                )
            })?;
            Ok(occurrence_edit(
                occ,
                &source[occ.span.start..occ.span.end],
                new_name,
            ))
        })
        .collect::<Result<_, String>>()?;
    if let Symbol::Type(tc) = symbol {
        if program.is_struct_or_union(tc) {
            let rebuilt = rebuild_mixed_imports_for_type(program, tc, new_name);
            // A rebuilt statement carries the edits inside it.
            edits.retain(|edit| !rebuilt.iter().any(|stmt| stmt.span.includes(&edit.span)));
            edits.extend(rebuilt);
        }
    }
    Ok(edits)
}

/// The text of the project's source file `span` lies in, as `user_sources` holds it by absolute
/// path.
fn source_of<'a>(user_sources: &'a Map<PathBuf, String>, span: &Span) -> Option<&'a String> {
    user_sources.get(&to_absolute_path(&span.input.file_path).ok()?)
}

/// The edit that renames what `occ` refers to to `new_name`. A field written as its name alone
/// (`S { x }`) is written out with its value or its binder, so that the field and the variable
/// each keep the name the rename leaves them.
///
/// # Arguments
/// * `old_text` — the text the source writes at `occ`.
fn occurrence_edit(occ: &Occurrence, old_text: &str, new_name: &Name) -> RenameEdit {
    let new_text = format!("{}{}", occ.prefix, new_name);
    let Some(role) = occ.shorthand else {
        return RenameEdit {
            span: occ.span.clone(),
            name_ranges: Some(vec![(None, 0..new_text.len())]),
            text: new_text,
        };
    };
    let old_text = old_text.to_string();
    let (field, value) = match role {
        ShorthandRole::Field => (new_text, old_text),
        ShorthandRole::Value => (old_text, new_text),
    };
    let text = field_written_with_value(&field, &value);
    let value_start = text.len() - value.len();
    RenameEdit {
        span: occ.span.clone(),
        name_ranges: Some(vec![
            (Some(ShorthandRole::Field), 0..field.len()),
            (Some(ShorthandRole::Value), value_start..text.len()),
        ]),
        text,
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
/// An accessor is renamed through its field or its variant, whose new name carries no prefix such
/// as `@` or `set_`.
fn check_rename_allowed(
    diag: &DiagnosticsResult,
    index: &OccurrenceIndex,
    symbol: &Symbol,
) -> Result<(), String> {
    if let Symbol::Global(name) = symbol {
        let is_accessor = diag.program.is_compiler_defined_method(name);
        if is_accessor {
            return Err("Cannot rename an auto-generated accessor. \
                        Rename the field or variant declaration instead."
                .to_string());
        }
    }
    if let Symbol::Global(name) = symbol {
        if let Some(runner) = runs_by_name(name) {
            return Err(format!(
                "Cannot rename `{}`: {} by this name.",
                name.to_string(),
                runner
            ));
        }
    }
    let declared_in_project = occurrences_of(&index.occurrences, symbol).any(|occ| {
        occ.declaration.is_some() && is_in_project(&diag.user_source_contents, &occ.span)
    });
    if !declared_in_project {
        return Err("Cannot rename a symbol defined outside this project.".to_string());
    }
    // A name outside the project's source files cannot refer to a symbol the project declares.
    // A part of the namespace written before a name may refer to the symbol too: the `S` of
    // `S::@x`.
    let names = names_written_for(symbol);
    if let Some(unresolved) = index.unresolved.iter().find(|unresolved| {
        let written = &unresolved.written;
        let may_refer = std::iter::once(&written.name)
            .chain(written.namespace.names.iter())
            .any(|name| names.contains(name));
        may_refer && is_in_project(&diag.user_source_contents, &unresolved.span)
    }) {
        let span = &unresolved.span;
        let (line, col) = span.start_line_col();
        return Err(format!(
            "Cannot rename: `{}` at {}:{}:{} may refer to this symbol, but the errors around it \
             keep the compiler from telling what it refers to. Fix those errors first.",
            unresolved.written.to_string(),
            span.input.file_path.display(),
            line,
            col
        ));
    }
    Ok(())
}

/// For a global value a `fix` command runs by its name, what runs it: `Main::main`, the entry
/// point of a program, and `Test::test`, which `fix test` runs as a test.
fn runs_by_name(name: &FullName) -> Option<&'static str> {
    if *name == FullName::from_strs(&[MAIN_MODULE_NAME], MAIN_FUNCTION_NAME) {
        Some("a program starts")
    } else if *name == FullName::from_strs(&[TEST_MODULE_NAME], TEST_FUNCTION_NAME) {
        Some("`fix test` runs it")
    } else {
        None
    }
}

/// Whether `span` lies in one of the project's source files, which `user_sources` holds by absolute
/// path.
fn is_in_project(user_sources: &Map<PathBuf, String>, span: &Span) -> bool {
    to_absolute_path(&span.input.file_path).is_ok_and(|path| user_sources.contains_key(&path))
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
        Symbol::Field(_, name) => {
            let mut names: Vec<Name> = with_prefixes(name, &STRUCT_ACCESSOR_PREFIXES);
            names.push(name.clone());
            names
        }
        Symbol::Variant(_, name) => with_prefixes(name, &UNION_ACCESSOR_PREFIXES),
    }
}

/// Refuses a rename whose edits would change what a name of the project refers to, or would add an
/// error. The edits are applied to the project's sources and the result is elaborated as a
/// diagnostics run does. Then the names the project writes after the rename have to be the names
/// it wrote before, each at the place the edits move it to and referring to what it referred to,
/// with `symbol` under `new_name`: a name that refers to something else, one that stops referring
/// to anything, and one that comes to refer to something are each refused.
fn check_meanings_kept(
    diag: &DiagnosticsResult,
    typecheck_cache: SharedTypeCheckCache,
    index: &OccurrenceIndex,
    symbol: &Symbol,
    new_name: &Name,
    edits: &[RenameEdit],
) -> Result<(), String> {
    let moves = EditMoves::new(edits);
    let renamed = RenamedSymbols {
        program: &diag.program,
        binder_roles: binder_shorthand_roles(&index.occurrences),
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
        let first = after
            .program
            .deferred_errors
            .errors()
            .next()
            .expect("`error_count` counts the errors `deferred_errors` holds");
        return Err(format!(
            "Cannot rename: the program would have more errors: {}.",
            first.msg.trim_end_matches('.')
        ));
    }

    /// An occurrence as the comparison reads it: the file, the byte range and the symbol.
    type Key = (PathBuf, usize, usize, Symbol);
    let mut expected: Map<Key, &Span> = Map::default();
    for occ in index
        .occurrences
        .iter()
        .filter(|occ| is_in_project(&diag.user_source_contents, &occ.span))
    {
        // A name in an import statement the rename writes anew is not followed.
        if let Some((start, end)) = moves.moved_range(&occ.span, occ.shorthand) {
            let path = occ.span.input.file_path.clone();
            let key = (path, start, end, renamed.symbol_after(&occ.symbol));
            expected.insert(key, &occ.span);
        }
    }
    let mut found: Set<Key> = Set::default();
    for occ in occurrence_index(&after.program).occurrences.iter() {
        let span = &occ.span;
        if !is_in_project(&diag.user_source_contents, span) || moves.is_in_rebuilt_import(span) {
            continue;
        }
        let key = (
            span.input.file_path.clone(),
            span.start,
            span.end,
            occ.symbol.clone(),
        );
        if !expected.contains_key(&key) {
            // A name that refers to something it did not refer to before.
            return Err(meaning_changed_message(span));
        }
        found.insert(key);
    }
    match expected.iter().find(|(key, _)| !found.contains(*key)) {
        // A name that no longer refers to what it referred to before.
        Some((_, span)) => Err(meaning_changed_message(span)),
        None => Ok(()),
    }
}

/// The message refusing a rename after which the name written at `span` would refer to something
/// else.
fn meaning_changed_message(span: &Span) -> String {
    let (line, col) = span.start_line_col();
    format!(
        "Cannot rename: after the rename, the name at {}:{}:{} would refer to something else.",
        span.input.file_path.display(),
        line,
        col
    )
}

/// Where the edits of a rename move the text of each source file of the project.
struct EditMoves<'a> {
    /// The edits of each file, ordered by position.
    edits: Map<PathBuf, Vec<&'a RenameEdit>>,
}

impl<'a> EditMoves<'a> {
    /// The moves of `edits`, each of which has to lie in a source file of the project.
    fn new(edits: &'a [RenameEdit]) -> Self {
        let mut by_file: Map<PathBuf, Vec<&RenameEdit>> = Map::default();
        for edit in edits {
            by_file
                .entry(edit.span.input.file_path.clone())
                .or_default()
                .push(edit);
        }
        for edits in by_file.values_mut() {
            edits.sort_by_key(|edit| edit.span.start);
        }
        EditMoves { edits: by_file }
    }

    /// The text of every source file of the project with the edits applied, by absolute path.
    fn edited_sources(&self, user_sources: &Map<PathBuf, String>) -> Map<PathBuf, String> {
        let mut sources = user_sources.clone();
        for (file, edits) in &self.edits {
            let source = sources.get_mut(&to_absolute_path(file).unwrap()).unwrap();
            for edit in edits.iter().rev() {
                source.replace_range(edit.span.start..edit.span.end, &edit.text);
            }
        }
        sources
    }

    /// How far the edits of `file` written before byte `pos` move it.
    fn shift_before(&self, file: &PathBuf, pos: usize) -> isize {
        self.edits.get(file).map_or(0, |edits| {
            edits
                .iter()
                .filter(|edit| edit.span.end <= pos && edit.span.start < pos)
                .map(|edit| edit.text.len() as isize - (edit.span.end - edit.span.start) as isize)
                .sum()
        })
    }

    /// The byte range `span` covers after the edits. A name an edit writes anew is found where the
    /// edit writes it: at a field written as its name alone, the field or the value as `shorthand`
    /// says. `None` for a span inside an import statement an edit writes anew.
    fn moved_range(&self, span: &Span, shorthand: Option<ShorthandRole>) -> Option<(usize, usize)> {
        let file = &span.input.file_path;
        let start = (span.start as isize + self.shift_before(file, span.start)) as usize;
        let edits = self.edits.get(file).map_or(&[][..], Vec::as_slice);
        match edits.iter().find(|edit| edit.span.includes(span)) {
            None => Some((start, start + span.end - span.start)),
            Some(edit) => {
                let names = edit.name_ranges.as_ref()?;
                assert!(
                    edit.span == *span,
                    "an edit renaming a name replaces the name whole"
                );
                let (_, range) = names.iter().find(|(role, _)| *role == shorthand)?;
                Some((start + range.start, start + range.end))
            }
        }
    }

    /// Whether `span`, a span of the program after the edits, lies in an import statement an edit
    /// writes anew.
    fn is_in_rebuilt_import(&self, span: &Span) -> bool {
        let file = &span.input.file_path;
        self.edits.get(file).map_or(false, |edits| {
            edits
                .iter()
                .filter(|edit| edit.name_ranges.is_none())
                .any(|edit| {
                    let start = (edit.span.start as isize
                        + self.shift_before(file, edit.span.start))
                        as usize;
                    start <= span.start && span.end <= start + edit.text.len()
                })
        })
    }
}

/// The binder of each local variable that a struct pattern writes as a field's name alone
/// (`S { x }`), by the span of the binder, with the role the binder's occurrence has there.
fn binder_shorthand_roles(occurrences: &[Occurrence]) -> Map<Span, ShorthandRole> {
    occurrences
        .iter()
        .filter_map(|occ| match (&occ.symbol, occ.declaration, occ.shorthand) {
            (Symbol::Local(binder), Some(_), Some(role)) => Some((binder.clone(), role)),
            _ => None,
        })
        .collect()
}

/// What each symbol is after `target` is renamed to `new_name`.
struct RenamedSymbols<'a> {
    /// The program before the rename.
    program: &'a Program,
    /// For each binder a struct pattern writes as a field's name alone, by the span of the binder
    /// before the rename, the role the binder's occurrence has there.
    binder_roles: Map<Span, ShorthandRole>,
    /// The symbol the rename renames.
    target: &'a Symbol,
    /// The name `target` is renamed to.
    new_name: &'a Name,
    /// Where the edits of the rename move the text.
    moves: &'a EditMoves<'a>,
}

impl<'a> RenamedSymbols<'a> {
    /// What `symbol` is after the rename: `target` itself under its new name, a field, an accessor,
    /// a member or an associated type under the new name of the type or the trait it belongs to,
    /// and a local variable identified by where its binder is written after the edits.
    fn symbol_after(&self, symbol: &Symbol) -> Symbol {
        if let Symbol::Local(binder) = symbol {
            let role = self.binder_roles.get(binder).copied();
            return match self.moves.moved_range(binder, role) {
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
                if name.namespace == tc.name.to_namespace()
                    && self.program.is_compiler_defined_method(name) =>
            {
                Symbol::Global(FullName::new(
                    &self.renamed_tycon(tc).name.to_namespace(),
                    &name.name,
                ))
            }
            (Symbol::Trait(trait_id), Symbol::Global(name))
                if self.is_member_of(trait_id, name) =>
            {
                Symbol::Global(FullName::new(
                    &self.renamed(&trait_id.name).to_namespace(),
                    &name.name,
                ))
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
            (Symbol::Field(tc, field) | Symbol::Variant(tc, field), Symbol::Global(name)) => {
                match self.program.field_of_accessor(name) {
                    Some(accessed) if &accessed.tycon == tc && &accessed.field == field => {
                        Symbol::Global(FullName::new(
                            &name.namespace,
                            &format!("{}{}", accessed.prefix, self.new_name),
                        ))
                    }
                    _ => symbol.clone(),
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

    /// Whether `name` is a member of the trait `trait_id`. A namespace named after a trait can hold
    /// other values, which stay where they are when the trait is renamed.
    fn is_member_of(&self, trait_id: &TraitId, name: &FullName) -> bool {
        name.namespace == trait_id.name.to_namespace()
            && self
                .program
                .trait_env
                .traits
                .get(trait_id)
                .is_some_and(|trait_defn| trait_defn.members.iter().any(|m| m.name == name.name))
    }

    /// The type constructor `tc` under the new name.
    fn renamed_tycon(&self, tc: &TyCon) -> TyCon {
        TyCon::new(self.renamed(&tc.name))
    }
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

/// The `WorkspaceEdit` making `edits`, grouped by the URI of the file each changes. An edit whose
/// path cannot be converted to a URI is dropped.
fn build_workspace_edit(edits: Vec<RenameEdit>, cdir: &PathBuf) -> WorkspaceEdit {
    let mut by_uri: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
    for RenameEdit {
        span,
        text: new_text,
        name_ranges: _,
    } in edits
    {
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
) -> Vec<RenameEdit> {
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
            rewrite_import_tree_for_type(
                program,
                &type_ns,
                new_name,
                &module_ns,
                &mut new_stmt.items,
            );
            rewrite_import_tree_for_type(
                program,
                &type_ns,
                new_name,
                &module_ns,
                &mut new_stmt.hiding,
            );
            rebuilt.push(RenameEdit {
                span: stmt_span.clone(),
                text: new_stmt.stringify(),
                name_ranges: None,
            });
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
