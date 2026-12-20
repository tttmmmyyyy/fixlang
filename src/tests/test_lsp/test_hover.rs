//! LSP integration tests for `textDocument/hover`. These cover hover on
//! local variables and the shape of the type shown — concrete types,
//! generic type variables (`a`), opaque types, and `_` wildcard pattern
//! binders — plus `_` type wildcards in annotations, and hover around
//! `Std::#hole` placeholders (where hover must still serve the surrounding
//! locals' inferred types even though ERR_HOLE rejects the value).

#[cfg(test)]
mod tests {
    use super::super::case_project::open_analyzed_session;
    use super::super::lsp_client::LspClient;
    use serde_json::{json, Value};
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    use tempfile::TempDir;

    /// Per-test LSP harness: owns the running language server, the
    /// temp directory holding the copied project, and the project
    /// path itself.
    struct LspTestCtx {
        /// The connection to the running server.
        client: LspClient,
        /// The copy of the fixture project the server was started on.
        project_dir: PathBuf,
        /// Holds the temporary directory containing `project_dir` alive; dropping
        /// it deletes the copy.
        _temp_dir: TempDir,
    }

    impl LspTestCtx {
        /// Spin up an LSP server for `project_name`, open the listed
        /// files, and wait for diagnostics on the last one before
        /// returning.
        fn setup(project_name: &str, files: &[&str]) -> Self {
            let (temp_dir, project_dir, client) = open_analyzed_session(project_name, files);
            Self {
                client,
                project_dir,
                _temp_dir: temp_dir,
            }
        }

        /// Build a `file://` URI for `file` relative to the project root.
        fn file_uri(&self, file: &str) -> String {
            self.client.file_uri(Path::new(file))
        }

