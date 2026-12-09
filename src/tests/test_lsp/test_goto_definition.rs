// LSP integration tests for `textDocument/definition`, focused on
// jumping from a local-name use to its binder (let / match / lambda /
// struct-destructure), plus a regression on global values.

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::LspClient;
    use serde_json::{json, Value};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };
    use tempfile::TempDir;

    /// A running language server over a private copy of one fixture project, with that
    /// project's files open.
    struct LspTestCtx {
        /// The connection to the running server.
        client: LspClient,
        /// Holds the temporary directory containing the copy alive; dropping it deletes
        /// the copy.
        _temp_dir: TempDir,
    }

    impl LspTestCtx {
        /// Start a server over a fresh copy of `project_name` and open each of `files`, paths
        /// relative to the project root, in the given order. Returns once the last of them has
        /// been elaborated, so the program the jumps are answered from is in place.
        fn setup(project_name: &str, files: &[&str]) -> Self {
            let (temp_dir, project_dir) = setup_test_env(project_name);
            let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
            client
                .initialize(&project_dir, Duration::from_secs(5))
                .expect("Failed to initialize LSP");
            for f in files {
                client
                    .open_document(Path::new(f))
                    .unwrap_or_else(|_| panic!("Failed to open {}", f));
            }
            let trigger_file = files.last().unwrap();
            client.save_and_wait_for_the_program(Path::new(trigger_file));
            Self {
                client,
                _temp_dir: temp_dir,
            }
        }

        /// The `file://` URI the server knows `file` by, `file` being a path relative to the
        /// project root.
        fn file_uri(&self, file: &str) -> String {
            self.client.file_uri(Path::new(file))
        }

        /// Send textDocument/definition and return the result value (the LSP
        /// server returns either a single Location or null).
        fn goto_definition(&mut self, file: &str, line: u32, col: u32) -> Value {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/definition",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col }
                    }),
                )
                .expect("Failed to send definition request");
            let response = self.client.expect_response(id);
            response
                .get("result")
                .cloned()
                .expect("Response should have a result field")
        }

        /// Shut the server down, and fail the test if its reader thread met a protocol error.
        fn shutdown(mut self) {
            self.client.shutdown().expect("Failed to shutdown LSP");
            self.client
                .verify_no_protocol_error()
                .expect("Reader thread should not have errors");
        }
    }

    /// Read the substring of `file` covered by an LSP range.
    fn read_text_at_range(file: &Path, range: &Value) -> String {
        let content =
            fs::read_to_string(file).unwrap_or_else(|_| panic!("Failed to read file: {:?}", file));
        let lines: Vec<&str> = content.lines().collect();
        let sl = range["start"]["line"].as_u64().unwrap() as usize;
        let sc = range["start"]["character"].as_u64().unwrap() as usize;
        let el = range["end"]["line"].as_u64().unwrap() as usize;
        let ec = range["end"]["character"].as_u64().unwrap() as usize;
        if sl == el {
            lines[sl][sc..ec].to_string()
        } else {
            let mut text = lines[sl][sc..].to_string();
            for i in (sl + 1)..el {
                text.push('\n');
                text.push_str(lines[i]);
            }
            text.push('\n');
            text.push_str(&lines[el][..ec]);
            text
        }
    }

    /// Assert the jump landed on the given file at the expected line/column,
    /// and that the range's text equals `expected_text`.
    fn assert_location(
        result: &Value,
        ctx: &LspTestCtx,
        file: &str,
        line: u32,
        col: u32,
        expected_text: &str,
    ) {
        assert!(result.is_object(), "Expected a Location, got {:?}", result);
        let uri = result["uri"].as_str().expect("Location should have uri");
        let expected_uri = ctx.file_uri(file);
        assert_eq!(
            uri, expected_uri,
            "Definition should be in {}, got {}",
            file, uri
        );

        let range = result.get("range").expect("Location should have range");
        let actual_line = range["start"]["line"].as_u64().unwrap() as u32;
        let actual_col = range["start"]["character"].as_u64().unwrap() as u32;
        assert_eq!(
            (actual_line, actual_col),
            (line, col),
            "Definition start should be at ({}, {}), got ({}, {})",
            line,
            col,
            actual_line,
            actual_col
        );

        let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
        let text = read_text_at_range(&file_path, range);
        assert_eq!(
            text, expected_text,
            "Text at definition range should be `{}`, got `{}`",
            expected_text, text
        );
    }

    // -----------------------------------------------------------------------
    // Tests
    // -----------------------------------------------------------------------

    /// Simple let: cursor on `x` in `x + 1` should jump to the `x` binder.
    #[test]
    fn test_goto_local_simple_let() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 10, col 4.
        let result = ctx.goto_definition("lib.fix", 10, 4);
        // Binder at line 9, col 8.
        assert_location(&result, &ctx, "lib.fix", 9, 8, "x");
        ctx.shutdown();
    }

    /// Lambda argument: cursor on `a` in `a + 1` should jump to `|a|`.
    #[test]
    fn test_goto_local_lambda_arg() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 16, col 14.
        let result = ctx.goto_definition("lib.fix", 16, 14);
        // Binder (the `a` inside `|a|`) at line 16, col 11.
        assert_location(&result, &ctx, "lib.fix", 16, 11, "a");
        ctx.shutdown();
    }

    /// Match arm (union payload): cursor on `h` after `=>` jumps to `one(h)` binder.
    #[test]
    fn test_goto_local_match_union_arm() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 27, col 18.
        let result = ctx.goto_definition("lib.fix", 27, 18);
        // Binder at line 27, col 12.
        assert_location(&result, &ctx, "lib.fix", 27, 12, "h");
        ctx.shutdown();
    }

    /// Match arm (tuple pattern): cursor on `hh` after `=>` jumps to tuple binder.
    #[test]
    fn test_goto_local_match_tuple_arm() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 28, col 24.
        let result = ctx.goto_definition("lib.fix", 28, 24);
        // Binder at line 28, col 13.
        assert_location(&result, &ctx, "lib.fix", 28, 13, "hh");
        ctx.shutdown();
    }

    /// Struct-destructuring `let Point { px : a, py : b }`: cursor on `a` use → struct-field binder.
    #[test]
    fn test_goto_local_struct_destructure() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 41, col 4.
        let result = ctx.goto_definition("lib.fix", 41, 4);
        // Binder at line 40, col 21.
        assert_location(&result, &ctx, "lib.fix", 40, 21, "a");
        ctx.shutdown();
    }

    /// Shadowing: cursor on `s` inside the inner scope should resolve to the inner `let s = 2`.
    #[test]
    fn test_goto_local_shadowing() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Use at line 52, col 4.
        let result = ctx.goto_definition("lib.fix", 52, 4);
        // The inner binder at line 51, col 8, which shadows the one at line 50.
        assert_location(&result, &ctx, "lib.fix", 51, 8, "s");
        ctx.shutdown();
    }

    // --- The `if` that `&&` desugars to ---
    //
    // `parse_expr_and` builds a synthesized `expr_if` for each `&&`, and gives it the span
    // uniting its two operands. `ExprNode::find_node_at` walks into a node only through its
    // span, so that span is what keeps the operands of `&&` reachable — to
    // goto-definition here, and to hover and find-references alike.

    /// Cursor on `b` of `b >= 0` (LHS of `&&`).
    #[test]
    fn test_goto_local_and_lhs() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // First `b` in `    if b >= 0 && b < 10 { b } else { 0 - b }` (line 77, col 7).
        let result = ctx.goto_definition("lib.fix", 77, 7);
        // Should jump to `let b = 5 in` binder at line 76, col 8.
        assert_location(&result, &ctx, "lib.fix", 76, 8, "b");
        ctx.shutdown();
    }

    /// Cursor on `b` of `b < 10` (RHS of `&&`).
    #[test]
    fn test_goto_local_and_rhs() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Second `b` (line 77, col 17).
        let result = ctx.goto_definition("lib.fix", 77, 17);
        assert_location(&result, &ctx, "lib.fix", 76, 8, "b");
        ctx.shutdown();
    }

    /// Cursor on `b` inside `{ b }`, the THEN branch of the user-written `if`.
    #[test]
    fn test_goto_local_and_then_branch() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // `b` in `{ b }` (line 77, col 26).
        let result = ctx.goto_definition("lib.fix", 77, 26);
        assert_location(&result, &ctx, "lib.fix", 76, 8, "b");
        ctx.shutdown();
    }

    /// Regression: clicking a global name still jumps via `decl_src`.
    #[test]
    fn test_goto_global_regression() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // `simple_let` use at line 66, col 13.
        let result = ctx.goto_definition("lib.fix", 66, 13);
        // The global's declaration is on line 7 (`simple_let : I64;`) starting at col 0.
        assert!(result.is_object(), "Expected a Location, got {:?}", result);
        let uri = result["uri"].as_str().unwrap();
        assert_eq!(uri, ctx.file_uri("lib.fix"));
        let range = result.get("range").unwrap();
        let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
        let text = read_text_at_range(&file_path, range);
        assert_eq!(text, "simple_let", "Expected to land on `simple_let` decl");
        ctx.shutdown();
    }

    /// Cursor on a name inside `DEPRECATED[...]` should jump to the decl.
    #[test]
    fn test_goto_from_deprecated_pragma_name() {
        let mut ctx = LspTestCtx::setup("rename_pragmas", &["main.fix"]);
        // Line 4: `DEPRECATED[old_func, "Use new_func."];`
        let result = ctx.goto_definition("main.fix", 4, 11);
        assert!(result.is_object(), "Expected a Location, got {:?}", result);
        let uri = result["uri"].as_str().unwrap();
        let range = result.get("range").unwrap();
        let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
        let text = read_text_at_range(&file_path, range);
        assert_eq!(text, "old_func");
        ctx.shutdown();
    }

    /// Cursor on a name inside `FFI_EXPORT[...]` should jump to the decl.
    #[test]
    fn test_goto_from_ffi_export_pragma_name() {
        let mut ctx = LspTestCtx::setup("rename_pragmas", &["main.fix"]);
        // Line 5: `FFI_EXPORT[old_func, c_old_func];`
        let result = ctx.goto_definition("main.fix", 5, 11);
        assert!(result.is_object(), "Expected a Location, got {:?}", result);
        let uri = result["uri"].as_str().unwrap();
        let range = result.get("range").unwrap();
        let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
        let text = read_text_at_range(&file_path, range);
        assert_eq!(text, "old_func");
        ctx.shutdown();
    }

    /// The name a value is declared and defined under — a global value's, and a trait member's in
    /// an implementation — is answered like any other position: the server replies that there is
    /// nowhere to jump to, and goes on serving.
    ///
    /// The cursor lands there whenever the programmer asks for the definition of the value they
    /// are looking at, and the reply is the whole of what the request can say about it. A handler
    /// that treats the case as one that cannot arise ends the server process, which takes the
    /// diagnostics, the completion and the hover of the session with it.
    #[test]
    fn test_goto_from_the_name_a_value_is_declared_under() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        // Line 7 is `simple_let : I64;`, line 8 is `simple_let = (`, and line 86 is the
        // `doubled = |n| n * 2;` of the implementation of `Doubled` for `I64`. Each carries the
        // name it declares at its start.
        for (line, character) in [(7, 0), (7, 3), (8, 0), (8, 3), (86, 4), (86, 8)] {
            let result = ctx.goto_definition("lib.fix", line, character);
            assert!(
                result.is_null(),
                "the name at ({}, {}) is declared where it stands, so the reply is expected to \
                 name no location, but it is {:?}",
                line,
                character,
                result
            );
        }
        ctx.shutdown();
    }

    /// Go to definition on a use of a type alias jumps to the name the alias is declared under.
    #[test]
    fn test_goto_type_alias() {
        let mut ctx = LspTestCtx::setup("rename_type_alias_uses", &["main.fix"]);
        // `MyS` of `f : MyS -> S;` at line 25, col 4.
        let result = ctx.goto_definition("main.fix", 25, 4);
        assert_location(&result, &ctx, "main.fix", 3, 5, "MyS");
        ctx.shutdown();
    }

    /// Go to definition on the type written as the namespace of an accessor (`Point` of
    /// `::Lib::Point::@x`) jumps to the type.
    #[test]
    fn test_goto_type_written_as_the_namespace_of_an_accessor() {
        let mut ctx = LspTestCtx::setup("rename_qualified_types", &["lib.fix", "main.fix"]);
        let result = ctx.goto_definition("main.fix", 12, 23);
        assert_location(&result, &ctx, "lib.fix", 2, 5, "Point");
        ctx.shutdown();
    }

    /// Go to definition on a use of a trait member (`mark` of `::Lib::Marker::mark`) and of an
    /// associated type (`Held` of `::Lib::Holder::Held`) jumps to where the trait declares it.
    #[test]
    fn test_goto_trait_member_and_associated_type_jumps_to_the_trait() {
        let mut ctx = LspTestCtx::setup("rename_qualified_types", &["lib.fix", "main.fix"]);
        let result = ctx.goto_definition("main.fix", 6, 28);
        assert_location(&result, &ctx, "lib.fix", 5, 4, "mark");
        let result = ctx.goto_definition("main.fix", 8, 22);
        assert_location(&result, &ctx, "lib.fix", 13, 9, "Held");
        ctx.shutdown();
    }
}
