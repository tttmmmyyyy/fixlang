//! Requests that the client cancels, or follows with an edit, before the server reaches them.
//!
//! The client goes on sending while the server works on a request. A cancellation of a request
//! still waiting its turn is answered with `RequestCancelled`, without carrying the request out. A
//! change to the document a waiting request asks about leaves the request to be carried out: the
//! client decides whether an answer computed on the older text is of use, and cancels it if not.

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::LspClient;
    use lsp_types::error_codes::{REQUEST_CANCELLED, REQUEST_FAILED};
    use serde_json::{json, Value};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;
    use tempfile::TempDir;

    /// A session over the case project `goto_local`, with `main.fix` and `lib.fix` opened and
    /// analyzed once.
    fn open_session() -> (TempDir, PathBuf, LspClient) {
        let (temp_dir, project_dir) = setup_test_env("goto_local");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(10))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        client
            .open_document(Path::new("lib.fix"))
            .expect("Failed to open lib.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));
        (temp_dir, project_dir, client)
    }

    /// Send a completion request in `lib.fix`, a semantic-tokens request for `main.fix`, and then
    /// `follow`. Returns the ids of the completion request and the semantic-tokens request.
    ///
    /// The completion request elaborates the program, which holds the server long enough for the
    /// semantic-tokens request and everything `follow` sends to arrive behind it; the server
    /// therefore reaches the semantic-tokens request with those messages queued.
    fn send_behind_a_completion(
        client: &mut LspClient,
        follow: impl FnOnce(&mut LspClient, u32),
    ) -> (u32, u32) {
        let completion_id = client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": client.file_uri(Path::new("lib.fix")) },
                    "position": { "line": 9, "character": 5 }
                }),
            )
            .expect("Failed to send completion");
        let tokens_id = client
            .send_request(
                "textDocument/semanticTokens/full",
                json!({ "textDocument": { "uri": client.file_uri(Path::new("main.fix")) } }),
            )
            .expect("Failed to send semanticTokens");
        follow(client, tokens_id);
        (completion_id, tokens_id)
    }

    /// Tell the server that the client now holds `text` for `file` under `version`.
    fn change(client: &mut LspClient, file: &Path, version: i32, text: &str) {
        client
            .send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": client.file_uri(file), "version": version },
                    "contentChanges": [ { "text": text } ]
                }),
            )
            .expect("Failed to send didChange");
    }

    /// The error code a response carries, or `None` for a response carrying a result.
    fn error_code(response: &Value) -> Option<i64> {
        response.get("error").map(|error| {
            error["code"]
                .as_i64()
                .expect("an error carries its code as a number")
        })
    }

    /// Send a semantic-tokens request for `main.fix`, and return its id.
    fn request_tokens(client: &mut LspClient) -> u32 {
        client
            .send_request(
                "textDocument/semanticTokens/full",
                json!({ "textDocument": { "uri": client.file_uri(Path::new("main.fix")) } }),
            )
            .expect("Failed to send semanticTokens")
    }

    /// Assert that the server sends no response to the request `id` beyond the one the test has
    /// taken. The server handles the client's messages in the order they arrive, so once a request
    /// sent now is answered, every response to `id` the server was going to send has arrived.
    fn assert_answered_once(client: &mut LspClient, id: u32) {
        let probe_id = request_tokens(client);
        client.expect_response(probe_id);
        assert!(
            client.take_response(id).is_none(),
            "the request {} is expected to be answered once",
            id
        );
    }

    /// A request is carried out when a change to the document it asks about arrived behind it.
    #[test]
    fn test_a_change_behind_a_request_leaves_it_to_be_carried_out() {
        let (_temp_dir, project_dir, mut client) = open_session();
        let main_fix = Path::new("main.fix");
        let text = fs::read_to_string(project_dir.join(main_fix)).unwrap();

        let (_, tokens_id) = send_behind_a_completion(&mut client, |client, _| {
            change(client, main_fix, 2, &format!("{}\n", text));
        });

        let response = client.expect_response(tokens_id);
        assert_eq!(
            error_code(&response),
            None,
            "a change to main.fix arrived behind the semantic-tokens request, which the client \
             did not cancel, so it is expected to be carried out"
        );
        assert!(
            !response["result"]["data"]
                .as_array()
                .expect("a semanticTokens response carries its data")
                .is_empty(),
            "the semantic tokens of main.fix are expected to be answered"
        );

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A request the client cancelled before the server reached it is answered
    /// `RequestCancelled`.
    #[test]
    fn test_a_request_cancelled_before_it_is_reached_is_answered_request_cancelled() {
        let (_temp_dir, _project_dir, mut client) = open_session();

        let (_, tokens_id) = send_behind_a_completion(&mut client, |client, tokens_id| {
            client
                .send_notification("$/cancelRequest", json!({ "id": tokens_id }))
                .expect("Failed to send cancelRequest");
        });

        assert_eq!(
            error_code(&client.expect_response(tokens_id)),
            Some(REQUEST_CANCELLED),
            "the client cancelled the semantic-tokens request before the server reached it, so it \
             is expected to be answered RequestCancelled"
        );

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A cancellation of a request the server has already answered leaves that answer the only
    /// one, and leaves the server serving.
    #[test]
    fn test_a_cancellation_after_the_answer_sends_nothing_more() {
        let (_temp_dir, _project_dir, mut client) = open_session();

        let tokens_id = request_tokens(&mut client);
        client.expect_response(tokens_id);
        client
            .send_notification("$/cancelRequest", json!({ "id": tokens_id }))
            .expect("Failed to send cancelRequest");
        // The pause lets the server take the cancellation in alone, with nothing queued behind it,
        // before the next request arrives.
        thread::sleep(Duration::from_millis(500));
        assert_answered_once(&mut client, tokens_id);

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A cancellation names a request of the client: a response of the client queued ahead of that
    /// request under the same id is left to be handled as a response.
    #[test]
    fn test_a_cancellation_passes_over_a_response_carrying_the_same_id() {
        let (_temp_dir, _project_dir, mut client) = open_session();

        let completion_id = client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": client.file_uri(Path::new("lib.fix")) },
                    "position": { "line": 9, "character": 5 }
                }),
            )
            .expect("Failed to send completion");
        // The client numbers its requests in order, so the next request carries
        // `completion_id + 1`.
        client
            .send_response(completion_id + 1, Value::Null)
            .expect("Failed to send a response");
        let tokens_id = request_tokens(&mut client);
        assert_eq!(tokens_id, completion_id + 1);
        client
            .send_notification("$/cancelRequest", json!({ "id": tokens_id }))
            .expect("Failed to send cancelRequest");

        assert_eq!(
            error_code(&client.expect_response(tokens_id)),
            Some(REQUEST_CANCELLED),
            "the client cancelled the semantic-tokens request before the server reached it, so it \
             is expected to be answered RequestCancelled"
        );
        assert_answered_once(&mut client, tokens_id);

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A session over the case project `unreadable_project_file`, with `main.fix` opened. The
    /// project file does not parse, so no analysis yields a program until it is repaired.
    fn open_session_without_a_program() -> (TempDir, PathBuf, LspClient) {
        let (temp_dir, project_dir) = setup_test_env("unreadable_project_file");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(10))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        (temp_dir, project_dir, client)
    }

    /// Repair the project file of the session `open_session_without_a_program` opened over
    /// `project_dir`, so that the next analysis yields a program.
    fn repair_project_file(project_dir: &Path) {
        let project_file = project_dir.join("fixproj.toml");
        let repaired =
            fs::read_to_string(&project_file)
                .unwrap()
                .replacen("[general\n", "[general]\n", 1);
        fs::write(&project_file, repaired).unwrap();
    }

    /// Send the request `method` with `params` to a server that has no program, and see the server
    /// hold it. Returns its id.
    fn send_a_request_the_server_holds(client: &mut LspClient, method: &str, params: Value) -> u32 {
        let id = client
            .send_request(method, params)
            .unwrap_or_else(|e| panic!("Failed to send {}: {}", method, e));
        // Once the request after it is answered, the server has taken the request in and holds it.
        let probe_id = request_tokens(client);
        client.expect_response(probe_id);
        assert!(
            client.take_response(id).is_none(),
            "the {} request is expected to wait for a program",
            method
        );
        id
    }

    /// Send the request `method` with `params` to a server that has no program, see the server
    /// hold it, and cancel it. Asserts that the server answers it `RequestCancelled`, and returns
    /// its id.
    fn cancel_a_request_waiting_for_the_program(
        client: &mut LspClient,
        method: &str,
        params: Value,
    ) -> u32 {
        let id = send_a_request_the_server_holds(client, method, params);
        client
            .send_notification("$/cancelRequest", json!({ "id": id }))
            .expect("Failed to send cancelRequest");
        assert_eq!(
            error_code(&client.expect_response(id)),
            Some(REQUEST_CANCELLED),
            "the client cancelled the {} request the server was holding, so it is expected to be \
             answered RequestCancelled",
            method
        );
        id
    }

    /// A documentSymbol request the server holds unanswered, waiting for a program to answer
    /// from, is answered `RequestCancelled` when the client cancels it.
    #[test]
    fn test_a_cancellation_reaches_a_document_symbol_request_waiting_for_the_program() {
        let (_temp_dir, _project_dir, mut client) = open_session_without_a_program();

        let params = json!({ "textDocument": { "uri": client.file_uri(Path::new("main.fix")) } });
        let symbols_id = cancel_a_request_waiting_for_the_program(
            &mut client,
            "textDocument/documentSymbol",
            params,
        );
        assert_answered_once(&mut client, symbols_id);

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A workspace/symbol request the server holds unanswered, waiting for a program to answer
    /// from, is answered `RequestCancelled` when the client cancels it.
    #[test]
    fn test_a_cancellation_reaches_a_workspace_symbol_request_waiting_for_the_program() {
        let (_temp_dir, _project_dir, mut client) = open_session_without_a_program();

        let symbols_id = cancel_a_request_waiting_for_the_program(
            &mut client,
            "workspace/symbol",
            json!({ "query": "main" }),
        );
        assert_answered_once(&mut client, symbols_id);

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// A documentSymbol request the server holds, waiting for a program, is answered once a pass
    /// yields one, with no further message from the client.
    #[test]
    fn test_a_waiting_request_is_answered_when_the_program_arrives() {
        let (_temp_dir, project_dir, mut client) = open_session_without_a_program();
        let main_fix = Path::new("main.fix");

        let params = json!({ "textDocument": { "uri": client.file_uri(main_fix) } });
        let symbols_id =
            send_a_request_the_server_holds(&mut client, "textDocument/documentSymbol", params);

        repair_project_file(&project_dir);
        client.save_and_wait_for_a_pass(main_fix);
        assert_eq!(
            error_code(&client.expect_response(symbols_id)),
            None,
            "the pass over the repaired project yields a program, which answers the documentSymbol \
             request the server was holding"
        );

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// The requests the server holds for a program are answered `RequestFailed` by the time the
    /// server answers `shutdown`: no pass runs after `shutdown`, so no program arrives to answer
    /// them later.
    #[test]
    fn test_waiting_requests_are_answered_request_failed_at_shutdown() {
        let (_temp_dir, _project_dir, mut client) = open_session_without_a_program();

        let params = json!({ "textDocument": { "uri": client.file_uri(Path::new("main.fix")) } });
        let symbols_id =
            send_a_request_the_server_holds(&mut client, "textDocument/documentSymbol", params);
        let workspace_id = send_a_request_the_server_holds(
            &mut client,
            "workspace/symbol",
            json!({ "query": "" }),
        );

        let shutdown_id = client
            .send_request("shutdown", json!(null))
            .expect("Failed to send shutdown");
        client.expect_response(shutdown_id);
        for (id, method) in [
            (symbols_id, "documentSymbol"),
            (workspace_id, "workspace/symbol"),
        ] {
            let response = client.take_response(id).unwrap_or_else(|| {
                panic!(
                    "the {} request the server was holding is expected to be answered by the \
                     time shutdown is answered",
                    method
                )
            });
            assert_eq!(
                error_code(&response),
                Some(REQUEST_FAILED),
                "the {} request the server was holding is expected to be answered RequestFailed",
                method
            );
        }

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

    /// A request the server held for a program and answered `RequestCancelled` is not answered a
    /// second time when a program arrives.
    #[test]
    fn test_a_cancelled_waiting_request_is_not_answered_when_the_program_arrives() {
        let (_temp_dir, project_dir, mut client) = open_session_without_a_program();
        let main_fix = Path::new("main.fix");
        let symbols_params = json!({ "textDocument": { "uri": client.file_uri(main_fix) } });

        let symbols_id = cancel_a_request_waiting_for_the_program(
            &mut client,
            "textDocument/documentSymbol",
            symbols_params.clone(),
        );

        repair_project_file(&project_dir);
        client.save_and_wait_for_a_pass(main_fix);
        // A documentSymbol request is answered with a result only out of a program, so this one
        // shows that the program has arrived and the server has answered what it held.
        let after_id = client
            .send_request("textDocument/documentSymbol", symbols_params)
            .expect("Failed to send documentSymbol");
        assert_eq!(
            error_code(&client.expect_response(after_id)),
            None,
            "the repaired project yields a program, which answers a documentSymbol request"
        );
        assert!(
            client.take_response(symbols_id).is_none(),
            "the cancelled documentSymbol request is expected to be answered once"
        );

        client.shutdown().expect("Failed to shutdown LSP");
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }
}
