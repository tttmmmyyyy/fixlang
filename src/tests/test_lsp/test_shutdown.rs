//! What the language server does between `shutdown` and `exit`.
//!
//! The client sends `exit` alone after `shutdown`. The server answers any other request with
//! `InvalidRequest`, and sends nothing of its own accord: a pass that was running when `shutdown`
//! arrived publishes what it found, and the server takes it no further.

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::{poll, LspClient};
    use serde_json::{json, Value};
    use std::iter;
    use std::path::Path;
    use std::time::Duration;

    /// The code JSON-RPC gives an invalid request.
    const INVALID_REQUEST: i64 = -32600;

    /// Whether `message` is the `$/progress` notification that begins a diagnostics pass.
    fn is_pass_begin(message: &Value) -> bool {
        message.get("method").and_then(|m| m.as_str()) == Some("$/progress")
            && message["params"]["value"]["kind"].as_str() == Some("begin")
    }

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

    /// Send `shutdown` and return its id once it is answered.
    fn send_shutdown(client: &mut LspClient) -> u32 {
        let shutdown_id = client
            .send_request("shutdown", json!(null))
            .expect("Failed to send shutdown");
        client.expect_response(shutdown_id);
        shutdown_id
    }

    /// Send `exit` and see the server exit.
    fn send_exit(client: &mut LspClient) {
        client
            .send_notification("exit", json!(null))
            .expect("Failed to send exit");
        client
            .wait_for_exit(LspClient::EXIT_TIMEOUT)
            .expect("the server is expected to exit");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A request sent after `shutdown` is answered `InvalidRequest`.
    #[test]
    fn test_a_request_after_shutdown_is_answered_invalid_request() {
        let (_temp_dir, project_dir) = setup_test_env("goto_local");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(10))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        send_shutdown(&mut client);
        let hover_id = request_hover(&mut client);
        assert_eq!(
            client.expect_response(hover_id)["error"]["code"].as_i64(),
            Some(INVALID_REQUEST),
            "a request sent after shutdown is expected to be answered InvalidRequest"
        );

        send_exit(&mut client);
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
                .any(|message| is_pass_begin(&message))
                .then_some(())
        })
        .expect("the pass `initialized` starts is expected to begin");

        let shutdown_id = send_shutdown(&mut client);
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
            .find(|message| {
                message.get("method").and_then(|m| m.as_str())
                    == Some("workspace/semanticTokens/refresh")
            });
        assert!(
            refresh.is_none(),
            "the server is expected to send no request after answering shutdown, but sent {:?}",
            refresh
        );

        send_exit(&mut client);
    }
}
