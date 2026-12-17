// Shared harness for LSP completion tests: starts a language server
// over a private copy of a test project and sends completion /
// resolve requests against it.

use super::case_project::open_analyzed_session;
use super::lsp_client::LspClient;
use crate::constants::LOG_FILE_PATH;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;

/// Look up the `sortText` of the completion item whose `label` is `label`.
pub fn find_sort_text(items: &[Value], label: &str) -> Option<String> {
    items
        .iter()
        .find(|it| it.get("label").and_then(|l| l.as_str()) == Some(label))
        .and_then(|it| it.get("sortText"))
        .and_then(|v| v.as_str())
        .map(String::from)
}

/// The completion items a `textDocument/completion` response carries. Its `result` is either
/// the array of items or a `CompletionList` holding them, and a server offering nothing answers
/// `null`, which carries no item.
pub fn completion_items(response: &Value) -> Vec<Value> {
    let result = response.get("result").expect("response has result");
    if let Some(items) = result.as_array() {
        return items.clone();
    }
    result
        .get("items")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// A language server running over a private copy of one test project,
/// ready to answer completion requests against that copy's files.
pub struct LspCompletionCtx {
    /// The client end of the server's stdio connection.
    pub client: LspClient,
    /// Absolute path of the project copy, the base of every file URI.
    pub project_dir: PathBuf,
    /// Kept alive so the copy outlives the server; its drop deletes the
    /// copy.
    _temp_dir: TempDir,
}

impl LspCompletionCtx {
    /// Start a server over a fresh copy of `project_name` and open each of
    /// `files`, paths relative to the project root, in the given order.
    /// Returns once the server has published diagnostics for the last of
    /// them, so the project has been type-checked.
    pub fn setup(project_name: &str, files: &[&str]) -> Self {
        let (temp_dir, project_dir, client) = open_analyzed_session(project_name, files);
        Self::from_session(temp_dir, project_dir, client)
    }

    /// The context over a server `client` already started over `project_dir`, the project copy
    /// that `temp_dir` holds.
    pub fn from_session(temp_dir: TempDir, project_dir: PathBuf, client: LspClient) -> Self {
        Self {
            client,
            project_dir,
            _temp_dir: temp_dir,
        }
    }

    /// The `file://` URI the server knows `file` by, `file` being a path
    /// relative to the project root, or an absolute path.
    pub fn file_uri(&self, file: &str) -> String {
        self.client.file_uri(Path::new(file))
    }

    /// Send textDocument/completion and return the result items,
    /// waiting up to 5 seconds for the response.
    pub fn complete(&mut self, file: &str, line: u32, col: u32) -> Vec<Value> {
        self.complete_with_timeout(file, line, col, Duration::from_secs(5))
    }

    /// Send `textDocument/completion` and return the result items, waiting up
    /// to `timeout` for the response. A request the server answers only after
    /// re-elaborating the project takes longer than `complete` waits on a cold
    /// cache, and `timeout` is what such a request is given.
    pub fn complete_with_timeout(
        &mut self,
        file: &str,
        line: u32,
        col: u32,
        timeout: Duration,
    ) -> Vec<Value> {
        completion_items(&self.request_completion(file, line, col, timeout))
    }

    /// Send `textDocument/completion` and return the response, waiting up to `timeout` for it.
    /// A wait that runs out fails the test with the lines the server logged about completion.
    pub fn request_completion(
        &mut self,
        file: &str,
        line: u32,
        col: u32,
        timeout: Duration,
    ) -> Value {
        let uri = self.file_uri(file);
        let id = self
            .client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }),
            )
            .expect("Failed to send completion request");
        self.client
            .wait_for_response(id, timeout)
            .unwrap_or_else(|| {
                panic!(
                    "completion did not respond within {:?}.\n[completion] log lines:\n{}",
                    timeout,
                    self.completion_log_lines()
                )
            })
    }

    /// The lines the server wrote to its log file about completion, joined by newlines.
    fn completion_log_lines(&self) -> String {
        let log = fs::read_to_string(self.project_dir.join(LOG_FILE_PATH)).unwrap_or_default();
        log.lines()
            .filter(|line| line.contains("[completion]"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Send completionItem/resolve and return the resolved item.
    pub fn resolve(&mut self, item: Value) -> Value {
        let id = self
            .client
            .send_request("completionItem/resolve", item)
            .expect("Failed to send resolve request");
        let response = self.client.expect_response(id);
        response
            .get("result")
            .cloned()
            .expect("Resolve response should have result")
    }

    /// Shut the server down and assert its reader thread saw no errors.
    pub fn shutdown(mut self) {
        self.client.shutdown().expect("Failed to shutdown LSP");
        self.client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }
}
