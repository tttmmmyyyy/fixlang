//! LSP "Rename Symbol" implementation.
//!
//! Renames every occurrence the occurrence index (`occurrences`) lists for the symbol at the
//! cursor: a local variable, a global value, a type or a type alias, a trait or a trait alias, an
//! associated type, a struct field or a union variant. Renaming a struct or a union also moves the
//! namespace of the accessors the compiler defines for it. Rename is refused on a stale buffer, on a
//! symbol declared outside the project, on an accessor the compiler defines, and on a module.

use super::occurrences::{
    classify_child, classify_namespace_children, occurrence_at, occurrences, occurrences_of,
    NamespaceClassification, Occurrence, ShorthandRole, Symbol,
};
use super::server::{send_response, DiagnosticsResult, LatestContent, ResponseError};
use super::util::{get_current_dir, path_to_uri, resolve_source_pos, span_to_range};
use crate::ast::import::{ImportOrigin, ImportStatement, ImportTreeNode};
use crate::ast::name::{Name, NameSpace};
use crate::ast::program::Program;
use crate::ast::typedecl::TypeDeclValue;
use crate::ast::types::TyCon;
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
    let occurrences = occurrences(program);
    let Some(target) = occurrence_at(&occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<PrepareRenameResponse>));
        return;
    };
    if matches!(target.symbol, Symbol::Module(_)) {
        send_response(id, Ok::<_, ()>(None::<PrepareRenameResponse>));
        return;
    }
    if let Err(msg) = check_rename_allowed(diag, &occurrences, &target.symbol) {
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
    let occurrences = occurrences(program);
    let Some(target) = occurrence_at(&occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<WorkspaceEdit>));
        return;
    };
    let symbol = &target.symbol;

    if matches!(symbol, Symbol::Module(_)) {
        let msg = "Renaming modules is not supported.";
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }
    if let Err(msg) = check_rename_allowed(diag, &occurrences, symbol) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }
    if let Err(msg) = validate_token_str(new_name, token_category_for(symbol)) {
        send_response(id, Err::<(), _>(ResponseError::invalid_request(msg)));
        return;
    }

    let edits = rename_edits(program, &occurrences, symbol, new_name);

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

/// Refuses a rename of an accessor the compiler defines, and of a symbol declared outside this
/// project's source files (those `fixproj.toml`'s `files` section lists). The error is the message
/// the client shows the user.
///
/// For an accessor, the user renames the field or the variant itself instead, where they don't
/// have to think about whether the new name should include the `@`, `set_`, etc. prefix.
fn check_rename_allowed(
    diag: &DiagnosticsResult,
    occurrences: &[Occurrence],
    symbol: &Symbol,
) -> Result<(), &'static str> {
    if let Symbol::Global(name) = symbol {
        let is_accessor = diag
            .program
            .global_values
            .get(name)
            .map_or(false, |gv| gv.compiler_defined_method);
        if is_accessor {
            return Err("Cannot rename an auto-generated accessor. \
                        Rename the field or variant declaration instead.");
        }
    }
    let declared_in_project = occurrences_of(occurrences, symbol)
        .filter(|occ| occ.is_declaration)
        .any(|occ| {
            to_absolute_path(&occ.span.input.file_path)
                .map_or(false, |path| diag.user_source_contents.contains_key(&path))
        });
    if !declared_in_project {
        return Err("Cannot rename a symbol defined outside this project.");
    }
    Ok(())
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

