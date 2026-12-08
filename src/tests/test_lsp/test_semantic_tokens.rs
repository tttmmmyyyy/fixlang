// LSP integration tests for `textDocument/semanticTokens/full`.
//
// Covers the two layers of the feature end-to-end, through a real
// `fix language-server` subprocess:
//   * the base lexical layer must respond even on a broken / drifted buffer
//     (highlighting never disappears mid-edit);
//   * the AST overlay must, once the file type-checks, distinguish local
//     identifiers (variable) from global ones (function).

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::{poll_every, LspClient};
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };
    use tempfile::TempDir;

    // Token-type indices, matching the legend in
    // `commands::lsp::semantic_tokens::legend`.
    const T_TYPE: u64 = 1;
    const T_VARIABLE: u64 = 2;
    const T_KEYWORD: u64 = 3;
    const T_STRING: u64 = 5;
    const T_COMMENT: u64 = 6;
    const T_FUNCTION: u64 = 8;
    const T_ENUM_MEMBER: u64 = 9;
    const T_PROPERTY: u64 = 10;
    const T_TYPE_PARAMETER: u64 = 11;
    const T_STRUCT: u64 = 12;
    const T_ENUM: u64 = 13;
    const T_INTERFACE: u64 = 14;

    /// A running language server connected to a copied test project.
    struct LspSemanticTokensCtx {
        /// The client driving the `fix language-server` subprocess.
        client: LspClient,
        /// The copied project's root directory.
        project_dir: PathBuf,
        /// Held only to keep the temp directory alive for the test's duration.
        _temp_dir: TempDir,
    }

    /// How long the overlay a finished analysis adds to the tokens is waited for.
    const OVERLAY_TIMEOUT: Duration = Duration::from_secs(10);

    /// How long the wait for the overlay sits between two `semanticTokens` requests. Each round
    /// of that wait asks the server for the tokens again, so the gap is sized for a round trip.
    const OVERLAY_POLL_INTERVAL: Duration = Duration::from_millis(100);

    impl LspSemanticTokensCtx {
        /// Start a server on a fresh copy of the `semantic_tokens` project, open
        /// `main.fix`, and wait for an initial elaboration.
        fn setup() -> Self {
            let (temp_dir, project_dir) = setup_test_env("semantic_tokens");
            let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
            client
                .initialize(&project_dir, Duration::from_secs(5))
                .expect("Failed to initialize LSP");
            client
                .open_document(Path::new("main.fix"))
                .expect("Failed to open main.fix");
            // Elaborate the project so the AST overlay has a program whose
            // snapshot matches the (unmodified) buffer.
            client.save_and_wait_for_the_program(Path::new("main.fix"));
            Self {
                client,
                project_dir,
                _temp_dir: temp_dir,
            }
        }

        /// The `file://` URI for a project-relative file path.
        fn file_uri(&self, file: &str) -> String {
            self.client.file_uri(Path::new(file))
        }

        /// Request semantic tokens and return the flat list of per-token type
        /// indices (the 4th element of each 5-tuple in the delta-encoded data).
        fn token_types(&mut self, file: &str) -> Vec<u64> {
            self.token_data(file)
                .chunks_exact(5)
                .map(|c| c[3])
                .collect()
        }

        /// Request semantic tokens and return the delta-encoded numbers of the response.
        fn token_data(&mut self, file: &str) -> Vec<u64> {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/semanticTokens/full",
                    json!({ "textDocument": { "uri": uri } }),
                )
                .expect("Failed to send semanticTokens request");
            let response = self.client.expect_response(id);
            let data = response
                .get("result")
                .and_then(|r| r.get("data"))
                .and_then(|d| d.as_array())
                .expect("Response should have result.data");
            let nums: Vec<u64> = data.iter().filter_map(|v| v.as_u64()).collect();
            assert_eq!(
                nums.len() % 5,
                0,
                "token data length must be a multiple of 5"
            );
            nums
        }

        /// Request semantic tokens and return each one as `(line, column, length)`, decoded from
        /// the delta encoding the protocol carries them in. Line and column are 0-based, and the
        /// length is in UTF-16 code units.
        fn token_positions(&mut self, file: &str) -> Vec<(u64, u64, u64)> {
            let mut positions = vec![];
            let (mut line, mut col) = (0u64, 0u64);
            for token in self.token_data(file).chunks_exact(5) {
                let (delta_line, delta_start, length) = (token[0], token[1], token[2]);
                line += delta_line;
                col = if delta_line == 0 {
                    col + delta_start
                } else {
                    delta_start
                };
                positions.push((line, col, length));
            }
            positions
        }

        /// Request semantic tokens and return the type of each token that starts at `(line,
        /// column)`, 0-based.
        fn token_types_at(&mut self, file: &str, line: u64, column: u64) -> Vec<u64> {
            let positions = self.token_positions(file);
            let types = self.token_types(file);
            positions
                .into_iter()
                .zip(types)
                .filter(|((l, c, _), _)| (*l, *c) == (line, column))
                .map(|(_, t)| t)
                .collect()
        }

        /// Like `token_types`, but waits for the AST overlay to be applied: the
        /// diagnostics result can be picked up by the server's main loop slightly
        /// after the progress-end notification, so retry until a typechecked
        /// token (a local variable, which only the overlay emits) appears.
        fn token_types_with_overlay(&mut self, file: &str) -> Vec<u64> {
            let types_with_overlay = poll_every(OVERLAY_POLL_INTERVAL, OVERLAY_TIMEOUT, || {
                let types = self.token_types(file);
                types.contains(&T_VARIABLE).then_some(types)
            });
            types_with_overlay.unwrap_or_else(|| self.token_types(file))
        }

        /// Replace the whole content of `file` via a `didChange` notification.
        fn change_text(&mut self, file: &str, text: &str) {
            let uri = self.file_uri(file);
            self.client
                .send_notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": 99 },
                        "contentChanges": [ { "text": text } ]
                    }),
                )
                .expect("Failed to send didChange");
        }

        /// Shut the server down, and fail the test if its reader thread met a protocol error.
        fn shutdown(mut self) {
            self.client.shutdown().expect("Failed to shutdown LSP");
            self.client
                .verify_no_protocol_error()
                .expect("Reader thread should not error");
        }
    }

    /// Verifies that no two tokens of one response cover the same character, which the protocol
    /// requires of every response. A name written with its namespace (`Std::I64`) is where this is
    /// easiest to break: the overlay knows the whole path names one type, while the base layer
    /// colors the namespace and the type separately, so an overlay token spanning the path lands on
    /// top of the base layer's.
    #[test]
    fn test_semantic_tokens_do_not_overlap() {
        let mut ctx = LspSemanticTokensCtx::setup();
        // Wait for the overlay, which is the layer that can produce a token spanning a whole path.
        ctx.token_types_with_overlay("main.fix");
        let positions = ctx.token_positions("main.fix");
        for pair in positions.windows(2) {
            let (line, col, length) = pair[0];
            let (next_line, next_col, _) = pair[1];
            if line == next_line {
                assert!(
                    col + length <= next_col,
                    "tokens overlap on line {}: one covers columns {}..{}, the next starts at {}",
                    line,
                    col,
                    col + length,
                    next_col
                );
            }
        }
        ctx.shutdown();
    }

    /// Verifies that once the file type-checks, the overlay classifies symbols
    /// precisely: locals vs globals, struct/union/trait names, type variables,
    /// union variants and field accessors — while the base layer keeps coloring
    /// comments, strings, keywords and built-in types.
    #[test]
    fn test_semantic_tokens_overlay_precise_classification() {
        let mut ctx = LspSemanticTokensCtx::setup();
        let types = ctx.token_types_with_overlay("main.fix");

        let want = [
            (T_VARIABLE, "local variable"),      // p, s, n, x, y
            (T_FUNCTION, "global function"),     // println, size, pair
            (T_STRUCT, "struct type"),           // Point
            (T_ENUM, "union type"),              // Shape
            (T_INTERFACE, "trait"),              // Sizer
            (T_TYPE_PARAMETER, "type variable"), // a, b in `pair`
            (T_ENUM_MEMBER, "union variant"),    // dot, seg
            (T_PROPERTY, "field accessor"),      // @x, @y
            (T_KEYWORD, "keyword"),              // let, type, trait, ...
            (T_TYPE, "built-in type"),           // I64
            (T_STRING, "string"),                // "done"
            (T_COMMENT, "comment"),
        ];
        for (t, label) in want {
            assert!(
                types.contains(&t),
                "expected {} (type {}) token, got types: {:?}",
                label,
                t,
                types
            );
        }

        ctx.shutdown();
    }

    /// Verifies that a field a struct literal writes as its name alone (`Point { x, y: 0 }`,
    /// line 36) is colored once, as the local variable that name also writes.
    #[test]
    fn test_semantic_tokens_field_shorthand_colored_as_its_value() {
        let mut ctx = LspSemanticTokensCtx::setup();
        ctx.token_types_with_overlay("main.fix");
        assert_eq!(ctx.token_types_at("main.fix", 36, 24), vec![T_VARIABLE]);
        assert_eq!(ctx.token_types_at("main.fix", 36, 27), vec![T_PROPERTY]);
        ctx.shutdown();
    }

    /// Verifies that a field a struct pattern writes as its name alone (`Point { x, y: _ }`,
    /// line 39) is colored once, as the variable that name also binds.
    #[test]
    fn test_semantic_tokens_pattern_field_shorthand_colored_as_its_binder() {
        let mut ctx = LspSemanticTokensCtx::setup();
        ctx.token_types_with_overlay("main.fix");
        assert_eq!(ctx.token_types_at("main.fix", 39, 29), vec![T_VARIABLE]);
        assert_eq!(ctx.token_types_at("main.fix", 39, 32), vec![T_PROPERTY]);
        ctx.shutdown();
    }

    /// Verifies that a binder written with a type annotation (`let k : I64 = 1;`, line 42) is
    /// colored as a local variable over its name alone, leaving the annotation to the base layer.
    #[test]
    fn test_semantic_tokens_annotated_binder_colored_over_its_name() {
        let mut ctx = LspSemanticTokensCtx::setup();
        ctx.token_types_with_overlay("main.fix");
        assert_eq!(ctx.token_types_at("main.fix", 42, 24), vec![T_VARIABLE]);
        let positions = ctx.token_positions("main.fix");
        assert!(
            positions.contains(&(42, 24, 1)),
            "a token covers `k` alone: {:?}",
            positions
        );
        ctx.shutdown();
    }

    /// Verifies that a global function written with its namespace (`Main::shorthand(1)`, line 45)
    /// is colored as a function over its name alone, leaving the namespace to the base layer.
    #[test]
    fn test_semantic_tokens_qualified_value_colored_over_its_name() {
        let mut ctx = LspSemanticTokensCtx::setup();
        ctx.token_types_with_overlay("main.fix");
        assert_eq!(ctx.token_types_at("main.fix", 45, 23), vec![T_FUNCTION]);
        let positions = ctx.token_positions("main.fix");
        assert!(
            positions.contains(&(45, 23, 9)),
            "a token covers `shorthand` alone: {:?}",
            positions
        );
        ctx.shutdown();
    }

    /// Verifies that on a broken / drifted buffer the server still responds with
    /// the base lexical layer, and withholds the AST overlay, which would be
    /// misaligned there: the answer carries base-layer token types alone.
    #[test]
    fn test_semantic_tokens_base_layer_survives_broken_buffer() {
        let mut ctx = LspSemanticTokensCtx::setup();

        // Drift the buffer away from the elaborated snapshot, with broken
        // syntax (unbalanced paren, unterminated string).
        ctx.change_text(
            "main.fix",
            "module Main;\nadd = |a, b| a + (\n  let q = \"unterminated\n",
        );
        let types = ctx.token_types("main.fix");

        assert!(
            !types.is_empty(),
            "base layer should still produce tokens on a broken buffer"
        );
        assert!(
            types.contains(&T_KEYWORD),
            "base layer should color keywords on a broken buffer, got: {:?}",
            types
        );
        // The overlay must be gated off when the buffer no longer matches the
        // snapshot, so no identifier coloring leaks through.
        assert!(
            !types.contains(&T_FUNCTION) && !types.contains(&T_VARIABLE),
            "overlay must not apply to a drifted buffer, got: {:?}",
            types
        );

        ctx.shutdown();
    }

    /// Verifies that editing one line does not drop the whole file to the base
    /// layer: the AST overlay is kept (per-line) on every line that is unchanged
    /// from the elaborated snapshot, even though the buffer no longer matches it
    /// exactly.
    #[test]
    fn test_semantic_tokens_overlay_survives_single_line_edit() {
        let mut ctx = LspSemanticTokensCtx::setup();
        // Apply the overlay first.
        let _ = ctx.token_types_with_overlay("main.fix");

        // Edit a single body line; the type/trait/struct definitions on other
        // lines are untouched.
        let original = fs::read_to_string(ctx.project_dir.join("main.fix")).expect("read main.fix");
        let edited = original.replace("let n = p.size;", "let n = p.size; // tweak");
        assert_ne!(original, edited, "the edit should change the buffer");
        ctx.change_text("main.fix", &edited);

        let types = ctx.token_types_with_overlay("main.fix");
        for (t, label) in [
            (T_STRUCT, "struct"),
            (T_ENUM, "enum"),
            (T_INTERFACE, "interface"),
            (T_TYPE_PARAMETER, "type parameter"),
            (T_VARIABLE, "variable"),
            (T_FUNCTION, "function"),
        ] {
            assert!(
                types.contains(&t),
                "overlay {} should survive a single-line edit, got: {:?}",
                label,
                types
            );
        }

        ctx.shutdown();
    }

    /// Verifies that when diagnostics finish, the server prompts the client to
    /// re-request semantic tokens (`workspace/semanticTokens/refresh`);
    /// otherwise the client keeps the base-layer-only result it fetched before
    /// elaboration completed and the overlay never appears.
    #[test]
    fn test_semantic_tokens_refresh_sent_after_diagnostics() {
        let ctx = LspSemanticTokensCtx::setup();

        let mut saw_refresh = false;
        while let Some(msg) = ctx.client.pop_message() {
            if msg.get("method").and_then(|m| m.as_str())
                == Some("workspace/semanticTokens/refresh")
            {
                saw_refresh = true;
                break;
            }
        }
        assert!(
            saw_refresh,
            "server should send workspace/semanticTokens/refresh after diagnostics complete"
        );

        ctx.shutdown();
    }
}
