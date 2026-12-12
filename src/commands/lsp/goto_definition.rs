//! LSP "textDocument/definition" handler.

use super::occurrences::Symbol;
use super::server::{send_response, DiagnosticsResult, LatestContent};
use super::util::{get_current_dir, resolve_source_pos, span_to_location};
use crate::misc::Map;
use lsp_types::GotoDefinitionParams;

/// Answers a `textDocument/definition` request with where the name at the cursor is declared: the
/// binder of a local variable, the `module` declaration of a module, and the declaration of anything
/// else, or its definition where nothing declares it apart from its definition. A name written
/// where a global value, a type or a trait is declared or defined is answered with no location.
pub(super) fn handle_goto_definition(
    id: u32,
    params: &GotoDefinitionParams,
    diag: &DiagnosticsResult,
    uri_to_content: &Map<lsp_types::Uri, LatestContent>,
) {
    let program = &diag.program;
    let Some(pos) = resolve_source_pos(
        &params.text_document_position_params,
        program,
        uri_to_content,
    ) else {
        send_response(id, Ok::<_, ()>(None::<()>));
        return;
    };
    let index = &diag.index;
    let def_src = index
        .occurrence_at(&pos)
        .and_then(|target| match &target.symbol {
            Symbol::Local(binder) => Some(binder.clone()),
            // At the place a global value, a type or a trait is declared or defined, there is no other
            // place to jump to.
            _ if target.declaration.is_some() => None,
            Symbol::Module(mod_name) => program
                .modules
                .iter()
                .find(|mi| &mi.name == mod_name)
                .map(|mi| mi.source.clone()),
            symbol => index
                .occurrences_of(symbol)
                .filter(|occ| occ.declaration.is_some())
                .max_by_key(|occ| occ.declaration)
                .map(|occ| occ.span.clone()),
        });
    let location = def_src.and_then(|span| span_to_location(&span, &get_current_dir()?));
    match location {
        Some(location) => send_response(id, Ok::<_, ()>(location)),
        None => send_response(id, Ok::<_, ()>(None::<()>)),
    }
}
