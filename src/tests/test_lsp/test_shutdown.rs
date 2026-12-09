//! What the language server does between `shutdown` and `exit`.
//!
//! After `shutdown`, the client may send only `exit`. The server answers any other request with
//! `InvalidRequest`, or with `RequestCancelled` when the client cancels it before the server
//! reaches it. A pass that was running when `shutdown` arrived still publishes its
//! diagnostics, and its result leads to no request from the server.

#[cfg(test)]
mod tests {
    use super::super::case_project::{open_analyzed_session, setup_test_env};
    use super::super::lsp_client::{
        error_code, is_progress, is_semantic_tokens_refresh, poll, LspClient,
    };
    use crate::commands::lsp::server::INVALID_REQUEST;
    use lsp_types::error_codes::REQUEST_CANCELLED;
    use serde_json::{json, Value};
    use std::iter;
    use std::path::Path;
    use std::time::Duration;

    /// Send a hover request for `main.fix` and return its id.
    fn request_hover(client: &mut LspClient) -> u32 {
        client
            .send_request(
                "textDocument/hover",
                json!({
                    "textDocument": { "uri": client.file_uri(Path::new("main.fix")) },
                    "position": { "line": 0, "character": 0 }
                }),
            )
            .expect("Failed to send hover")
    }

    /// A request sent after `shutdown` is answered `InvalidRequest`.
    #[test]
    fn test_a_request_after_shutdown_is_answered_invalid_request() {
        let (_temp_dir, _project_dir, mut client) =
            open_analyzed_session("goto_local", Path::new("main.fix"));

        client.shutdown_without_exit();
        let hover_id = request_hover(&mut client);
        assert_eq!(
            error_code(&client.expect_response(hover_id)),
            Some(INVALID_REQUEST),
            "a request sent after shutdown is expected to be answered InvalidRequest"
        );

        client.exit_cleanly();
    }

    /// A request sent after `shutdown` and cancelled before the server reaches it is answered
    /// `RequestCancelled`.
    #[test]
    fn test_a_request_after_shutdown_cancelled_before_it_is_reached_is_answered_request_cancelled()
    {
        let (_temp_dir, _project_dir, mut client) =
            open_analyzed_session("goto_local", Path::new("lib.fix"));

        // The completion request elaborates the program, which holds the server long enough for
        // `shutdown`, the hover request and its cancellation to arrive behind it; the server
        // therefore reaches the hover request after `shutdown` with its cancellation taken in.
        client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": client.file_uri(Path::new("lib.fix")) },
                    "position": { "line": 9, "character": 5 }
                }),
            )
            .expect("Failed to send completion");
        let shutdown_id = client
            .send_request("shutdown", json!(null))
            .expect("Failed to send shutdown");
        let hover_id = request_hover(&mut client);
        client
            .send_notification("$/cancelRequest", json!({ "id": hover_id }))
            .expect("Failed to send cancelRequest");

        client.expect_response(shutdown_id);
        assert_eq!(
            error_code(&client.expect_response(hover_id)),
            Some(REQUEST_CANCELLED),
            "the client cancelled the hover request sent after shutdown before the server reached \
             it, so it is expected to be answered RequestCancelled"
        );

        client.exit_cleanly();
    }

    /// A pass that is running when `shutdown` arrives leaves the server sending no
    /// `workspace/semanticTokens/refresh` when it ends.
    #[test]
    fn test_a_pass_running_at_shutdown_sends_no_refresh() {
        let (_temp_dir, project_dir) = setup_test_env("goto_local");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(10))
            .expect("Failed to initialize LSP");
        // The `initialized` notification starts the first pass.
        poll(LspClient::PASS_TIMEOUT, || {
            iter::from_fn(|| client.pop_message())
                .any(|message| is_progress(&message, "begin"))
                .then_some(())
        })
        .expect("the pass `initialized` starts is expected to begin");

        let shutdown_id = client.shutdown_without_exit();
        client
            .wait_for_ended_passes(1, LspClient::PASS_TIMEOUT)
            .expect("the pass running at shutdown is expected to end");
        // The server takes in the result of a pass before the messages that arrive after the pass
        // ends, so once this request is answered, the server has handled the result.
        let hover_id = request_hover(&mut client);
        client.expect_response(hover_id);

        let is_shutdown_answer = |message: &Value| {
            message.get("method").is_none() && message["id"].as_u64() == Some(shutdown_id.into())
        };
        let refresh = iter::from_fn(|| client.pop_message())
            .skip_while(|message| !is_shutdown_answer(message))
            .find(is_semantic_tokens_refresh);
        assert!(
            refresh.is_none(),
            "the server is expected to send no request after answering shutdown, but sent {:?}",
            refresh
        );

        client.exit_cleanly();
    }
}
