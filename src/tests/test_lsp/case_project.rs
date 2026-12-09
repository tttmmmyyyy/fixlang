//! The copy of a test project a session runs over.

use super::lsp_client::LspClient;
use crate::tests::test_util::copy_dir_recursive;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

/// The directory holding the LSP test projects, one subdirectory per
/// project, named as the tests name it.
fn get_test_cases_dir() -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("src/tests/test_lsp/cases");
    path
}

/// Copy the test project `project_name` into a temporary directory of its
/// own, so tests that build and edit it can run in parallel.
///
/// # Returns
/// The guard whose drop deletes the copy, and the canonicalized path of
/// the copied project. Canonicalizing resolves the symlinks a temporary
/// directory sits behind (`/tmp` -> `/private/tmp` on macOS), so the path
/// matches the root URI the server is initialized with and the URIs it
/// publishes under.
pub fn setup_test_env(project_name: &str) -> (TempDir, PathBuf) {
    let temp_dir = TempDir::new().expect("Failed to create temp directory");
    let test_case_src = get_test_cases_dir().join(project_name);
    let test_case_dst = temp_dir.path().join(project_name);
    copy_dir_recursive(&test_case_src, &test_case_dst).expect("Failed to copy test case");
    let test_case_dst = test_case_dst
        .canonicalize()
        .expect("Failed to canonicalize test case path");
    (temp_dir, test_case_dst)
}

/// A session over a copy of the test project `project_name`, with each of `files` opened in
/// order and the last of them saved, returning once the diagnostics pass that save asks for has
/// ended.
///
/// # Arguments
/// * `files` - paths relative to the project root, at least one.
pub fn open_analyzed_session(
    project_name: &str,
    files: &[impl AsRef<Path>],
) -> (TempDir, PathBuf, LspClient) {
    let (temp_dir, project_dir) = setup_test_env(project_name);
    let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
    client
        .initialize(&project_dir, Duration::from_secs(10))
        .expect("Failed to initialize LSP");
    for file in files {
        let file = file.as_ref();
        client
            .open_document(file)
            .unwrap_or_else(|_| panic!("Failed to open {}", file.display()));
    }
    let saved = files.last().expect("No file to open").as_ref();
    client.save_and_wait_for_a_pass(saved);
    (temp_dir, project_dir, client)
}

/// Send a completion request in `lib.fix` of a session over the test project `goto_local`, and
/// return its id. Answering it elaborates the program, which keeps the server busy until the
/// messages the client sends right after it have all arrived.
pub fn request_a_completion_that_keeps_the_server_busy(client: &mut LspClient) -> u32 {
    client
        .send_request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": client.file_uri(Path::new("lib.fix")) },
                "position": { "line": 9, "character": 5 }
            }),
        )
        .expect("Failed to send completion")
}
