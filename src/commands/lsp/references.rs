//! This module implements "Find All References" and "Call Hierarchy" LSP features.

use super::occurrences::{occurrence_at, occurrence_index, occurrences_of};
use super::server::{send_response, LatestContent};
use super::util::{get_current_dir, path_to_uri, resolve_source_pos, span_to_range, spans_to_locations};
use crate::ast::name::FullName;
use crate::ast::program::{EndNode, Program, SymbolExpr};
use crate::misc::Map;
use crate::parse::sourcefile::Span;
use lsp_types::{
    CallHierarchyIncomingCall, CallHierarchyIncomingCallsParams, CallHierarchyItem,
    CallHierarchyOutgoingCall, CallHierarchyOutgoingCallsParams, CallHierarchyPrepareParams,
    ReferenceParams, SymbolKind,
};

/// Answers a `textDocument/references` request with every place the program writes the name at the
/// cursor refers to.
pub(super) fn handle_references(
    id: u32,
    params: &ReferenceParams,
    program: &Program,
    uri_to_content: &Map<lsp_types::Uri, LatestContent>,
) {
    let Some(pos) = resolve_source_pos(&params.text_document_position, program, uri_to_content)
    else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    let occurrences = occurrence_index(program).occurrences;
    let Some(target) = occurrence_at(&occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    let include_declaration = params.context.include_declaration;
    let mut spans: Vec<Span> = occurrences_of(&occurrences, &target.symbol)
        .filter(|occ| include_declaration || !occ.is_declaration)
        .map(|occ| occ.span.clone())
        .collect();
    spans.sort();
    spans.dedup();

    let Some(cdir) = get_current_dir() else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    send_response(id, Ok::<_, ()>(spans_to_locations(spans, &cdir)));
}

/// The uses of the global value `target` in `expr`, each as the span of the name alone, leaving out
/// the namespace written before it.
fn collect_symbol_expr_var_refs(expr: &SymbolExpr, target: &FullName, refs: &mut Vec<Span>) {
    expr.walk_var_uses(&mut |var, node| {
        if &var.name == target {
            if let Some(span) = node.var_name_src() {
                refs.push(span.clone());
            }
        }
    });
}

/// Handle "textDocument/prepareCallHierarchy" method.
pub(super) fn handle_call_hierarchy_prepare(
    id: u32,
    params: &CallHierarchyPrepareParams,
    program: &Program,
    uri_to_content: &Map<lsp_types::Uri, LatestContent>,
) {
    // Resolve the cursor into a source position, then look up the AST node.
    let Some(pos) = resolve_source_pos(
        &params.text_document_position_params,
        program,
        uri_to_content,
    ) else {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyItem>>));
        return;
    };
    let Some(node) = program.find_node_at(&pos) else {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyItem>>));
        return;
    };

    // Only support call hierarchy for global values (functions).
    let full_name = match &node {
        EndNode::Expr(var, _) if var.name.is_global() => var.name.clone(),
        EndNode::ValueDecl(name) => name.clone(),
        _ => {
            send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyItem>>));
            return;
        }
    };

    let item = create_call_hierarchy_item(&full_name, program);
    match item {
        Some(item) => send_response(id, Ok::<_, ()>(vec![item])),
        None => send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyItem>>)),
    }
}

/// Handle "callHierarchy/incomingCalls" method.
pub(super) fn handle_call_hierarchy_incoming(
    id: u32,
    params: &CallHierarchyIncomingCallsParams,
    program: &Program,
) {
    // Extract the target function name from the CallHierarchyItem data.
    let target_name = match &params.item.data {
        Some(data) => {
            let name: Result<String, _> = serde_json::from_value(data.clone());
            match name {
                Ok(s) => FullName::parse(&s),
                Err(_) => None,
            }
        }
        None => None,
    };

    if target_name.is_none() {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyIncomingCall>>));
        return;
    }
    let target_name = target_name.unwrap();

    let mut incoming_calls: Vec<CallHierarchyIncomingCall> = vec![];

    // For each global value, check if its expression references the target.
    for (caller_name, gv) in &program.global_values {
        if caller_name.to_string().contains('#') {
            continue;
        }
        let mut call_spans = vec![];
        collect_symbol_expr_var_refs(&gv.expr, &target_name, &mut call_spans);
        if !call_spans.is_empty() {
            if let Some(caller_item) = create_call_hierarchy_item(caller_name, program) {
                let from_ranges: Vec<lsp_types::Range> =
                    call_spans.iter().map(|span| span_to_range(span)).collect();
                incoming_calls.push(CallHierarchyIncomingCall {
                    from: caller_item,
                    from_ranges,
                });
            }
        }
    }

    send_response(id, Ok::<_, ()>(incoming_calls));
}