        /// Send textDocument/hover and return the result value (the LSP
        /// server returns either a Hover object or null).
        fn hover(&mut self, file: &str, line: u32, col: u32) -> Value {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/hover",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col }
                    }),
                )
                .expect("Failed to send hover request");
            let response = self.client.expect_response(id);
            response
                .get("result")
                .cloned()
                .expect("Response should have a result field")
        }

        /// Shut the server down; panics if it fails to exit or if its reader
        /// thread met a protocol error.
        fn shutdown(mut self) {
            self.client.shutdown().expect("Failed to shutdown LSP");
            self.client
                .verify_no_protocol_error()
                .expect("Reader thread should not have errors");
        }
    }

    /// Extract the markdown text from a Hover JSON value
    /// (`hover.contents` is a `MarkupContent { kind, value }`).
    fn hover_text(hover: &Value) -> Option<String> {
        let contents = hover.get("contents")?;
        contents
            .get("value")
            .and_then(|v| v.as_str())
            .map(String::from)
    }

    /// Hover on local variables inside a hole-bearing expression must
    /// still show their inferred types. The check_type pass is allowed
    /// to fail (with ERR_HOLE), but the typed expression must be
    /// preserved so the LSP can serve hover.
    #[test]
    fn test_hover_local_in_hole_expression() {
        let mut ctx = LspTestCtx::setup("hover_with_hole", &["main.fix"]);

        // Source layout (1-based for human reading):
        //
        //   8: fact : I64 -> I64 = |n| (
        //   9:     Iterator::range(0, n).fold(1, |i, acc| )
        //  10: );
        //
        // Hover on `i` (line index 8, char 35) — should show `I64`.
        // Hover on `acc` (line index 8, char 38) — should show `I64`.

        let i_hover = ctx.hover("main.fix", 8, 35);
        let i_text = hover_text(&i_hover).expect("hover on `i` should return content");
        assert!(
            i_text.contains("I64"),
            "hover on `i` should mention I64. Got: {:?}",
            i_text
        );

        let acc_hover = ctx.hover("main.fix", 8, 38);
        let acc_text = hover_text(&acc_hover).expect("hover on `acc` should return content");
        assert!(
            acc_text.contains("I64"),
            "hover on `acc` should mention I64. Got: {:?}",
            acc_text
        );

        ctx.shutdown();
    }

    /// The hole-bearing source must produce a `missing-expression`
    /// diagnostic via `textDocument/publishDiagnostics`. The LSP
    /// surface is what end users (IDE plugins) consume, so we verify
    /// the wire format directly.
    #[test]
    fn test_hole_publishes_diagnostic() {
        let ctx = LspTestCtx::setup("hover_with_hole", &["main.fix"]);

        let diagnostics = ctx.client.get_diagnostics(Path::new("main.fix"));
        let hole_diag = diagnostics.iter().find(|d| {
            d.get("code")
                .and_then(|c| c.as_str())
                .map(|c| c == "missing-expression")
                .unwrap_or(false)
        });
        assert!(
            hole_diag.is_some(),
            "Expected a 'missing-expression' diagnostic on the hole-bearing main.fix. Got: {:?}",
            diagnostics
        );
        let hole_diag = hole_diag.unwrap();

        // Severity should be Error (1 in LSP protocol).
        let severity = hole_diag
            .get("severity")
            .and_then(|s| s.as_u64())
            .expect("diagnostic should have a severity");
        assert_eq!(
            severity, 1,
            "ERR_HOLE should have Error severity (1). Got: {}",
            severity
        );

        // Message should mention the inferred type.
        let message = hole_diag
            .get("message")
            .and_then(|m| m.as_str())
            .expect("diagnostic should have a message");
        assert!(
            message.contains("Expected expression of type"),
            "diagnostic message should match the ERR_HOLE template. Got: {:?}",
            message
        );

        ctx.shutdown();
    }

    /// goto-definition on a local variable inside a hole-bearing
    /// expression must still resolve to the binder. This guards
    /// against a regression where ERR_HOLE rejection might also throw
    /// away the typed expression and break other LSP features.
    #[test]
    fn test_goto_definition_works_around_hole() {
        let mut ctx = LspTestCtx::setup("hover_with_hole", &["main.fix"]);

        // Source line 8 (1-based 9):
        //   Iterator::range(0, n).fold(1, |i, acc| )
        //
        // Goto-definition on the second `n` (the use inside the
        // `range(0, n)` call). Should jump to the lambda parameter
        // `n` on line 7 (1-based 8): `fact : I64 -> I64 = |n| (`.
        // Char positions are 0-based.
        let uri = ctx.file_uri("main.fix");
        let id = ctx
            .client
            .send_request(
                "textDocument/definition",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": 8, "character": 23 }
                }),
            )
            .expect("Failed to send definition request");
        let response = ctx.client.expect_response(id);
        let result = response
            .get("result")
            .cloned()
            .expect("Response should have a result field");
        assert!(
            !result.is_null(),
            "goto-definition on local `n` near the hole should resolve, but got null"
        );

        ctx.shutdown();
    }

    /// Hover on a local variable whose inferred type is a generic type
    /// variable must display that variable, normalized to `a`, `b`, ....
    /// Here `my_fill : I64 -> a -> Array a`, so `elem` has type `a` both at
    /// its binder and at its use inside `fill`.
    #[test]
    fn test_hover_generic_local_shows_type_variable() {
        let mut ctx = LspTestCtx::setup("hover_generic", &["main.fix"]);

        // Source line index 2 (1-based line 3):
        //   my_fill : I64 -> a -> Array a = |len, elem| Array::fill(len, elem);
        //                                         ^col 38 (binder)    ^col 61 (use)
        // `len` (col 33) is concrete I64; `elem` is the generic `a`.
        let elem_binder = ctx.hover("main.fix", 2, 38);
        let text = hover_text(&elem_binder).expect("hover on `elem` binder should return content");
        assert!(
            text.contains("elem : a"),
            "hover on the `elem` binder should show `elem : a`. Got: {:?}",
            text
        );

        let elem_use = ctx.hover("main.fix", 2, 61);
        let text = hover_text(&elem_use).expect("hover on `elem` use should return content");
        assert!(
            text.contains("elem : a"),
            "hover on the `elem` use inside `fill` should show `elem : a`. Got: {:?}",
            text
        );

        // Contrast: the neighbouring `len` is a concrete I64, not a variable.
        let len_hover = ctx.hover("main.fix", 2, 33);
        let text = hover_text(&len_hover).expect("hover on `len` should return content");
        assert!(
            text.contains("len : Std::I64"),
            "hover on `len` should show `len : Std::I64`. Got: {:?}",
            text
        );

        ctx.shutdown();
    }

    /// Hover on a `_` wildcard binder shows `_ : <type>` — the type the `_`
    /// matched — and never surfaces the compiler-internal `#wildcard{N}`
    /// name the parser assigns to it.
    #[test]
    fn test_hover_wildcard_local_shows_type() {
        let mut ctx = LspTestCtx::setup("hover_wildcard", &["main.fix"]);

        // line 3: `    let _ = x + 100;` — the `_` (col 8) matches an I64.
        let let_wild = ctx.hover("main.fix", 3, 8);
        let text = hover_text(&let_wild).expect("hover on `let _` should return content");
        assert!(
            text.contains("_ : Std::I64"),
            "hover on `let _` should show `_ : Std::I64`. Got: {:?}",
            text
        );
        assert!(
            !text.contains("#wildcard"),
            "hover on `_` leaked the internal name. Got: {:?}",
            text
        );

        // line 7: `ignore_arg : a -> I64 = |_| 42;` — the `_` (col 25) is the
        // generic argument `a`.
        let lam_wild = ctx.hover("main.fix", 7, 25);
        let text = hover_text(&lam_wild).expect("hover on `|_|` should return content");
        assert!(
            text.contains("_ : a"),
            "hover on the `|_|` binder should show `_ : a`. Got: {:?}",
            text
        );
        assert!(
            !text.contains("#wildcard"),
            "hover on `_` leaked the internal name. Got: {:?}",
            text
        );

        // line 11: `    let (_, s) = pair;` — the `_` (col 9) nested inside a
        // tuple pattern is the first component, an I64.
        let nested_wild = ctx.hover("main.fix", 11, 9);
        let text = hover_text(&nested_wild).expect("hover on nested `_` should return content");
        assert!(
            text.contains("_ : Std::I64"),
            "hover on the tuple-nested `_` should show `_ : Std::I64`. Got: {:?}",
            text
        );
        assert!(
            !text.contains("#wildcard"),
            "hover on `_` leaked the internal name. Got: {:?}",
            text
        );

        ctx.shutdown();
    }

    /// Hover on a local variable whose inferred type is an opaque type
    /// (the return of `Iterator::range`/`map`, resolved lazily) still
    /// serves a `name : type` hover. The concrete rendering of the opaque
    /// type constructors is intentionally left unasserted here; what must
    /// hold is that hover works and never leaks the `#wrap_opaque` wrapper
    /// the opaque desugaring inserts around the value.
    #[test]
    fn test_hover_opaque_local_serves_type_without_internal_wrapper() {
        let mut ctx = LspTestCtx::setup("hover_opaque", &["main.fix"]);

        // line 4: `    let iter = Iterator::range(0, n).map(|idx| x);` (binder)
        // line 5: `    iter` (use). Both resolve to the same opaque type.
        for (line, col) in [(4u32, 8u32), (5, 4)] {
            let hover = ctx.hover("main.fix", line, col);
            let text = hover_text(&hover).unwrap_or_else(|| {
                panic!(
                    "hover on `iter` at ({}, {}) should return content",
                    line, col
                )
            });
            assert!(
                text.contains("iter :"),
                "hover on `iter` at ({}, {}) should show `iter : <type>`. Got: {:?}",
                line,
                col,
                text
            );
            assert!(
                !text.contains("#wrap_opaque"),
                "hover on `iter` at ({}, {}) leaked the opaque wrapper name. Got: {:?}",
                line,
                col,
                text
            );
        }

        ctx.shutdown();
    }

    /// Hover on a local variable whose type is an associated type of an opaque type that a trait
    /// constraint is on shows that associated type as the signature writes it.
    #[test]
    fn test_hover_writes_an_associated_type_of_an_opaque_type() {
        let mut ctx = LspTestCtx::setup("hover_opaque_associated_type", &["main.fix"]);

        // line 6: `    let first = numbers(3).advance.as_some.@1;` (binder)
        let hover = ctx.hover("main.fix", 6, 8);
        let text = hover_text(&hover).expect("hover on `first` should return content");
        assert!(
            text.contains("first : Std::Iterator::Item Main::numbers::?it"),
            "hover on `first` should write its type as the associated type. Got: {:?}",
            text
        );

        ctx.shutdown();
    }

    /// Hovering a `_` type wildcard in an annotation shows the type it was
    /// inferred to: a concrete type, a generic type variable, the type
    /// constructor a higher-kinded wildcard resolved to, or a function's
    /// opaque return type. Covers wildcards in both expression and pattern
    /// (let-binding) annotations, and two independent wildcards in one
    /// annotation disambiguated by position. The internal `#typewildcard` /
    /// `#a` names the compiler uses for wildcards must never leak.
    #[test]
    fn test_hover_type_wildcard_shows_inferred_type() {
        let mut ctx = LspTestCtx::setup("hover_type_wildcard", &["main.fix"]);
        let src = fs::read_to_string(ctx.project_dir.join("main.fix"))
            .expect("should read the copied main.fix");
        let lines: Vec<&str> = src.lines().collect();

        // Each case locates a wildcard-bearing line by a unique substring, then
        // pairs the `_`s on that line (left to right) with the `_ = <type>`
        // each must hover as. Matching by content keeps the test stable when
        // the fixture's line numbers shift.
        let cases: &[(&str, &[&str])] = &[
            ("[1, 2, 3]", &["_ = Std::I64"]), // concrete element type
            ("Array::fill", &["_ = a"]),      // generic type variable
            ("* -> *", &["_ = Std::Array"]),  // higher-kinded: the `Array` constructor
            ("(1, true)", &["_ = Std::I64", "_ = Std::Bool"]), // two wildcards, by position
            ("let xs", &["_ = Std::I64"]),    // pattern (let-binding) annotation
            ("counter(3)", &["_ = Main::counter::?it"]), // a function's opaque return type
        ];

        for (needle, expected) in cases {
            let line = lines
                .iter()
                .position(|l| !l.trim_start().starts_with("//") && l.contains(needle))
                .unwrap_or_else(|| panic!("fixture should contain a line with {:?}", needle));
            let cols: Vec<u32> = lines[line]
                .match_indices('_')
                .map(|(i, _)| i as u32)
                .collect();
            assert_eq!(
                cols.len(),
                expected.len(),
                "line {:?} should have {} wildcard(s), found {}",
                needle,
                expected.len(),
                cols.len()
            );
            for (col, want) in cols.iter().zip(*expected) {
                let hover = ctx.hover("main.fix", line as u32, *col);
                let text = hover_text(&hover).unwrap_or_else(|| {
                    panic!(
                        "hover on wildcard at {:?} col {} should return content",
                        needle, col
                    )
                });
                assert!(
                    text.contains(want),
                    "wildcard at {:?} col {} should hover as `{}`, got {:?}",
                    needle,
                    col,
                    want,
                    text
                );
                assert!(
                    !text.contains("#typewildcard") && !text.contains("#a"),
                    "hover at {:?} col {} leaked an internal name: {:?}",
                    needle,
                    col,
                    text
                );
            }
        }

        ctx.shutdown();
    }

    /// Hover on or near the hole position itself should NOT leak the
    /// internal `Std::#hole` name. The user has no way to spell `#hole`
    /// in their own code (the parser's `name` rule rejects `#`), so
    /// surfacing it would just expose an implementation detail.
    #[test]
    fn test_hover_on_hole_does_not_leak_internal_name() {
        let mut ctx = LspTestCtx::setup("hover_with_hole", &["main.fix"]);

        // The hole sits where the lambda body would have been:
        //   Iterator::range(0, n).fold(1, |i, acc| )
        //                                          ^^ position of the empty body
        // Hover at the closing `)` of the fold call (line 8, char 43-44)
        // and a few characters around — none should mention `#hole`.
        for col in 39..=44 {
            let hover = ctx.hover("main.fix", 8, col);
            if let Some(text) = hover_text(&hover) {
                assert!(
                    !text.contains("#hole"),
                    "hover at col {} leaked the internal `#hole` name. Got: {:?}",
                    col,
                    text
                );
            }
        }

        ctx.shutdown();
    }

    /// A file whose trait aliases name one trait along two paths is served like any other.
    ///
    /// What an alias stands for is worked out before the file's values are looked at, so an alias
    /// the compiler refuses stops the whole file from being typed and every request about it comes
    /// back empty. The refusal is anchored where the offending alias is defined, which for an alias
    /// of the standard library is a file the programmer never opened -- so the editor shows a file
    /// that answers nothing and says nothing.
    #[test]
    fn test_hover_with_trait_alias_reachable_along_two_paths() {
        let mut ctx = LspTestCtx::setup("hover_trait_alias_two_paths", &["main.fix"]);

        // Source layout (1-based for human reading):
        //
        //  13:     let described = describe(3, 5);
        //
        // `describe` is constrained by an alias that names `Additive` along two paths.
        let hover = ctx.hover("main.fix", 12, 10);
        let text = hover_text(&hover).expect("hover on `described` should return content");
        assert!(
            text.contains("String"),
            "hover on `described` should show its type. Got: {:?}",
            text
        );

        let diagnostics = ctx.client.get_diagnostics(Path::new("main.fix"));
        assert!(
            diagnostics.is_empty(),
            "the file compiles, so nothing is expected, but the diagnostics are {:?}",
            diagnostics
        );

        ctx.shutdown();
    }

    /// Hover shows the Fix example of a doc comment without its hidden lines, and with its info
    /// string replaced by `fix`.
    #[test]
    fn test_hover_hides_the_hidden_lines_of_a_fix_example() {
        let mut ctx = LspTestCtx::setup("hover_doc_example", &["main.fix"]);

        // Source layout (1-based for human reading):
        //
        //  14: main : IO () = println(double(1).to_string);
        let hover = ctx.hover("main.fix", 13, 23);
        let text = hover_text(&hover).expect("hover on `double` should return content");
        assert!(
            text.contains("```fix\nlet x = double(21);\nassert_eq(|_|\"\", x, 42)\n```"),
            "the example is shown without its hidden lines and its mark. Got: {:?}",
            text
        );

        ctx.shutdown();
    }

    /// Hover on a global value, at a use of it and at its declaration, shows its signature as it was
    /// written: with its type aliases, its generalized type variables renamed `a`, `b`, ..., and its
    /// opaque type variable under its own name.
    #[test]
    fn test_hover_shows_the_signature_with_its_type_aliases() {
        let mut ctx = LspTestCtx::setup("signature_with_alias", &["main.fix"]);

        // Each value, with the positions of its declaration and of a use of it.
        for (signature, positions) in [
            (
                "Main::relabel : [a : Std::ToString] (a -> b) -> Main::Named a -> Main::Named b",
                [(12, 0), (20, 16)],
            ),
            (
                "Main::repeat_named : [?it : Std::Iterator, Std::Iterator::Item ?it = a] Std::I64 -> Main::Named a -> ?it",
                [(15, 0), (21, 14)],
            ),
            (
                "Main::Labeled::label : [a : Main::Labeled] Main::Named a -> Std::String",
                [(5, 4), (22, 12)],
            ),
        ] {
            for (line, col) in positions {
                let hover = ctx.hover("main.fix", line, col);
                let text = hover_text(&hover).expect("hover on a global value should return content");
                assert!(
                    text.contains(&format!("```\n{}\n```", signature)),
                    "hover at ({}, {}) should show `{}`. Got: {:?}",
                    line,
                    col,
                    signature,
                    text
                );
            }
        }

        ctx.shutdown();
    }
}
