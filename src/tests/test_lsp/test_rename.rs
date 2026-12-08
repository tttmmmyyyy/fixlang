// LSP integration tests for "Rename Symbol".

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::{path_of_uri, LspClient};
    use super::super::text_edit::{apply_lsp_edits, parse_text_edits};
    use crate::tests::test_util::run_fix;
    use serde_json::{json, Value};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::Duration;
    use tempfile::TempDir;

    /// A running language server over a private copy of one fixture project, with that
    /// project's files open.
    struct LspTestCtx {
        /// The connection to the running server.
        client: LspClient,
        /// The root of the copy, in absolute form.
        project_dir: PathBuf,
        /// Holds the temporary directory containing the copy alive; dropping it deletes
        /// the copy.
        _temp_dir: TempDir,
    }

    impl LspTestCtx {
        /// Start a server over a fresh copy of `project_name` and open each of `files`, paths
        /// relative to the project root, in the given order. Returns once the last of them has
        /// been elaborated, so the program the renames are worked out from is in place.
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
                project_dir,
                _temp_dir: temp_dir,
            }
        }

        /// Write `workspace_edit` into the project's files on disk, the way an editor applies a
        /// rename, and run `fix check` over the project. Fails the test when the renamed project
        /// does not compile, which is what a rename the server answered without an error promises.
        fn apply_and_check(&self, workspace_edit: &Value) {
            let changes = workspace_edit
                .get("changes")
                .and_then(|c| c.as_object())
                .expect("workspace_edit should have changes");
            for (uri, edits) in changes {
                let path = path_of_uri(uri)
                    .unwrap_or_else(|| panic!("the edit names a file by `{}`", uri));
                let source = fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("Failed to read {}: {}", path.display(), e));
                let edits = parse_text_edits(edits.as_array().expect("edits should be an array"));
                fs::write(&path, apply_lsp_edits(&source, &edits))
                    .unwrap_or_else(|e| panic!("Failed to write {}: {}", path.display(), e));
            }
            let output = run_fix(&self.project_dir, &["check"]);
            assert!(
                output.status.success(),
                "the renamed project does not compile.\nWorkspaceEdit: {:?}\nstdout:\n{}\nstderr:\n{}",
                workspace_edit,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }

        /// The `file://` URI the server knows `file` by, `file` being a path relative to the
        /// project root.
        fn file_uri(&self, file: &str) -> String {
            self.client.file_uri(Path::new(file))
        }

        /// Send `textDocument/rename` and return the whole JSON-RPC response, an error
        /// among its fields included.
        fn rename_raw(&mut self, file: &str, line: u32, col: u32, new_name: &str) -> Value {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/rename",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col },
                        "newName": new_name,
                    }),
                )
                .expect("Failed to send rename request");
            self.client.expect_response(id)
        }

        /// Send `textDocument/rename` and return the `WorkspaceEdit` of its `result`,
        /// asserting that the server answered with one.
        fn rename(&mut self, file: &str, line: u32, col: u32, new_name: &str) -> Value {
            let resp = self.rename_raw(file, line, col, new_name);
            assert!(
                resp.get("error").is_none(),
                "rename returned error: {:?}",
                resp.get("error")
            );
            resp.get("result")
                .expect("rename response should have a result")
                .clone()
        }

        /// Send `textDocument/prepareRename` and return the whole JSON-RPC response, so
        /// that a test can read its `result` and its `error` each on its own.
        fn prepare_rename_raw(&mut self, file: &str, line: u32, col: u32) -> Value {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/prepareRename",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col },
                    }),
                )
                .expect("Failed to send prepareRename request");
            self.client.expect_response(id)
        }

        /// Send `textDocument/prepareRename` and return the `result` value; panics if the
        /// server answered with a `ResponseError`.
        fn prepare_rename(&mut self, file: &str, line: u32, col: u32) -> Value {
            let resp = self.prepare_rename_raw(file, line, col);
            assert!(
                resp.get("error").is_none(),
                "prepareRename returned error: {:?}",
                resp.get("error")
            );
            resp.get("result")
                .expect("prepareRename response should have a result")
                .clone()
        }

        /// Shut the server down, and fail the test if its reader thread met a protocol error.
        fn shutdown(mut self) {
            self.client.shutdown().expect("Failed to shutdown LSP");
            self.client
                .verify_no_protocol_error()
                .expect("Reader thread should not have errors");
        }
    }

    /// The number of `TextEdit`s a `WorkspaceEdit` carries, over all the URIs it changes.
    fn count_edits(workspace_edit: &Value) -> usize {
        workspace_edit
            .get("changes")
            .and_then(|c| c.as_object())
            .map(|m| {
                m.values()
                    .map(|v| v.as_array().map_or(0, |a| a.len()))
                    .sum()
            })
            .unwrap_or(0)
    }

    /// The file name of each URI a `WorkspaceEdit` changes, paired with how many
    /// `TextEdit`s it carries for that URI, sorted by file name.
    fn changes_per_file(workspace_edit: &Value) -> Vec<(String, usize)> {
        workspace_edit
            .get("changes")
            .and_then(|c| c.as_object())
            .map(|m| {
                let mut v: Vec<(String, usize)> = m
                    .iter()
                    .map(|(k, v)| {
                        let count = v.as_array().map_or(0, |a| a.len());
                        let suffix = k.rsplit('/').next().unwrap_or(k).to_string();
                        (suffix, count)
                    })
                    .collect();
                v.sort();
                v
            })
            .unwrap_or_default()
    }

    /// Assert that every `TextEdit` of `workspace_edit` writes `new_name` and nothing else.
    fn assert_all_edits_have_new_text(workspace_edit: &Value, new_name: &str) {
        let changes = workspace_edit
            .get("changes")
            .and_then(|c| c.as_object())
            .expect("workspace_edit should have changes");
        for edits in changes.values() {
            for edit in edits.as_array().unwrap_or(&vec![]) {
                let nt = edit
                    .get("newText")
                    .and_then(|v| v.as_str())
                    .expect("edit should have newText");
                assert_eq!(nt, new_name, "all edits should use the same new_name");
            }
        }
    }

    /// Every `TextEdit` of `workspace_edit` as its start `(line, character)` and the text it
    /// writes, sorted by position.
    fn edits_by_position(workspace_edit: &Value) -> Vec<((u64, u64), String)> {
        let changes = workspace_edit
            .get("changes")
            .and_then(|c| c.as_object())
            .expect("workspace_edit should have changes");
        let mut edits: Vec<((u64, u64), String)> = changes
            .values()
            .flat_map(|edits| edits.as_array().cloned().unwrap_or_default())
            .map(|edit| {
                let start = &edit["range"]["start"];
                let pos = (
                    start["line"].as_u64().unwrap(),
                    start["character"].as_u64().unwrap(),
                );
                (pos, edit["newText"].as_str().unwrap().to_string())
            })
            .collect();
        edits.sort();
        edits
    }

    /// Every `TextEdit` of `workspace_edit` as the `(line, character)` its range starts at, the
    /// one it ends at, and the text it writes, sorted by position.
    fn edit_ranges(workspace_edit: &Value) -> Vec<((u64, u64), (u64, u64), String)> {
        let position = |p: &Value| {
            (
                p["line"].as_u64().unwrap(),
                p["character"].as_u64().unwrap(),
            )
        };
        let changes = workspace_edit
            .get("changes")
            .and_then(|c| c.as_object())
            .expect("workspace_edit should have changes");
        let mut edits: Vec<((u64, u64), (u64, u64), String)> = changes
            .values()
            .flat_map(|edits| edits.as_array().cloned().unwrap_or_default())
            .map(|edit| {
                (
                    position(&edit["range"]["start"]),
                    position(&edit["range"]["end"]),
                    edit["newText"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        edits.sort();
        edits
    }

    // =======================================================================
    // rename_basic fixture lines (0-indexed):
    //
    // lib.fix:
    //   2: helper : I64 -> I64;
    //   3: helper = |x| x + 1;
    //   5: double : I64 -> I64;
    //   6: double = |x| helper(helper(x));
    //
    // main.fix:
    //   2: import Lib::{helper};
    //   4: use_helper : I64 -> I64;
    //   5: use_helper = |a| helper(a) + 2;
    //   8: local_demo = (
    //   9:     let y = 10 in
    //  10:     y + y + y
    //  11: );
    // =======================================================================

    /// Rename a global value across files. Cursor on the declaration
    /// LHS in lib.fix.
    #[test]
    fn test_rename_global_decl() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 0, "boost");

        // Expected edits:
        //   lib.fix : decl + def + 2 uses in `double` = 4
        //   main.fix: import-leaf + 1 use = 2
        // Total: 6
        assert_eq!(count_edits(&we), 6, "WorkspaceEdit: {:?}", we);

        let per_file = changes_per_file(&we);
        assert_eq!(
            per_file,
            vec![("lib.fix".to_string(), 4), ("main.fix".to_string(), 2)]
        );

        assert_all_edits_have_new_text(&we, "boost");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a global value, starting from a use site in lib.fix.
    #[test]
    fn test_rename_global_from_use_same_file() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        // Cursor on first `helper` in `double = |x| helper(helper(x));` (line 6, col 13).
        let we = ctx.rename("lib.fix", 6, 13, "boost");
        assert_eq!(count_edits(&we), 6);
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a global value, starting from a use site in main.fix.
    #[test]
    fn test_rename_global_from_use_other_file() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        // Cursor on `helper` in `use_helper = |a| helper(a) + 2;` (line 5, col 17).
        let we = ctx.rename("main.fix", 5, 17, "boost");
        assert_eq!(count_edits(&we), 6);
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a global value, starting from the import statement.
    #[test]
    fn test_rename_global_from_import() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        // Cursor on `helper` in `import Lib::{helper};` (line 2, col 13).
        let we = ctx.rename("main.fix", 2, 13, "boost");
        assert_eq!(count_edits(&we), 6);
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Verifies that renaming a global value from an import that names it inside a namespace's item
    /// list (`import Lib::{Point::{act_x, user_helper}};`) rewrites that name alone in the import,
    /// together with the value's declaration and definition.
    #[test]
    fn test_rename_global_from_import_inside_a_namespace() {
        let mut ctx = LspTestCtx::setup("rename_mixed_import", &["lib.fix", "main.fix"]);
        // Cursor on `user_helper` in the import of main.fix (line 6, col 28).
        let we = ctx.rename("main.fix", 6, 28, "aid");
        // lib.fix: declaration (line 5) and definition (line 6); main.fix: the import (line 6).
        assert_eq!(
            edit_ranges(&we),
            vec![
                ((5, 4), (5, 15), "aid".to_string()),
                ((6, 4), (6, 15), "aid".to_string()),
                ((6, 28), (6, 39), "aid".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Verifies that renaming a global value referenced via an absolute
    /// path (`::Lib::helper`) from a file with no `import Lib;` rewrites
    /// the call-site occurrence, while the import the compiler adds
    /// for the path, `import Lib::helper;` (whose tree nodes have no source span) stays
    /// invisible to the import-rewriting pass.
    #[test]
    fn test_rename_global_from_absolute_path() {
        let mut ctx = LspTestCtx::setup("rename_absolute_path", &["lib.fix", "main.fix"]);
        // Cursor on `helper` in `helper : I64 -> I64;` (line 2, col 0) in
        // lib.fix.
        let we = ctx.rename("lib.fix", 2, 0, "boost");

        // Expected edits:
        //   lib.fix : decl + def = 2
        //   main.fix: 1 absolute-path use in `use_helper` body = 1
        // Total: 3
        assert_eq!(count_edits(&we), 3, "WorkspaceEdit: {:?}", we);

        let per_file = changes_per_file(&we);
        assert_eq!(
            per_file,
            vec![("lib.fix".to_string(), 2), ("main.fix".to_string(), 1)]
        );

        // In main.fix, the edit covers `helper` alone and leaves the `::Lib::` written before it.
        assert_eq!(
            edit_ranges(&we),
            vec![
                ((2, 0), (2, 6), "boost".to_string()),
                ((3, 0), (3, 6), "boost".to_string()),
                ((3, 24), (3, 30), "boost".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a local let-bound variable.
    #[test]
    fn test_rename_local_let() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        // Cursor on the binder `y` in `let y = 10 in` (line 9, col 8).
        let we = ctx.rename("main.fix", 9, 8, "z");
        // Binder + 3 uses on the next line = 4 edits, all in main.fix.
        assert_eq!(count_edits(&we), 4);
        let per_file = changes_per_file(&we);
        assert_eq!(per_file, vec![("main.fix".to_string(), 4)]);
        assert_all_edits_have_new_text(&we, "z");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename rejected on an invalid identifier (keyword).
    #[test]
    fn test_rename_reject_keyword() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        let resp = ctx.rename_raw("lib.fix", 2, 0, "let");
        assert!(
            resp.get("error").is_some(),
            "rename to keyword should be rejected, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// Rename rejected on an invalid identifier (uppercase start).
    #[test]
    fn test_rename_reject_uppercase() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        let resp = ctx.rename_raw("lib.fix", 2, 0, "Boost");
        assert!(
            resp.get("error").is_some(),
            "rename of value to uppercase name should be rejected, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior for a global value.
    #[test]
    fn test_prepare_rename_global_value() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("lib.fix", 2, 0);
        // Should be `{ defaultBehavior: true }`, not null.
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior for a local variable.
    #[test]
    fn test_prepare_rename_local() {
        let mut ctx = LspTestCtx::setup("rename_basic", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("main.fix", 9, 8);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior on a struct type.
    #[test]
    fn test_prepare_rename_struct_type() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // `type Point = ...;` — cursor on `Point` at line 9, col 5.
        let result = ctx.prepare_rename("lib.fix", 9, 5);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true on a struct type, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    // =======================================================================
    // rename_types fixture (lines are 0-indexed):
    //
    // lib.fix:
    //   3: type MyInt = I64;                (col 5 = `MyInt` decl)
    //   5: inc : MyInt -> MyInt;            (cols 6, 15)
    //   9: type Point = unbox struct { x : I64, y : I64 };
    //                                        (col 5 = `Point`, col 28 = `x`)
    //  12: mk_point = Point { x : 1, y : 2 };  (col 19 = `x`)
    //  15: get_x = |p| p.@x;                  (col 14 = `@x`)
    //  18: type Maybe a = box union {
    //  19:     some : a,                      (col 4 = `some` decl)
    //  25:     some(v) => v,                  (col 4 = `some` pattern)
    //  30: trait a : Greeter {                (col 10 = `Greeter` decl)
    //  34: impl Point : Greeter {             (col 13 = `Greeter` use)
    //  35:     greet = |p| p.@x;              (col 18 = `@x`)
    //
    // main.fix:
    //   2: import Lib::{MyInt, Greeter};    (col 13 = `MyInt`, col 20 = `Greeter`)
    //   4: bump : MyInt -> MyInt;           (cols 7, 16)
    // =======================================================================

    /// Rename a type alias from its declaration.
    #[test]
    fn test_rename_type_alias_decl() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 3, 5, "Counter");
        // decl + 2 in lib.fix type sig + 1 import + 2 in main.fix type sig = 6
        assert_eq!(count_edits(&we), 6, "WorkspaceEdit: {:?}", we);
        let per_file = changes_per_file(&we);
        assert_eq!(
            per_file,
            vec![("lib.fix".to_string(), 3), ("main.fix".to_string(), 3)]
        );
        assert_all_edits_have_new_text(&we, "Counter");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a trait.
    #[test]
    fn test_rename_trait() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Cursor on `Greeter` in the trait declaration (line 33, col 10).
        let we = ctx.rename("lib.fix", 33, 10, "Speaker");
        // decl + impl + import = 3
        assert_eq!(count_edits(&we), 3, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "Speaker");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a struct field. Auto-method occurrences (`@x`,
    /// `[^x]`) must switch to `@new_name` / `^new_name`, and the bare
    /// field-name (decl + MakeStruct) edits must use just `new_name`.
    #[test]
    fn test_rename_struct_field() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Cursor on the field-name `x` in the struct declaration (line 9, col 28).
        let we = ctx.rename("lib.fix", 9, 28, "horiz");
        // decl + MakeStruct + 2 getter calls + 1 index-syntax = 5.
        assert_eq!(count_edits(&we), 5, "WorkspaceEdit: {:?}", we);

        let changes = we.get("changes").unwrap().as_object().unwrap();
        let edits: Vec<&Value> = changes
            .values()
            .flat_map(|arr| arr.as_array().unwrap().iter())
            .collect();
        let new_texts: Vec<&str> = edits
            .iter()
            .map(|e| e.get("newText").and_then(|n| n.as_str()).unwrap())
            .collect();
        let at_count = new_texts.iter().filter(|s| **s == "@horiz").count();
        let caret_count = new_texts.iter().filter(|s| **s == "^horiz").count();
        let bare_count = new_texts.iter().filter(|s| **s == "horiz").count();
        assert_eq!(
            at_count, 2,
            "expected 2 `@horiz` edits, got {}: {:?}",
            at_count, new_texts
        );
        assert_eq!(
            caret_count, 1,
            "expected 1 `^horiz` edit (index syntax), got {}: {:?}",
            caret_count, new_texts
        );
        assert_eq!(
            bare_count, 2,
            "expected 2 bare `horiz` edits, got {}: {:?}",
            bare_count, new_texts
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a union variant. Pattern::Union and bare-name
    /// occurrences both update.
    #[test]
    fn test_rename_union_variant() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Cursor on the variant `some` declaration (line 22, col 4).
        let we = ctx.rename("lib.fix", 22, 4, "present");
        // decl + Pattern::Union usage = 2
        assert_eq!(count_edits(&we), 2, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "present");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Rename a type alias from a use site in another file.
    #[test]
    fn test_rename_type_alias_from_other_file() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // `bump : MyInt -> MyInt;` — `MyInt` at line 4, col 7 in main.fix.
        let we = ctx.rename("main.fix", 4, 7, "Counter");
        assert_eq!(count_edits(&we), 6);
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a struct type renames every bare-name occurrence
    /// (declaration, MakeStruct, type sigs, impl blocks).
    #[test]
    fn test_rename_struct_type() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Cursor on `Point` at the struct declaration (line 9, col 5).
        let we = ctx.rename("lib.fix", 9, 5, "Pixel");
        // Bare token occurrences in lib.fix:
        //   line 9 decl, line 11 sig, line 12 MakeStruct ctor, line 14 sig (2),
        //   line 17 sig (2), line 37 impl. = 8
        assert!(count_edits(&we) >= 7, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "Pixel");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a union type renames every bare-name occurrence.
    #[test]
    fn test_rename_union_type() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Cursor on `Maybe` at the union declaration (line 21, col 5).
        let we = ctx.rename("lib.fix", 21, 5, "Optional");
        // Bare-name occurrences: decl + 1 in `unwrap_default`'s sig = 2.
        assert_eq!(count_edits(&we), 2, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "Optional");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a struct field to `@y` is rejected by the
    /// `type_field_name` rule (no leading `@`).
    #[test]
    fn test_rename_field_reject_at_prefix() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let resp = ctx.rename_raw("lib.fix", 9, 28, "@horiz");
        assert!(
            resp.get("error").is_some(),
            "expected rejection of `@`-prefixed field name, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// Renaming a type alias to a lowercase name is rejected by the
    /// `capital_name` rule.
    #[test]
    fn test_rename_type_alias_reject_lowercase() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let resp = ctx.rename_raw("lib.fix", 3, 5, "counter");
        assert!(
            resp.get("error").is_some(),
            "expected rejection of lowercase name for a type, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior for a type alias.
    #[test]
    fn test_prepare_rename_type_alias() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("lib.fix", 3, 5);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior for a trait.
    #[test]
    fn test_prepare_rename_trait() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("lib.fix", 33, 10);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior for a struct field.
    #[test]
    fn test_prepare_rename_field() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("lib.fix", 9, 28);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    // =======================================================================
    // Gating: auto-method rejection, external-symbol rejection,
    // stale-buffer rejection.
    // =======================================================================

    /// Rename rejected on `@x` (auto-generated getter).
    #[test]
    fn test_rename_reject_at_accessor() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // `get_x = |p| p.@x;` — `@x` at line 15 col 14.
        let resp = ctx.rename_raw("lib.fix", 15, 14, "horiz");
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("auto-generated"),
            "expected auto-generated rejection, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// Rename rejected on `[^x]` index syntax (the Var the parser
    /// generates is `Point::act_x`, also auto-generated).
    #[test]
    fn test_rename_reject_index_syntax() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // `set_x_zero = |p| p[^x].iset(0);` — `^x` at line 18 col 19.
        let resp = ctx.rename_raw("lib.fix", 18, 19, "horiz");
        assert!(
            resp.get("error").is_some(),
            "expected rejection on index-syntax cursor, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns a ResponseError with an explanatory
    /// message on an auto-generated accessor (so the editor can surface
    /// a useful message instead of the generic "can't be renamed").
    #[test]
    fn test_prepare_rename_reject_at_accessor() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let resp = ctx.prepare_rename_raw("lib.fix", 15, 14);
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("auto-generated"),
            "expected auto-generated rejection on prepareRename, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// Rename rejected on a Std symbol (defined outside the project).
    /// The cursor on `I64` in `type MyInt = I64;` resolves to `Std::I64`,
    /// which is not in the diagnostics result's `user_source_contents`.
    #[test]
    fn test_rename_reject_external_type() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // `type MyInt = I64;` — `I64` starts at line 3 col 13.
        let resp = ctx.rename_raw("lib.fix", 3, 13, "MyI64");
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("outside this project"),
            "expected external-symbol rejection, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns a ResponseError on an external symbol.
    #[test]
    fn test_prepare_rename_reject_external() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let resp = ctx.prepare_rename_raw("lib.fix", 3, 13);
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("outside this project"),
            "expected external-symbol rejection on prepareRename, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// Rename rejected after the buffer drifts from the AST.
    /// We send a didChange with modified text but don't trigger a rebuild,
    /// so the recorded `user_source_contents[lib.fix]` is now out of sync.
    #[test]
    fn test_rename_reject_stale_buffer() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        // Send a didChange that mutates lib.fix in memory.
        let uri = ctx.file_uri("lib.fix");
        let new_content =
            "module Lib;\n\n// stale-test\ntype MyInt = I64;\ninc : MyInt -> MyInt;\ninc = |x| x;\n";
        ctx.client
            .send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": 99 },
                    "contentChanges": [{ "text": new_content }],
                }),
            )
            .expect("Failed to send didChange");

        let resp = ctx.rename_raw("lib.fix", 3, 5, "Counter");
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("edited since the last successful build"),
            "expected stale-buffer rejection, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    /// `prepareRename` returns a ResponseError when the buffer is
    /// stale, so the editor can show the actionable message ("save and
    /// wait for diagnostics").
    #[test]
    fn test_prepare_rename_reject_stale_buffer() {
        let mut ctx = LspTestCtx::setup("rename_types", &["lib.fix", "main.fix"]);
        let uri = ctx.file_uri("lib.fix");
        let new_content = "module Lib;\n";
        ctx.client
            .send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": 99 },
                    "contentChanges": [{ "text": new_content }],
                }),
            )
            .expect("Failed to send didChange");

        let resp = ctx.prepare_rename_raw("lib.fix", 3, 5);
        let msg = resp
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
            .unwrap_or("");
        assert!(
            msg.contains("edited since the last successful build"),
            "expected stale-buffer rejection on prepareRename, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    // =======================================================================
    // Struct/union type rename with auto-namespace coupling.
    //
    // rename_struct_type fixture (0-indexed):
    // lib.fix:
    //   2: type Point = unbox struct { x : I64, y : I64 };
    //   7: namespace Point {                       (col 10 = `Point`)
    //   8:     user_helper : Point -> I64;         (col 18 = `Point`)
    //   9:     user_helper = |p| p.@x + p.@y;
    //  10: }
    //  12: mk_point : Point;                       (col 11 = `Point`)
    //  13: mk_point = Point { x : 1, y : 2 };      (col 11 = `Point`)
    //
    // main.fix:
    //   5: import Lib::{Point, Point::{@x, act_x}};
    //                  ^col 14 = `Point` (TypeOrTrait)
    //                         ^col 21 = `Point` (NameSpace)
    //   8: qualified_get : Point -> I64;           (col 17 = `Point`)
    //   9: qualified_get = |p| Point::@x(p);       (col 22 = inline `Point`)
    //  12: qualified_idx : Point -> Point;
    //  13: qualified_idx = |p| p[^Point::x].iset(0);  (col 23 = inline `Point`)
    // =======================================================================

    /// Rename a struct type and observe that all bare uses, the
    /// auto-namespace component in the all-auto import, and the inline
    /// qualified Var references are all rewritten.
    #[test]
    fn test_rename_struct_type_phase_d() {
        let mut ctx = LspTestCtx::setup("rename_struct_type", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");

        let per_file = changes_per_file(&we);
        assert_eq!(
            per_file.iter().map(|(_, n)| n).sum::<usize>(),
            count_edits(&we)
        );

        let lib_count = per_file
            .iter()
            .find(|(f, _)| f == "lib.fix")
            .map(|(_, n)| *n)
            .unwrap_or(0);
        let main_count = per_file
            .iter()
            .find(|(f, _)| f == "main.fix")
            .map(|(_, n)| *n)
            .unwrap_or(0);

        // lib.fix bare-name occurrences: decl + user_helper sig + mk_point
        // sig + MakeStruct = 4.
        assert_eq!(lib_count, 4, "lib.fix edits: {:?}", we);

        // main.fix: 4 bare (one TypeOrTrait import + 3 type sigs) +
        // 1 NameSpace import + 2 inline qualified = 7.
        assert_eq!(main_count, 7, "main.fix edits: {:?}", we);

        // Every edit's new_text should be just `Pixel` (the rebuilt-import
        // case is not triggered here because the namespace import is all-auto).
        assert_all_edits_have_new_text(&we, "Pixel");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// The user-defined namespace block in lib.fix (`namespace Point { ... }`) is left as
    /// it stands when the type is renamed, because its `Point` is a user-written namespace
    /// name, independent of the type.
    #[test]
    fn test_rename_struct_type_skips_user_namespace_block() {
        let mut ctx = LspTestCtx::setup("rename_struct_type", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");

        // Verify no edit lands on line 7 col 10 (the `namespace Point {`
        // declaration).
        let changes = we.get("changes").unwrap().as_object().unwrap();
        for (_uri, arr) in changes {
            for edit in arr.as_array().unwrap() {
                let start = edit.get("range").unwrap().get("start").unwrap();
                let line = start.get("line").unwrap().as_u64().unwrap();
                let ch = start.get("character").unwrap().as_u64().unwrap();
                assert!(
                    !(line == 7 && ch == 10),
                    "should not rewrite the `namespace Point {{` declaration"
                );
            }
        }
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// The inline qualified reference `Point::@x` in main.fix has just its `Point` sub-span
    /// rewritten to `Pixel`, leaving `::@x` as it stands.
    #[test]
    fn test_rename_struct_type_inline_qualified_var() {
        let mut ctx = LspTestCtx::setup("rename_struct_type", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");

        // Find an edit on main.fix line 9 (qualified_get's body) that
        // covers exactly 5 chars (= length of "Point").
        let changes = we.get("changes").unwrap().as_object().unwrap();
        let mut found = false;
        for (uri, arr) in changes {
            if !uri.contains("main.fix") {
                continue;
            }
            for edit in arr.as_array().unwrap() {
                let r = edit.get("range").unwrap();
                let s = r.get("start").unwrap();
                let e = r.get("end").unwrap();
                if s.get("line").unwrap().as_u64() == Some(9)
                    && e.get("line").unwrap().as_u64() == Some(9)
                {
                    let s_ch = s.get("character").unwrap().as_u64().unwrap();
                    let e_ch = e.get("character").unwrap().as_u64().unwrap();
                    if e_ch - s_ch == 5 {
                        found = true;
                        assert_eq!(
                            edit.get("newText").unwrap().as_str(),
                            Some("Pixel"),
                            "inline qualified Point edit should be 'Pixel'"
                        );
                    }
                }
            }
        }
        assert!(found, "expected inline qualified `Point` edit on line 9");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// The qualified index syntax `[^Point::x]` has its `Point`
    /// sub-span rewritten too — Var.source covers `^Point::x`, so the
    /// `^` is skipped during sub-span extraction.
    #[test]
    fn test_rename_struct_type_inline_index_syntax() {
        let mut ctx = LspTestCtx::setup("rename_struct_type", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");

        // Look for an edit on main.fix line 13 covering 5 chars
        // (= length of "Point") with new_text "Pixel".
        let changes = we.get("changes").unwrap().as_object().unwrap();
        let mut found = false;
        for (uri, arr) in changes {
            if !uri.contains("main.fix") {
                continue;
            }
            for edit in arr.as_array().unwrap() {
                let r = edit.get("range").unwrap();
                let s = r.get("start").unwrap();
                let e = r.get("end").unwrap();
                if s.get("line").unwrap().as_u64() == Some(13)
                    && e.get("line").unwrap().as_u64() == Some(13)
                    && e.get("character").unwrap().as_u64().unwrap()
                        - s.get("character").unwrap().as_u64().unwrap()
                        == 5
                    && edit.get("newText").unwrap().as_str() == Some("Pixel")
                {
                    found = true;
                }
            }
        }
        assert!(
            found,
            "expected inline `^Point::x` -> `^Pixel::x` edit on line 13"
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// `prepareRename` returns defaultBehavior on a struct type.
    #[test]
    fn test_prepare_rename_struct_type_phase_d() {
        let mut ctx = LspTestCtx::setup("rename_struct_type", &["lib.fix", "main.fix"]);
        let result = ctx.prepare_rename("lib.fix", 2, 5);
        assert!(
            result
                .get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true on struct type, got: {:?}",
            result
        );
        ctx.shutdown();
    }

    /// A qualified call to a user-defined helper (`MinCostFlowGraph::create(...)`) sitting
    /// in the type's namespace keeps its `MinCostFlowGraph::` prefix when the type is
    /// renamed. Only auto-generated accessors travel with the type.
    #[test]
    fn test_rename_struct_type_skips_user_helper_qualified_call() {
        let mut ctx = LspTestCtx::setup("rename_user_helper_qualified", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "MCFGraph");

        // Inspect every edit: any change inside main.fix's body must
        // be a bare-token rename, never a sub-span rewrite of
        // `MinCostFlowGraph::create`.
        let changes = we.get("changes").unwrap().as_object().unwrap();
        for (uri, arr) in changes {
            if !uri.contains("main.fix") {
                continue;
            }
            for edit in arr.as_array().unwrap() {
                let r = edit.get("range").unwrap();
                let line = r["start"]["line"].as_u64().unwrap();
                let col = r["start"]["character"].as_u64().unwrap();
                let new_text = edit.get("newText").and_then(|v| v.as_str()).unwrap();
                // The `make_graph = MinCostFlowGraph::create(10);` line
                // is line 9. The qualifier `MinCostFlowGraph` here must
                // not be touched, so no edit should land on its column
                // (col 13). The only valid edits on line 9 are on the
                // type-annotation `MinCostFlowGraph` of line 8.
                assert!(
                    !(line == 9 && col == 13),
                    "should not rewrite `MinCostFlowGraph::` qualifier in user-helper call, got edit: {:?}",
                    edit
                );
                // And we definitely shouldn't be writing `MCFGraph::create`
                // anywhere as a single new_text.
                assert!(
                    !new_text.contains("MCFGraph::create"),
                    "edit should not produce `MCFGraph::create` text: {:?}",
                    edit
                );
            }
        }
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// A mixed import (`Lib::{Point::{act_x, user_helper}}`) is
    /// rebuilt as a single TextEdit covering the entire import statement.
    /// The new text must contain both `Pixel::` (for the auto-method
    /// half) and `Point::` (for the user-defined half).
    #[test]
    fn test_rename_struct_type_mixed_import_split() {
        let mut ctx = LspTestCtx::setup("rename_mixed_import", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");

        // Find the rebuilt import edit on main.fix line 6 (the import
        // statement). It should cover the whole `import ...;` line.
        let changes = we.get("changes").unwrap().as_object().unwrap();
        let main_edits = changes
            .iter()
            .find(|(k, _)| k.contains("main.fix"))
            .map(|(_, v)| v.as_array().unwrap().clone())
            .expect("main.fix should have edits");

        // At least one edit on line 6 must be the whole-import rebuild
        // and contain both `Pixel::` and `Point::` in its newText.
        let mut found_split = false;
        for edit in main_edits {
            let r = edit.get("range").unwrap();
            let s_line = r["start"]["line"].as_u64().unwrap();
            let e_line = r["end"]["line"].as_u64().unwrap();
            let text = edit.get("newText").unwrap().as_str().unwrap();
            if s_line == 6 && e_line == 6 && text.contains("Pixel") && text.contains("Point") {
                // Must contain both halves.
                assert!(
                    text.contains("act_x"),
                    "expected `act_x` under `Pixel::` in {:?}",
                    text
                );
                assert!(
                    text.contains("user_helper"),
                    "expected `user_helper` under `Point::` in {:?}",
                    text
                );
                found_split = true;
            }
        }
        assert!(
            found_split,
            "did not find a split-rebuilt import on line 6 in {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// A mixed import that rename rewrites as a whole keeps an empty item list under a namespace
    /// as it is written: `Shapes::{}` stays `Shapes::{}`, which imports nothing from `Shapes`, and
    /// is not written as `Shapes`, which would import a type or a trait of that name.
    #[test]
    fn test_rename_struct_type_mixed_import_keeps_empty_item_list() {
        let mut ctx = LspTestCtx::setup("rename_mixed_import_empty_list", &["lib.fix", "main.fix"]);
        let we = ctx.rename("lib.fix", 2, 5, "Pixel");
        let changes = we.get("changes").unwrap().as_object().unwrap();
        let main_edits = changes
            .iter()
            .find(|(k, _)| k.contains("main.fix"))
            .map(|(_, v)| v.as_array().unwrap().clone())
            .expect("main.fix should have edits");
        let rebuilt = main_edits
            .iter()
            .map(|edit| edit.get("newText").unwrap().as_str().unwrap())
            .find(|text| text.starts_with("import "))
            .unwrap_or_else(|| panic!("the import statement is rewritten as a whole in {:?}", we));
        assert!(
            rebuilt.contains("Shapes::{}"),
            "the empty item list under `Shapes` is kept: {:?}",
            rebuilt
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a global value should also rewrite the name token inside
    /// `FFI_EXPORT[...]` and `DEPRECATED[...]` pragmas. Cursor on the
    /// declaration LHS at line 2, col 0.
    #[test]
    fn test_rename_pragma_names() {
        let mut ctx = LspTestCtx::setup("rename_pragmas", &["main.fix"]);
        let we = ctx.rename("main.fix", 2, 0, "fresh_func");

        // Expected edits:
        //   line 2: decl LHS
        //   line 3: defn LHS
        //   line 4: DEPRECATED target name
        //   line 5: FFI_EXPORT value name
        // = 4 edits, all in main.fix.
        assert_eq!(count_edits(&we), 4, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "fresh_func");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Cursor on the name inside `DEPRECATED[old_func, ...]` should be a
    /// rename target equivalent to renaming the declaration itself.
    #[test]
    fn test_rename_from_deprecated_pragma_name() {
        let mut ctx = LspTestCtx::setup("rename_pragmas", &["main.fix"]);
        // Line 4: `DEPRECATED[old_func, "Use new_func."];`
        // Cursor on `old_func` at col 11 (after `DEPRECATED[`).
        let we = ctx.rename("main.fix", 4, 11, "fresh_func");
        assert_eq!(count_edits(&we), 4, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "fresh_func");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Same as above but cursor on the name inside `FFI_EXPORT[...]`.
    #[test]
    fn test_rename_from_ffi_export_pragma_name() {
        let mut ctx = LspTestCtx::setup("rename_pragmas", &["main.fix"]);
        // Line 5: `FFI_EXPORT[old_func, c_old_func];`
        // Cursor on `old_func` at col 11.
        let we = ctx.rename("main.fix", 5, 11, "fresh_func");
        assert_eq!(count_edits(&we), 4, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "fresh_func");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a global value, from its declaration or from its name inside the `TEST[...]`
    /// pragma naming it, rewrites the declaration, the definition and the pragma.
    #[test]
    fn test_rename_test_pragma_name() {
        for (line, col) in [(2, 0), (4, 5)] {
            let mut ctx = LspTestCtx::setup("rename_test_pragma", &["main.fix"]);
            let we = ctx.rename("main.fix", line, col, "fresh_test");
            assert_eq!(count_edits(&we), 3, "WorkspaceEdit: {:?}", we);
            assert_all_edits_have_new_text(&we, "fresh_test");
            ctx.apply_and_check(&we);
            ctx.shutdown();
        }
    }

    // =======================================================================
    // rename_index_syntax fixture (0-indexed):
    //
    // main.fix:
    //  10:     let n = 2;        col 8 = binder `n`
    //  11:     arr[n].iget       col 8 = `n` use inside `[n]`
    //
    // `arr[n]` is desugared in the parser to a call through the
    // synthetic `Std::Indexable::act_at_index` function. The synthetic
    // Var must not steal the cursor at `n` away from the user-written
    // local — otherwise prepareRename would mistakenly classify the
    // click as targeting a Std symbol.
    // =======================================================================

    /// Clicking on a local inside index syntax must resolve to the
    /// local, not the synthetic `Indexable::act_at_index`. Both
    /// prepareRename and rename should treat it as a regular rename.
    #[test]
    fn test_rename_local_inside_index_syntax() {
        let mut ctx = LspTestCtx::setup("rename_index_syntax", &["main.fix"]);
        // Cursor on the `n` use inside `arr[n]` at line 11, col 8.
        let prep = ctx.prepare_rename("main.fix", 11, 8);
        assert!(
            prep.get("defaultBehavior")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            "expected defaultBehavior=true on `n` inside [n], got: {:?}",
            prep
        );
        let we = ctx.rename("main.fix", 11, 8, "idx");
        // Binder on line 10 + use on line 11 = 2 edits.
        assert_eq!(count_edits(&we), 2, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "idx");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming from the binder side must also propagate to the use
    /// site that lives inside index syntax.
    #[test]
    fn test_rename_local_with_index_syntax_use_from_binder() {
        let mut ctx = LspTestCtx::setup("rename_index_syntax", &["main.fix"]);
        // Cursor on the binder `n` at line 10, col 8.
        let we = ctx.rename("main.fix", 10, 8, "idx");
        assert_eq!(count_edits(&we), 2, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "idx");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    // =======================================================================
    // rename_trait_constraint fixture (0-indexed), main.fix:
    //
    //   4: impl P1 : PrimeProvider {                  col 9
    //  12:     trait p : PrimeProvider {              col 15 (decl)
    //  17:     make : [p : PrimeProvider] I64 -> ZN p; col 15
    //  19:         let pp = PrimeProvider::create;    col 17
    //  25: impl [p : PrimeProvider] ZN p : Eq {       col 13
    //
    // The trait is declared inside `namespace ZP { ... }` so its full
    // name is `ZP::PrimeProvider`, but every use site writes just the
    // bare `PrimeProvider`. Renaming must rewrite every occurrence:
    // declaration + impl-for + 2 constraints + 1 qualified-call = 5.
    // =======================================================================

    /// Renaming a trait used both as an impl target and as a constraint
    /// in another impl's predicate list / a global value's scheme must
    /// rewrite every occurrence — including when the trait is declared
    /// inside a `namespace` block, and including qualified calls to
    /// trait methods like `PrimeProvider::create`.
    #[test]
    fn test_rename_trait_used_in_constraints() {
        let mut ctx = LspTestCtx::setup("rename_trait_constraint", &["main.fix"]);
        // Cursor on `PrimeProvider` in the trait declaration (line 12, col 15).
        let we = ctx.rename("main.fix", 12, 15, "NumberProvider");

        // Expected edits, all in main.fix:
        //   line 4: `impl P1 : PrimeProvider`
        //   line 12: trait decl
        //   line 17: `make : [p : PrimeProvider] ...`
        //   line 19: `PrimeProvider::create` qualified call
        //   line 25: `impl [p : PrimeProvider] ZN p : Eq`
        // = 5 edits.
        assert_eq!(count_edits(&we), 5, "WorkspaceEdit: {:?}", we);
        assert_all_edits_have_new_text(&we, "NumberProvider");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    // =======================================================================
    // rename_struct_field_shorthand fixture, main.fix (0-indexed):
    //
    //   2: type S = struct { x : I64, y : I64 };   `x` col 18
    //   4: y : I64;
    //   5: y = 10;
    //   8: make = |x| S { x, y };                   binder `x` col 8, `x` col 15, `y` col 18
    //  11: tot = |S { x, y }| x + y;                `x` col 11, `y` col 14, uses col 19, 23
    //  20: first = |R { q : Q { u } }| u;           `u` col 21, use col 28
    //  27:     to_q = |u| Q { u };                  binder `u` col 12, `u` col 19
    //
    // A field written as its name alone names both the field and a value (line 8) or a binder
    // (line 11). A rename of either one writes the field out as `field: value`, so that the other
    // keeps its name.
    // =======================================================================

    /// Renaming a local variable that is the value of a field written by its name alone (`S { x }`)
    /// rewrites that field as `x: a`. The rename starts at the variable's binder.
    #[test]
    fn test_rename_local_used_by_field_shorthand() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 8, 8, "a");
        assert_eq!(
            edits_by_position(&we),
            vec![((8, 8), "a".to_string()), ((8, 15), "x: a".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// A rename that starts on a field written by its name alone in a literal renames the variable
    /// that the name refers to.
    #[test]
    fn test_rename_from_field_shorthand_in_literal_renames_the_variable() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 8, 15, "a");
        assert_eq!(
            edits_by_position(&we),
            vec![((8, 8), "a".to_string()), ((8, 15), "x: a".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a variable that a pattern binds through a field written by its name alone rewrites
    /// that field as `x: a`. The rename starts on that field, which is on the variable it binds.
    #[test]
    fn test_rename_local_bound_by_field_shorthand() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 11, 11, "a");
        assert_eq!(
            edits_by_position(&we),
            vec![((11, 11), "x: a".to_string()), ((11, 19), "a".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a global value that is the value of a field written by its name alone rewrites that
    /// field as `y: base`. The local `y` that a pattern binds elsewhere is another value and keeps
    /// its name.
    #[test]
    fn test_rename_global_used_by_field_shorthand() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 4, 0, "base");
        assert_eq!(
            edits_by_position(&we),
            vec![
                ((4, 0), "base".to_string()),
                ((5, 0), "base".to_string()),
                ((8, 18), "y: base".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a field writes each place a literal or a pattern gives it by its name alone as
    /// `new_name: old_name`, so the value or the binder there keeps its name.
    #[test]
    fn test_rename_field_written_as_shorthand() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 2, 18, "horiz");
        assert_eq!(
            edits_by_position(&we),
            vec![
                ((2, 18), "horiz".to_string()),
                ((8, 15), "horiz: x".to_string()),
                ((11, 11), "horiz: x".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a variable bound by a field written by its name alone, inside another struct
    /// pattern, rewrites that field as `u: a`.
    #[test]
    fn test_rename_local_bound_by_field_shorthand_in_nested_pattern() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 20, 21, "a");
        assert_eq!(
            edits_by_position(&we),
            vec![((20, 21), "u: a".to_string()), ((20, 28), "a".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Inside a trait implementation, renaming a local variable that is the value of a field
    /// written by its name alone rewrites that field as `u: a`.
    #[test]
    fn test_rename_local_used_by_field_shorthand_in_trait_impl() {
        let mut ctx = LspTestCtx::setup("rename_struct_field_shorthand", &["main.fix"]);
        let we = ctx.rename("main.fix", 27, 12, "a");
        assert_eq!(
            edits_by_position(&we),
            vec![((27, 12), "a".to_string()), ((27, 19), "u: a".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// A rename that starts on a name written after `*` in a field of a struct literal renames that
    /// name. In the fixture `rename_bind_operand_in_struct_literal`, line 5 (0-indexed) is
    /// `wrap = |local| pure(S { x : *local, y : 2 });`, with the binder `local` at col 8 and the
    /// `local` after `*` at col 29.
    #[test]
    fn test_rename_from_the_operand_of_a_bind_in_a_struct_literal() {
        let mut ctx = LspTestCtx::setup("rename_bind_operand_in_struct_literal", &["main.fix"]);
        let we = ctx.rename("main.fix", 5, 30, "m");
        assert_eq!(
            edits_by_position(&we),
            vec![((5, 8), "m".to_string()), ((5, 29), "m".to_string())],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    // =======================================================================
    // rename_field_via_shorthand_accessor fixture, main.fix (0-indexed):
    //
    //   2: type S = struct { a : I64 };             `a` col 18
    //   6: type U = union { v : I64, w : Bool };     `v` col 17
    //  11: t = T { set_a };                          `set_a` col 8, the setter of `S`'s field `a`
    //  14: k = K { v };                              `v` col 8, the constructor of `U`'s variant `v`
    //  18:     let s = (t.@set_a)(7, S { a : 1 });   `a` col 30
    //  20:     println(s.@a.to_string + " " + u.as_v.to_string)   `@a` col 14, `as_v` col 37
    // =======================================================================

    /// Renaming a field writes a field of another struct given the field's setter by its name
    /// alone (`T { set_a }`) as `set_a: set_b`, so that the other struct's field keeps its name.
    #[test]
    fn test_rename_field_whose_accessor_is_a_shorthand_value() {
        let mut ctx = LspTestCtx::setup("rename_field_via_shorthand_accessor", &["main.fix"]);
        let we = ctx.rename("main.fix", 2, 18, "b");
        assert_eq!(
            edits_by_position(&we),
            vec![
                ((2, 18), "b".to_string()),
                ((11, 8), "set_a: set_b".to_string()),
                ((18, 30), "b".to_string()),
                ((20, 14), "@b".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a union variant writes a field of a struct given the variant's constructor by its
    /// name alone (`K { v }`) as `v: x`, so that the struct's field keeps its name.
    #[test]
    fn test_rename_variant_whose_constructor_is_a_shorthand_value() {
        let mut ctx = LspTestCtx::setup("rename_field_via_shorthand_accessor", &["main.fix"]);
        let we = ctx.rename("main.fix", 6, 17, "x");
        assert_eq!(
            edits_by_position(&we),
            vec![
                ((6, 17), "x".to_string()),
                ((14, 8), "v: x".to_string()),
                ((20, 37), "as_x".to_string()),
            ],
            "WorkspaceEdit: {:?}",
            we
        );
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a type whose name starts with `_` and a capital letter rewrites its declaration in
    /// lib.fix and, in main.fix, its type signature and the import item naming it, which the parser
    /// reads as a type.
    #[test]
    fn test_rename_type_named_with_an_underscore() {
        let mut ctx = LspTestCtx::setup("underscore_names", &["lib.fix", "main.fix"]);
        // Cursor on `_Foo` at the struct declaration (line 2, col 5).
        let we = ctx.rename("lib.fix", 2, 5, "_Bar");
        assert_eq!(
            changes_per_file(&we),
            vec![("lib.fix".to_string(), 1), ("main.fix".to_string(), 2)],
            "WorkspaceEdit: {:?}",
            we
        );
        assert_all_edits_have_new_text(&we, "_Bar");
        ctx.apply_and_check(&we);
        ctx.shutdown();
    }

    /// Renaming a value to a name starting with `_` and a capital letter is rejected, since such a
    /// name is the name of a type, a trait, a namespace or a module.
    #[test]
    fn test_rename_reject_value_named_with_an_underscore_and_a_capital() {
        let mut ctx = LspTestCtx::setup("underscore_names", &["lib.fix", "main.fix"]);
        // Cursor on `outside` at its declaration (line 8, col 0).
        let resp = ctx.rename_raw("lib.fix", 8, 0, "_Outside");
        assert!(
            resp.get("error").is_some(),
            "rename of a value to `_Outside` should be rejected, got: {:?}",
            resp
        );
        ctx.shutdown();
    }

    // =======================================================================
    // rename_annotated_binders fixture, main.fix (0-indexed):
    //
    //   6:     let y : I64 = 10;                  binder `y` col 8
    //   7:     y + y                              uses col 4, 8
    //  13:     let S { f : a : I64 } = s;         binder `a` col 16
    //  14:     a + a                              uses col 4, 8
    //  18: inlambda = |q : I64| q + 1;            binder `q` col 12, use col 21
    //  22:     some(v : I64) => v + v,            binder `v` col 9, uses col 21, 25
    // =======================================================================

    /// Renaming a variable whose binder carries a type annotation rewrites the variable's name and
    /// leaves the annotation in place. The binder is a `let`, a field of a struct pattern, a
    /// parameter of a lambda, or the payload of a `match` arm, and the rename starts at the binder
    /// or at a use.
    #[test]
    fn test_rename_local_keeps_the_annotation_on_its_binder() {
        let let_occurrences = vec![(6, 8), (7, 4), (7, 8)];
        let field_occurrences = vec![(13, 16), (14, 4), (14, 8)];
        let lambda_occurrences = vec![(18, 12), (18, 21)];
        let match_occurrences = vec![(22, 9), (22, 21), (22, 25)];
        let cases = [
            ((6, 8), let_occurrences.clone()),
            ((7, 8), let_occurrences),
            ((13, 16), field_occurrences.clone()),
            ((14, 4), field_occurrences),
            ((18, 12), lambda_occurrences.clone()),
            ((18, 21), lambda_occurrences),
            ((22, 9), match_occurrences.clone()),
            ((22, 25), match_occurrences),
        ];
        for ((line, col), occurrences) in cases {
            let mut ctx = LspTestCtx::setup("rename_annotated_binders", &["main.fix"]);
            let we = ctx.rename("main.fix", line, col, "w");
            let expected: Vec<_> = occurrences
                .into_iter()
                .map(|(l, c)| ((l, c), (l, c + 1), "w".to_string()))
                .collect();
            assert_eq!(
                edit_ranges(&we),
                expected,
                "rename from ({}, {}); WorkspaceEdit: {:?}",
                line,
                col,
                we
            );
            ctx.apply_and_check(&we);
            ctx.shutdown();
        }
    }

    // =======================================================================
    // rename_trait_member fixture, main.fix (0-indexed):
    //
    //   3:     to_q : a -> I64;                   declaration, col 4
    //   7:     to_q = |x| x + 1;                  `impl I64 : ToQ`, col 4
    //  11:     to_q : Bool -> I64;                `impl Bool : ToQ`, col 4
    //  12:     to_q = |b| if b { 1 } else { 0 };  col 4
    //  16: main = println((1.to_q + true.to_q).to_string);   uses col 18, 30
    // =======================================================================

    /// Renaming a trait member rewrites its name where each implementation defines it and where
    /// an implementation writes its type signature, besides the declaration and the uses. The
    /// rename starts at the declaration, at a use, or at an implementation's definition.
    #[test]
    fn test_rename_trait_member_rewrites_its_implementations() {
        for (line, col) in [(3, 4), (16, 18), (7, 4)] {
            let mut ctx = LspTestCtx::setup("rename_trait_member", &["main.fix"]);
            let we = ctx.rename("main.fix", line, col, "to_r");
            assert_eq!(
                edit_ranges(&we),
                [(3, 4), (7, 4), (11, 4), (12, 4), (16, 18), (16, 30)]
                    .into_iter()
                    .map(|(l, c)| ((l, c), (l, c + 4), "to_r".to_string()))
                    .collect::<Vec<_>>(),
                "WorkspaceEdit: {:?}",
                we
            );
            ctx.apply_and_check(&we);
            ctx.shutdown();
        }
    }
}