/// Handle "callHierarchy/outgoingCalls" method.
pub(super) fn handle_call_hierarchy_outgoing(
    id: u32,
    params: &CallHierarchyOutgoingCallsParams,
    program: &Program,
) {
    // Extract the source function name from the CallHierarchyItem data.
    let source_name = match &params.item.data {
        Some(data) => {
            let name: Result<String, _> = serde_json::from_value(data.clone());
            match name {
                Ok(s) => FullName::parse(&s),
                Err(_) => None,
            }
        }
        None => None,
    };

    if source_name.is_none() {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyOutgoingCall>>));
        return;
    }
    let source_name = source_name.unwrap();

    // Get the expression of the source function.
    let gv = program.global_values.get(&source_name);
    if gv.is_none() {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyOutgoingCall>>));
        return;
    }
    let gv = gv.unwrap();

    // Collect all global function calls from this function's expression.
    let called_names = collect_symbol_expr_called_globals(&gv.expr);

    let mut outgoing_calls: Vec<CallHierarchyOutgoingCall> = vec![];

    for (callee_name, call_spans) in &called_names {
        if callee_name.to_string().contains('#') {
            continue;
        }
        if let Some(callee_item) = create_call_hierarchy_item(callee_name, program) {
            let from_ranges: Vec<lsp_types::Range> =
                call_spans.iter().map(|span| span_to_range(span)).collect();
            outgoing_calls.push(CallHierarchyOutgoingCall {
                to: callee_item,
                from_ranges,
            });
        }
    }

    send_response(id, Ok::<_, ()>(outgoing_calls));
}

/// Create a CallHierarchyItem for a global value.
fn create_call_hierarchy_item(
    full_name: &FullName,
    program: &Program,
) -> Option<CallHierarchyItem> {
    let gv = program.global_values.get(full_name)?;
    let span = gv.decl_src.as_ref()?;

    let cdir = get_current_dir()?;
    let uri = path_to_uri(&cdir.join(&span.input.file_path)).ok()?;

    let range = span_to_range(span);
    let detail = gv.syn_qual_ty.to_scheme_string_normalize();

    Some(CallHierarchyItem {
        name: full_name.to_string(),
        kind: SymbolKind::FUNCTION,
        tags: None,
        detail: Some(detail),
        uri,
        range: range.clone(),
        selection_range: range,
        data: Some(serde_json::to_value(full_name.to_string()).unwrap()),
    })
}

/// Collect all global function names called from a SymbolExpr, with their call site spans.
/// Note: for trait method implementations (SymbolExpr::Method), outgoing calls are intentionally
/// not searched.
/// Searching all known implementations is possible in Fix,
/// but it is not standard in other languages and may produce too many results.
fn collect_symbol_expr_called_globals(expr: &SymbolExpr) -> Map<FullName, Vec<Span>> {
    let mut result: Map<FullName, Vec<Span>> = Map::default();
    match expr {
        SymbolExpr::Simple(typed_expr) => {
            typed_expr.expr.walk_var_uses(&mut |var, node| {
                if !var.name.is_global() {
                    return;
                }
                if let Some(span) = node.var_name_src() {
                    result
                        .entry(var.name.clone())
                        .or_default()
                        .push(span.clone());
                }
            });
        }
        SymbolExpr::Method(_) => {
            // Intentionally not supported. See the comment above.
        }
    }
    result
}
