//! This module implements "Find All References" and "Call Hierarchy" LSP features.

use super::occurrences::{occurrence_at, occurrences_of, Symbol};
use super::server::{send_response, DiagnosticsResult, LatestContent};
use super::util::{
    get_current_dir, path_to_uri, resolve_source_pos, span_to_range, spans_to_locations,
};
use crate::ast::name::FullName;
use crate::ast::program::{Program, SymbolExpr};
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
    diag: &DiagnosticsResult,
    uri_to_content: &Map<lsp_types::Uri, LatestContent>,
) {
    let program = &diag.program;
    let Some(pos) = resolve_source_pos(&params.text_document_position, program, uri_to_content)
    else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    let occurrences = &diag.index.occurrences;
    let Some(target) = occurrence_at(occurrences, &pos) else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    let include_declaration = params.context.include_declaration;
    let mut spans: Vec<Span> = occurrences_of(occurrences, &target.symbol)
        .filter(|occ| include_declaration || occ.declaration.is_none())
        .map(|occ| occ.span.clone())
        .collect();
    spans.sort();

    let Some(cdir) = get_current_dir() else {
        send_response(id, Ok::<_, ()>(None::<Vec<lsp_types::Location>>));
        return;
    };
    send_response(id, Ok::<_, ()>(spans_to_locations(spans, &cdir)));
}

/// Answers a `textDocument/prepareCallHierarchy` request with the global value named at the cursor.
pub(super) fn handle_call_hierarchy_prepare(
    id: u32,
    params: &CallHierarchyPrepareParams,
    diag: &DiagnosticsResult,
    uri_to_content: &Map<lsp_types::Uri, LatestContent>,
) {
    let program = &diag.program;
    let item = resolve_source_pos(
        &params.text_document_position_params,
        program,
        uri_to_content,
    )
    .and_then(
        |pos| match &occurrence_at(&diag.index.occurrences, &pos)?.symbol {
            Symbol::Global(name) => create_call_hierarchy_item(name, program),
            _ => None,
        },
    );
    match item {
        Some(item) => send_response(id, Ok::<_, ()>(vec![item])),
        None => send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyItem>>)),
    }
}

/// Answers a `callHierarchy/incomingCalls` request with each global value whose body names the
/// global value of the item, and where the body names it.
pub(super) fn handle_call_hierarchy_incoming(
    id: u32,
    params: &CallHierarchyIncomingCallsParams,
    diag: &DiagnosticsResult,
) {
    let program = &diag.program;
    let Some(item_value) = call_hierarchy_item_value(&params.item) else {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyIncomingCall>>));
        return;
    };
    let index = &diag.index;
    let target = Symbol::Global(item_value);
    let mut calls_by_caller: Map<FullName, Vec<Span>> = Map::default();
    for occ in occurrences_of(&index.occurrences, &target) {
        if let Some(caller) = &occ.enclosing_value {
            calls_by_caller
                .entry(caller.clone())
                .or_default()
                .push(occ.span.clone());
        }
    }
    let incoming_calls: Vec<CallHierarchyIncomingCall> = calls_by_caller
        .into_iter()
        .filter(|(caller, _)| !caller.is_generated())
        .filter_map(|(caller, spans)| {
            Some(CallHierarchyIncomingCall {
                from: create_call_hierarchy_item(&caller, program)?,
                from_ranges: spans.iter().map(span_to_range).collect(),
            })
        })
        .collect();
    send_response(id, Ok::<_, ()>(incoming_calls));
}

/// Answers a `callHierarchy/outgoingCalls` request with each global value the body of the item's
/// global value names, and where the body names it. A trait member is answered with nothing: its
/// implementations can give many results, and the language servers of other languages leave them
/// out too.
pub(super) fn handle_call_hierarchy_outgoing(
    id: u32,
    params: &CallHierarchyOutgoingCallsParams,
    diag: &DiagnosticsResult,
) {
    let program = &diag.program;
    let item_value = call_hierarchy_item_value(&params.item)
        .filter(|name| matches!(program.global_values.get(name), Some(gv) if matches!(gv.expr, SymbolExpr::Simple(_))));
    let Some(item_value) = item_value else {
        send_response(id, Ok::<_, ()>(None::<Vec<CallHierarchyOutgoingCall>>));
        return;
    };
    let index = &diag.index;
    let mut calls_by_callee: Map<FullName, Vec<Span>> = Map::default();
    for occ in &index.occurrences {
        if let (Symbol::Global(callee), Some(caller)) = (&occ.symbol, &occ.enclosing_value) {
            if caller == &item_value {
                calls_by_callee
                    .entry(callee.clone())
                    .or_default()
                    .push(occ.span.clone());
            }
        }
    }
    let outgoing_calls: Vec<CallHierarchyOutgoingCall> = calls_by_callee
        .into_iter()
        .filter(|(callee, _)| !callee.is_generated())
        .filter_map(|(callee, spans)| {
            Some(CallHierarchyOutgoingCall {
                to: create_call_hierarchy_item(&callee, program)?,
                from_ranges: spans.iter().map(span_to_range).collect(),
            })
        })
        .collect();
    send_response(id, Ok::<_, ()>(outgoing_calls));
}

/// The global value a call hierarchy item stands for, which `create_call_hierarchy_item` writes into
/// its `data`.
fn call_hierarchy_item_value(item: &CallHierarchyItem) -> Option<FullName> {
    let name: String = serde_json::from_value(item.data.clone()?).ok()?;
    FullName::parse(&name)
}

/// The call hierarchy item of the global value `full_name`, placed at its type signature and
/// carrying the name in its `data`.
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
