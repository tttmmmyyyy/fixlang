// LSP integration tests for "Find All References" and "Call Hierarchy" features.
//
// Each symbol kind has its own Fix project under cases/, which keeps the tests simple and
// resilient to line-number changes. The tests of one kind carry that kind's label (`GV`, `Ty`,
// `Tr`, `TrA`, `AT`, `IMP`, `FV`, `Loc`) and a number within it.

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::lsp_client::LspClient;
    use crate::misc::Set;
    use serde_json::{json, Value};
    use std::{
        fs,
        path::{Path, PathBuf},
        time::Duration,
    };
    use tempfile::TempDir;

    /// A convenience wrapper around `LspClient` that provides high-level
    /// helpers for common test patterns (find-refs, call hierarchy, etc.).
    struct LspTestCtx {
        /// The connection to the running server.
        client: LspClient,
        /// Holds the temporary directory containing the project copy alive; dropping it
        /// deletes the copy.
        _temp_dir: TempDir,
    }

    impl LspTestCtx {
        /// Set up a project, start the LSP, open the given files and wait until
        /// the server is ready (diagnostics published).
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

        /// Send textDocument/references and return the result array.
        fn find_refs(&mut self, file: &str, line: u32, col: u32, include_decl: bool) -> Vec<Value> {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/references",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col },
                        "context": { "includeDeclaration": include_decl }
                    }),
                )
                .expect("Failed to send references request");
            let response = self.client.expect_response(id);
            let result = response
                .get("result")
                .expect("Response should have a result field");
            assert!(
                result.is_array(),
                "Result should be an array, got {:?} for {}:{}:{}",
                result,
                file,
                line,
                col
            );
            result.as_array().unwrap().clone()
        }

        /// Prepare call hierarchy and return the items.
        fn prepare_call_hierarchy(&mut self, file: &str, line: u32, col: u32) -> Vec<Value> {
            let uri = self.file_uri(file);
            let id = self
                .client
                .send_request(
                    "textDocument/prepareCallHierarchy",
                    json!({
                        "textDocument": { "uri": uri },
                        "position": { "line": line, "character": col }
                    }),
                )
                .expect("Failed to send prepareCallHierarchy request");
            let response = self.client.expect_response(id);
            let result = response
                .get("result")
                .expect("Response should have a result field");
            assert!(result.is_array(), "Result should be an array");
            result.as_array().unwrap().clone()
        }

        /// Get incoming callers for a call hierarchy item.
        fn incoming_calls(&mut self, item: &Value) -> Vec<Value> {
            let id = self
                .client
                .send_request("callHierarchy/incomingCalls", json!({ "item": item }))
                .expect("Failed to send incomingCalls request");
            let response = self.client.expect_response(id);
            let result = response
                .get("result")
                .expect("Response should have a result field");
            assert!(result.is_array(), "Result should be an array");
            result.as_array().unwrap().clone()
        }

        /// Get outgoing calls from a call hierarchy item.
        #[allow(dead_code)]
        fn outgoing_calls(&mut self, item: &Value) -> Vec<Value> {
            let id = self
                .client
                .send_request("callHierarchy/outgoingCalls", json!({ "item": item }))
                .expect("Failed to send outgoingCalls request");
            let response = self.client.expect_response(id);
            let result = response
                .get("result")
                .expect("Response should have a result field");
            assert!(result.is_array(), "Result should be an array");
            result.as_array().unwrap().clone()
        }

        /// Shut the server down, and fail the test if its reader thread met a protocol error.
        fn shutdown(mut self) {
            self.client.shutdown().expect("Failed to shutdown LSP");
            self.client
                .verify_no_protocol_error()
                .expect("Reader thread should not have errors");
        }

        /// Assert that the text at each reference range is a valid suffix of `full_name`.
        fn assert_ref_texts(&self, locations: &[Value], full_name: &str) {
            for loc in locations {
                let uri = loc["uri"].as_str().unwrap();
                let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
                let range = loc.get("range").unwrap();
                let text = read_text_at_range(&file_path, range);
                assert!(
                    is_valid_name_suffix(full_name, &text),
                    "Text '{}' at reference range is not a valid suffix of '{}'. Location: {:?}",
                    text,
                    full_name,
                    loc
                );
            }
        }

        /// Assert exact count, no duplicates, and valid name text at each range.
        fn assert_refs(&self, locations: &[Value], expected: usize, full_name: &str) {
            assert_no_duplicate_refs(locations, full_name);
            assert_eq!(
                locations.len(),
                expected,
                "Expected exactly {} references to `{}`, got {}. Locations: {:?}",
                expected,
                full_name,
                locations.len(),
                locations
            );
            self.assert_ref_texts(locations, full_name);
        }
    }

    // ---- Assertion helpers ----

    /// Assert that every location in the result set is unique (no duplicates).
    fn assert_no_duplicate_refs(locations: &[Value], symbol: &str) {
        let keys: Vec<String> = locations
            .iter()
            .filter_map(|loc| {
                let uri = loc.get("uri")?.as_str()?;
                let range = loc.get("range")?;
                let start = range.get("start")?;
                let line = start.get("line")?.as_u64()?;
                let ch = start.get("character")?.as_u64()?;
                Some(format!("{}:{}:{}", uri, line, ch))
            })
            .collect();
        let mut seen = Set::default();
        for key in &keys {
            assert!(
                seen.insert(key),
                "Duplicate reference to `{}` at {}. All locations: {:?}",
                symbol,
                key,
                keys
            );
        }
    }

    /// Read the text at an LSP range from a source file.
    fn read_text_at_range(file_path: &Path, range: &Value) -> String {
        let content = fs::read_to_string(file_path)
            .unwrap_or_else(|_| panic!("Failed to read file: {:?}", file_path));
        let lines: Vec<&str> = content.lines().collect();
        let start_line = range["start"]["line"].as_u64().unwrap() as usize;
        let start_char = range["start"]["character"].as_u64().unwrap() as usize;
        let end_line = range["end"]["line"].as_u64().unwrap() as usize;
        let end_char = range["end"]["character"].as_u64().unwrap() as usize;

        if start_line == end_line {
            lines[start_line][start_char..end_char].to_string()
        } else {
            let mut text = lines[start_line][start_char..].to_string();
            for i in (start_line + 1)..end_line {
                text.push('\n');
                text.push_str(lines[i]);
            }
            text.push('\n');
            text.push_str(&lines[end_line][..end_char]);
            text
        }
    }

    /// Check if `text` is a valid suffix of `full_name` at a `::` boundary.
    /// E.g., "Vec2" is a valid suffix of "Lib::Vec2",
    /// and "MyIterator::Yielded" is a valid suffix of "Lib::MyIterator::Yielded".
    fn is_valid_name_suffix(full_name: &str, text: &str) -> bool {
        text == full_name || full_name.ends_with(&format!("::{}", text))
    }

    /// Assert that at least one of `locations` names a file whose URI contains `file_name`.
    fn assert_has_ref_in_file(locations: &[Value], file_name: &str) {
        assert!(
            locations.iter().any(|loc| loc
                .get("uri")
                .and_then(|u| u.as_str())
                .map_or(false, |u| u.contains(file_name))),
            "Should have a reference in {}. Locations: {:?}",
            file_name,
            locations
        );
    }

    /// The name of the item at each call's `direction` end, `direction` being `"from"` for an
    /// incoming call and `"to"` for an outgoing one.
    fn call_names(calls: &[Value], direction: &str) -> Vec<String> {
        calls
            .iter()
            .filter_map(|call| {
                call.get(direction)
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .map(String::from)
            })
            .collect()
    }

    /// Assert that one of the incoming `calls` comes from an item whose name contains
    /// `name_fragment`.
    fn assert_has_caller(calls: &[Value], name_fragment: &str) {
        let names = call_names(calls, "from");
        assert!(
            names.iter().any(|n| n.contains(name_fragment)),
            "Expected incoming caller containing '{}'. Found: {:?}",
            name_fragment,
            names
        );
    }

    /// Assert that one of the outgoing `calls` goes to an item whose name contains
    /// `name_fragment`.
    #[allow(dead_code)]
    fn assert_has_callee(calls: &[Value], name_fragment: &str) {
        let names = call_names(calls, "to");
        assert!(
            names.iter().any(|n| n.contains(name_fragment)),
            "Expected outgoing callee containing '{}'. Found: {:?}",
            name_fragment,
            names
        );
    }

    // =======================================================================
    // GV: Global Value tests (project: refs_gv)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //   4: helper : I64 -> I64;          (declaration)
    //   5: helper = |x| x + 1;          (definition)
    //   9: double = |x| helper(helper(x));  (usage in GV RHS)
    //  12: truth : I64 = 42;             (combined decl+def)
    //  20: process = |n| helper(n);      (usage in trait impl RHS)
    //
    // main.fix lines (0-indexed):
    //   6: use_helper = |x| Lib::helper(x);  (cross-file usage)
    //  10: use_truth = Lib::truth + 1;       (cross-file usage)

    /// GV-1: refs from declaration LHS
    #[test]
    fn test_refs_gv1_declaration() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 4, 0, true);
        ctx.assert_refs(&locs, 6, "Lib::helper");
        assert_has_ref_in_file(&locs, "lib.fix");
        assert_has_ref_in_file(&locs, "main.fix");

        let items = ctx.prepare_call_hierarchy("lib.fix", 4, 0);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "double");
        assert_has_caller(&incoming, "use_helper");
        ctx.shutdown();
    }

    /// GV-2: refs from definition LHS
    #[test]
    fn test_refs_gv2_definition() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 5, 0, true);
        ctx.assert_refs(&locs, 6, "Lib::helper");
        assert_has_ref_in_file(&locs, "main.fix");

        let items = ctx.prepare_call_hierarchy("lib.fix", 5, 0);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "double");
        ctx.shutdown();
    }

    /// GV-3: refs from combined declaration+definition
    #[test]
    fn test_refs_gv3_combined_decl_def() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 12, 0, true);
        ctx.assert_refs(&locs, 2, "Lib::truth");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// GV-4: refs from usage in GV RHS
    #[test]
    fn test_refs_gv4_usage_in_gv_rhs() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 9, 13, true);
        ctx.assert_refs(&locs, 6, "Lib::helper");
        assert_has_ref_in_file(&locs, "main.fix");

        let items = ctx.prepare_call_hierarchy("lib.fix", 9, 13);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "double");
        ctx.shutdown();
    }

    /// GV-5: refs from usage in trait impl RHS
    #[test]
    fn test_refs_gv5_usage_in_impl_rhs() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 20, 18, true);
        ctx.assert_refs(&locs, 6, "Lib::helper");

        let items = ctx.prepare_call_hierarchy("lib.fix", 20, 18);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "process");
        ctx.shutdown();
    }

    /// GV-6: a call written with its namespace, `Lib::helper(x)` on main.fix line 6, is reported
    /// over the callee's name alone (`helper`, cols 22-28), by the incoming calls of `helper` and
    /// by the outgoing calls of `use_helper` alike.
    #[test]
    fn test_call_hierarchy_ranges_cover_the_name_of_a_qualified_call() {
        let mut ctx = LspTestCtx::setup("refs_gv", &["lib.fix", "main.fix"]);
        let expected = vec![json!({
            "start": { "line": 6, "character": 22 },
            "end": { "line": 6, "character": 28 },
        })];
        let from_ranges = |calls: &[Value], direction: &str, name: &str| -> Vec<Value> {
            calls
                .iter()
                .find(|call| call[direction]["name"].as_str().unwrap().contains(name))
                .unwrap_or_else(|| panic!("no call {} `{}` in {:?}", direction, name, calls))
                ["fromRanges"]
                .as_array()
                .unwrap()
                .clone()
        };

        let callee = ctx.prepare_call_hierarchy("main.fix", 6, 22);
        assert_eq!(callee.len(), 1);
        let incoming = ctx.incoming_calls(&callee[0]);
        assert_eq!(from_ranges(&incoming, "from", "use_helper"), expected);

        let caller = ctx.prepare_call_hierarchy("main.fix", 6, 0);
        assert_eq!(caller.len(), 1);
        let outgoing = ctx.outgoing_calls(&caller[0]);
        assert_eq!(from_ranges(&outgoing, "to", "helper"), expected);
        ctx.shutdown();
    }

    // =======================================================================
    // TM: Trait Member tests (project: refs_tm)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //   4: describe : a -> String;          (trait member declaration)
    //   9: describe = |n| n.to_string;      (impl member definition)
    //  14: show = |x| x.describe;           (usage in GV RHS)
    //  22: my_format = |x| x.to_string;     (impl member definition of `my_format`)
    //  29: describe = |v| v.@x.my_format..  (impl member definition, my_format usage in impl RHS)
    //
    // main.fix lines (0-indexed):
    //   6: show_i64 = |n| n.describe;       (cross-file usage)
    //
    // `describe` has 5 references: the declaration, the definitions in the two implementations,
    // and the two usages. `my_format` has 4: the declaration, the definition in its
    // implementation, and the two usages on line 29.

    /// TM-1: refs from trait member declaration
    #[test]
    fn test_refs_tm1_trait_member_declaration() {
        let mut ctx = LspTestCtx::setup("refs_tm", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 4, 4, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable::describe");
        assert_has_ref_in_file(&locs, "main.fix");

        let items = ctx.prepare_call_hierarchy("lib.fix", 4, 4);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "show");
        // The definitions in the implementations name the member without calling it.
        let callers = call_names(&incoming, "from");
        assert!(
            !callers.contains(&"Lib::Describable::describe".to_string()),
            "the member is not its own caller: {:?}",
            callers
        );
        ctx.shutdown();
    }

    /// TM-2: refs from impl member definition LHS
    #[test]
    fn test_refs_tm2_impl_member_definition() {
        let mut ctx = LspTestCtx::setup("refs_tm", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 9, 4, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable::describe");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// TM-3: refs from trait member usage in GV RHS
    #[test]
    fn test_refs_tm3_usage_in_gv_rhs() {
        let mut ctx = LspTestCtx::setup("refs_tm", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 14, 14, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable::describe");

        let items = ctx.prepare_call_hierarchy("lib.fix", 14, 14);
        assert_eq!(items.len(), 1);
        let incoming = ctx.incoming_calls(&items[0]);
        assert_has_caller(&incoming, "show");
        ctx.shutdown();
    }

    /// TM-4: refs from trait member usage in impl RHS (my_format)
    #[test]
    fn test_refs_tm4_usage_in_impl_rhs() {
        let mut ctx = LspTestCtx::setup("refs_tm", &["lib.fix", "main.fix"]);
        // `    describe = |v| v.@x.my_format + ", " + v.@y.my_format;`
        //  col:                        ^--- col 24 = start of `my_format`
        let locs = ctx.find_refs("lib.fix", 29, 24, true);
        ctx.assert_refs(&locs, 4, "Lib::Formatter::my_format");
        ctx.shutdown();
    }

    // =======================================================================
    // Ty: Type tests (project: refs_ty)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //   3: type Vec2 = unbox struct { ... };      (Ty-1: type def)
    //   6: origin : Vec2;                         (Ty-2: GV type sig)
    //   7: origin = Vec2 { x: 0.0, y: 0.0 };     (Ty-3: MakeStruct)
    //  14: get_x = |Vec2 { x: x, y: _ }| x;      (Ty-4: struct pattern)
    //  18: annotated = |v| v : Vec2;               (Ty-5: expr annotation)
    //  23: let p : Vec2 = v;                       (Ty-6: pattern annotation)
    //  28: type Line = ... start: Vec2 ...         (Ty-7: type def RHS)
    //  31: type Point = Vec2;                      (Ty-8: type alias RHS)
    //  36: describe : a -> Vec2;                   (Ty-10: TM def type sig)
    //  39: impl Vec2 : Describable {               (Ty-9: impl decl type)
    //  41: describe : Vec2 -> Vec2;                (Ty-11: TM impl type sig)
    //  52: ... Container::Elem c = Vec2 ...        (Ty-12: equality RHS)
    //  59: type Elem VecArray = Vec2;              (Ty-13: assoc type impl RHS)

    /// Ty-1: refs from type definition LHS
    #[test]
    fn test_refs_ty1_type_definition() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 3, 5, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// Ty-2: refs from type in GV type sig
    #[test]
    fn test_refs_ty2_gv_type_sig() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 6, 9, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-3: refs from type in MakeStruct
    #[test]
    fn test_refs_ty3_make_struct() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 7, 9, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-4: refs from type in struct pattern
    #[test]
    fn test_refs_ty4_struct_pattern() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 14, 9, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-5: refs from type in expr annotation
    #[test]
    fn test_refs_ty5_expr_annotation() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 18, 20, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-6: refs from type in pattern annotation
    #[test]
    fn test_refs_ty6_pattern_annotation() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 23, 12, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-7: refs from type in type definition RHS (field type)
    #[test]
    fn test_refs_ty7_type_def_rhs() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 28, 34, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-8: refs from type in type alias RHS
    #[test]
    fn test_refs_ty8_type_alias_rhs() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 31, 13, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-9: refs from type in impl declaration
    #[test]
    fn test_refs_ty9_impl_declaration() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 39, 5, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-10: refs from type in TM definition type sig
    #[test]
    fn test_refs_ty10_tm_def_type_sig() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        // `    describe : a -> Vec2;`
        //  col: 0         1         2
        //       0123456789012345678901234
        //  Vec2 starts at col 20
        let locs = ctx.find_refs("lib.fix", 36, 20, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-11: refs from type in TM impl type sig
    #[test]
    fn test_refs_ty11_tm_impl_type_sig() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 41, 15, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-12: refs from type in Equality constraint RHS
    #[test]
    fn test_refs_ty12_equality_constraint_rhs() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 52, 48, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    /// Ty-13: refs from type in assoc type impl RHS
    #[test]
    fn test_refs_ty13_assoc_type_impl_rhs() {
        let mut ctx = LspTestCtx::setup("refs_ty", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 59, 25, true);
        ctx.assert_refs(&locs, 23, "Lib::Vec2");
        ctx.shutdown();
    }

    // =======================================================================
    // Tr: Trait tests (project: refs_tr)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //   3: trait a : Describable {             (Tr-1: trait def)
    //   7: impl I64 : Describable {            (Tr-3: impl decl)
    //  12: show : [a : Describable] ...        (Tr-2: GV type sig constraint)
    //  19: trait a : MyEq {                    (for Tr-4, Tr-5)
    //  25: impl [a : MyEq, b : MyEq] ...      (Tr-4: impl constraint)
    //  30: trait a : Processor {               (Tr-5)
    //  31: process : [b : MyEq] a -> b -> Bool;
    //  35: trait Printable = ToString + Describable;  (Tr-6)

    /// Tr-1: refs from trait definition name
    #[test]
    fn test_refs_tr1_trait_definition() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 3, 10, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// Tr-2: refs from trait in GV type sig constraint
    #[test]
    fn test_refs_tr2_gv_type_sig_constraint() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 12, 12, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable");
        ctx.shutdown();
    }

    /// Tr-3: refs from trait in impl declaration
    #[test]
    fn test_refs_tr3_impl_declaration() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 7, 11, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable");
        ctx.shutdown();
    }

    /// Tr-4: refs from trait in impl constraint
    #[test]
    fn test_refs_tr4_impl_constraint() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 25, 10, true);
        ctx.assert_refs(&locs, 5, "Lib::MyEq");
        ctx.shutdown();
    }

    /// Tr-5: refs from trait in TM definition type sig constraint
    #[test]
    fn test_refs_tr5_tm_def_type_sig_constraint() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 31, 19, true);
        ctx.assert_refs(&locs, 5, "Lib::MyEq");
        ctx.shutdown();
    }

    /// Tr-6: refs from trait in trait alias RHS
    #[test]
    fn test_refs_tr6_trait_alias_rhs() {
        let mut ctx = LspTestCtx::setup("refs_tr", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 35, 29, true);
        ctx.assert_refs(&locs, 5, "Lib::Describable");
        ctx.shutdown();
    }

    // =======================================================================
    // TrA: Trait Alias tests (project: refs_tra)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //  11: trait Printable = ToString + Describable;  (TrA-1: definition)
    //  14: show : [a : Printable] a -> String;        (TrA-2: GV type sig)

    /// TrA-1: refs from trait alias definition LHS
    #[test]
    fn test_refs_tra1_trait_alias_definition() {
        let mut ctx = LspTestCtx::setup("refs_tra", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 11, 6, true);
        ctx.assert_refs(&locs, 3, "Lib::Printable");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// TrA-2: refs from trait alias in GV type sig constraint
    #[test]
    fn test_refs_tra2_gv_type_sig_constraint() {
        let mut ctx = LspTestCtx::setup("refs_tra", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 14, 12, true);
        ctx.assert_refs(&locs, 3, "Lib::Printable");
        ctx.shutdown();
    }

    // =======================================================================
    // AT: Associated Type tests (project: refs_at)
    // =======================================================================
    //
    // lib.fix lines (0-indexed):
    //   5: type Yielded iter;                                              (AT-1)
    //   6: advance : iter -> Option (iter, MyIterator::Yielded iter);      (AT-4)
    //  13: type Yielded MyIter = I64;                                      (AT-2)
    //  21: ... MyIterator::Yielded iter = I64 ...                          (AT-3)
    //  33: type Sum n m;                                                   (AT-5)

    /// AT-1: refs from assoc type declaration
    #[test]
    fn test_refs_at1_assoc_type_declaration() {
        let mut ctx = LspTestCtx::setup("refs_at", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 5, 9, true);
        ctx.assert_refs(&locs, 5, "Lib::MyIterator::Yielded");
        assert_has_ref_in_file(&locs, "main.fix");
        ctx.shutdown();
    }

    /// AT-2: refs from assoc type impl LHS
    #[test]
    fn test_refs_at2_assoc_type_impl() {
        let mut ctx = LspTestCtx::setup("refs_at", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 13, 9, true);
        ctx.assert_refs(&locs, 5, "Lib::MyIterator::Yielded");
        ctx.shutdown();
    }

    /// AT-3: refs from assoc type in Equality constraint
    #[test]
    fn test_refs_at3_equality_constraint() {
        let mut ctx = LspTestCtx::setup("refs_at", &["lib.fix", "main.fix"]);
        // `sum_iter : [iter : MyIterator, MyIterator::Yielded iter = I64] ...`
        //  col:       0         1         2         3         4
        //             01234567890123456789012345678901234567890123456789
        // `MyIterator::Yielded` starts at col 31, `Yielded` at col 43
        let locs = ctx.find_refs("lib.fix", 21, 43, true);
        ctx.assert_refs(&locs, 5, "Lib::MyIterator::Yielded");
        ctx.shutdown();
    }

    /// AT-4: refs from assoc type usage in type
    #[test]
    fn test_refs_at4_usage_in_type() {
        let mut ctx = LspTestCtx::setup("refs_at", &["lib.fix", "main.fix"]);
        // `    advance : iter -> Option (iter, MyIterator::Yielded iter);`
        //  col: 0         1         2         3         4         5
        //       0123456789012345678901234567890123456789012345678901234567
        // `MyIterator::Yielded` starts at col 36, `Yielded` at col 48
        let locs = ctx.find_refs("lib.fix", 6, 48, true);
        ctx.assert_refs(&locs, 5, "Lib::MyIterator::Yielded");
        ctx.shutdown();
    }

    /// AT-5: refs for higher arity associated type
    #[test]
    fn test_refs_at5_higher_arity() {
        let mut ctx = LspTestCtx::setup("refs_at", &["lib.fix", "main.fix"]);
        let locs = ctx.find_refs("lib.fix", 33, 9, true);
        ctx.assert_refs(&locs, 2, "Lib::Nat::Sum");
        ctx.shutdown();
    }

    // =======================================================================
    // Imp: Import-statement reference tests (project: refs_imports)
    // =======================================================================
    //
    // refs_imports/lib.fix:
    //   2: helper : I64 -> I64;
    //   3: helper = |x| x + 1;
    //   5: truth : I64;
    //   6: truth = 42;
    //   8: type Vec2 = struct { x : I64, y : I64 };
    //  10: trait a : MyTrait { ... }
    //
    // refs_imports/main.fix:
    //   3: import Lib::{helper, Vec2, MyTrait};
    //   4: import Lib hiding {truth};
    //   7: use_helper = |x| helper(x);
    //  10: make_vec = Vec2 { x : 1, y : 2 };
    //  14: impl MyType : MyTrait { ... }

    /// IMP-1: refs of a value (`helper`) include its leaf in `import` items.
    #[test]
    fn test_refs_imp1_value_in_import() {
        let mut ctx = LspTestCtx::setup("refs_imports", &["lib.fix", "main.fix"]);
        // From the declaration LHS in lib.fix.
        let locs = ctx.find_refs("lib.fix", 2, 0, true);
        ctx.assert_ref_texts(&locs, "Lib::helper");
        assert_has_ref_in_file(&locs, "lib.fix");
        assert_has_ref_in_file(&locs, "main.fix");
        // Expected refs: decl + def in lib.fix + the import-leaf + the use.
        ctx.assert_refs(&locs, 4, "Lib::helper");
        ctx.shutdown();
    }

    /// IMP-2: refs of a value include the leaf in a `hiding {...}` clause.
    #[test]
    fn test_refs_imp2_value_in_hiding() {
        let mut ctx = LspTestCtx::setup("refs_imports", &["lib.fix", "main.fix"]);
        // From the declaration LHS of `truth`.
        let locs = ctx.find_refs("lib.fix", 5, 0, true);
        ctx.assert_ref_texts(&locs, "Lib::truth");
        assert_has_ref_in_file(&locs, "main.fix");
        // Expected: decl + def in lib.fix + hiding-leaf in main.fix.
        ctx.assert_refs(&locs, 3, "Lib::truth");
        ctx.shutdown();
    }

    /// IMP-3: refs of a type (`Vec2`) include its leaf in `import` items.
    #[test]
    fn test_refs_imp3_type_in_import() {
        let mut ctx = LspTestCtx::setup("refs_imports", &["lib.fix", "main.fix"]);
        // Cursor on `Vec2` in its type definition (line 8, col 5).
        let locs = ctx.find_refs("lib.fix", 8, 5, true);
        ctx.assert_ref_texts(&locs, "Lib::Vec2");
        assert_has_ref_in_file(&locs, "main.fix");
        // Expected refs: type defn + import-leaf + type sig + MakeStruct.
        ctx.assert_refs(&locs, 4, "Lib::Vec2");
        ctx.shutdown();
    }

    /// IMP-4: refs of a trait (`MyTrait`) include its leaf in `import` items.
    #[test]
    fn test_refs_imp4_trait_in_import() {
        let mut ctx = LspTestCtx::setup("refs_imports", &["lib.fix", "main.fix"]);
        // Cursor on `MyTrait` in its trait declaration (line 10, col 11).
        let locs = ctx.find_refs("lib.fix", 10, 11, true);
        ctx.assert_ref_texts(&locs, "Lib::MyTrait");
        assert_has_ref_in_file(&locs, "main.fix");
        // Expected refs: trait decl + import-leaf + impl block.
        ctx.assert_refs(&locs, 3, "Lib::MyTrait");
        ctx.shutdown();
    }

    // =======================================================================
    // FV: Field / Variant references — declaration plus auto-method call
    // sites, import-leaves, and bare member-name uses in MakeStruct,
    // Pattern::Struct, Pattern::Union.
    // =======================================================================
    //
    // refs_field_variant/lib.fix lines (0-indexed):
    //   4: `type Point = unbox struct { x : I64, y : I64 };`
    //                                  ^ col 28 = field name `x`
    //   9: `type Maybe a = box union {`
    //  10: `    some : a,`
    //          ^ col 4 = variant name `some`
    //  16: `make_point = Point { x : 1, y : 2 };`        (MakeStruct field-name)
    //  19: `destruct = |Point { x : x, y : _ }| x;`      (Pattern::Struct field-name)
    //  22: `use_getter = |p| p.@x;`                      (auto getter)
    //  25: `use_setter = |p| p.set_x(0);`                (auto setter)
    //  28: `use_modifier = |p| p.mod_x(|x| x + 1);`      (auto modifier)
    //  33: `use_index = |p| p[^x].iset(99);`             (index syntax)
    //  37: `make_some_val = Maybe::some(42);`            (variant constructor)
    //  40: `use_is = |m| m.is_some;`                     (auto is_)
    //  43: `use_as = |m| m.as_some;`                     (auto as_)
    //  46: `use_mod = |m| m.mod_some(|x| x + 1);`        (auto mod_)
    //  50: `    some(v) => v,`                           (Pattern::Union)

    /// FV-1: refs from a struct field declaration name.
    /// Decl + MakeStruct + Pattern::Struct + getter + setter + modifier + index = 7.
    #[test]
    fn test_refs_fv1_struct_field_decl() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 4, 28, true);
        assert_eq!(
            locs.len(),
            7,
            "Expected exactly 7 references to field `x`, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    /// FV-2: refs from a union variant declaration name.
    /// Decl + constructor + is_some + as_some + mod_some + Pattern::Union = 6.
    #[test]
    fn test_refs_fv2_union_variant_decl() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 9, 4, true);
        assert_eq!(
            locs.len(),
            6,
            "Expected exactly 6 references to variant `some`, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    /// FV-3: include_declaration=false strips just the declaration span,
    /// leaving 6 occurrences for field `x`.
    #[test]
    fn test_refs_fv3_struct_field_no_decl() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 4, 28, false);
        assert_eq!(
            locs.len(),
            6,
            "Expected 6 use-site occurrences, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    /// FV-4: the `x` of an `[^x]` index syntax reports as a reference to field `x`.
    #[test]
    fn test_refs_fv4_index_syntax_in_field_refs() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 4, 28, true);
        let found_caret_x = locs.iter().any(|loc| {
            let uri = loc["uri"].as_str().unwrap();
            let file_path = PathBuf::from(uri.strip_prefix("file://").unwrap());
            let mut range = loc.get("range").unwrap().clone();
            // Take in the character before the reference, which the index syntax writes as `^`.
            let start = range["start"]["character"].as_u64().unwrap();
            range["start"]["character"] = json!(start - 1);
            read_text_at_range(&file_path, &range) == "^x"
        });
        assert!(
            found_caret_x,
            "Expected the `x` of `[^x]` among field refs, got: {:?}",
            locs
        );
        ctx.shutdown();
    }

    /// FV-5: cursor on a MakeStruct field name resolves to the same Field
    /// EndNode and yields the full set of references.
    #[test]
    fn test_refs_fv5_makestruct_field_name() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        // `make_point = Point { x : 1, y : 2 };` — `x` is at col 21.
        let locs = ctx.find_refs("lib.fix", 16, 21, true);
        assert_eq!(
            locs.len(),
            7,
            "Expected 7 references when starting from MakeStruct field-name, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    /// FV-6: cursor on a Pattern::Struct field name resolves to the same
    /// Field EndNode.
    #[test]
    fn test_refs_fv6_pattern_struct_field_name() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        // `destruct = |Point { x : x, y : _ }| x;` — first `x` (the field
        // name) is at col 20.
        let locs = ctx.find_refs("lib.fix", 19, 20, true);
        assert_eq!(
            locs.len(),
            7,
            "Expected 7 references when starting from Pattern::Struct field-name, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    /// FV-7: cursor on a Pattern::Union variant name resolves to the same
    /// Variant EndNode.
    #[test]
    fn test_refs_fv7_pattern_union_variant_name() {
        let mut ctx = LspTestCtx::setup("refs_field_variant", &["lib.fix"]);
        // `    some(v) => v,` — `some` at col 4.
        let locs = ctx.find_refs("lib.fix", 50, 4, true);
        assert_eq!(
            locs.len(),
            6,
            "Expected 6 references when starting from Pattern::Union variant-name, got {}: {:?}",
            locs.len(),
            locs
        );
        ctx.shutdown();
    }

    // =======================================================================
    // Loc: Local-name tests (project: goto_local, reused)
    // =======================================================================
    //
    // These verify that find-references on a local name (let binder, lambda
    // param, match arm binding, struct destructure field) returns the binder
    // plus every in-scope use, with shadowed uses excluded.
    //
    // lib.fix lines (0-indexed) — see cases/goto_local/lib.fix:
    //   9:  `    let x = 1 in`                binder `x` at col 8
    //  10:  `    x + 1`                       use of `x` at col 4
    //  16:  `lam_arg = |a| a + 1;`            binder `a` at col 11, use at col 14
    //  50:  `    let s = 1 in`                outer binder `s` at col 8
    //  51:  `    let s = 2 in`                inner binder `s` at col 8
    //  52:  `    s`                           inner `s` use at col 4
    //  59:  `    let y = 1 in`                binder `y` at col 8
    //  60:  `    y + y + y + 1`               three uses at cols 4, 8, 12

    /// Loc-1: simple `let` binder + single use (include_declaration=true).
    #[test]
    fn test_refs_local_let_include_decl() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 10, 4, true);
        ctx.assert_refs(&locs, 2, "x");
        ctx.shutdown();
    }

    /// Loc-2: simple `let` without the declaration.
    #[test]
    fn test_refs_local_let_exclude_decl() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 10, 4, false);
        ctx.assert_refs(&locs, 1, "x");
        ctx.shutdown();
    }

    /// Loc-3: lambda parameter — click on binder, get binder + use.
    #[test]
    fn test_refs_local_lambda_from_binder() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 16, 11, true);
        ctx.assert_refs(&locs, 2, "a");
        ctx.shutdown();
    }

    /// Loc-4: multi-use `let` — all three uses plus the binder.
    #[test]
    fn test_refs_local_multi_use() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 60, 4, true);
        ctx.assert_refs(&locs, 4, "y");
        ctx.shutdown();
    }

    /// Loc-5: shadowing — references for the OUTER `s` exclude the inner
    /// binder and the inner use. With include_declaration=true, only the
    /// outer binder itself is returned (it has zero uses).
    #[test]
    fn test_refs_local_shadow_outer() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 50, 8, true);
        ctx.assert_refs(&locs, 1, "s");
        // Confirm the single location is the outer binder, not the inner.
        let loc = &locs[0];
        let line = loc["range"]["start"]["line"].as_u64().unwrap();
        assert_eq!(line, 50, "Should point to the outer binder");
        ctx.shutdown();
    }

    /// Loc-6: shadowing — references for the INNER `s` include the inner
    /// binder and the inner use, but not the outer binder.
    #[test]
    fn test_refs_local_shadow_inner() {
        let mut ctx = LspTestCtx::setup("goto_local", &["lib.fix"]);
        let locs = ctx.find_refs("lib.fix", 51, 8, true);
        ctx.assert_refs(&locs, 2, "s");
        for loc in &locs {
            let line = loc["range"]["start"]["line"].as_u64().unwrap();
            assert!(
                line == 51 || line == 52,
                "Inner scope reference should be on line 51 or 52, got {}",
                line
            );
        }
        ctx.shutdown();
    }

    /// The detail of a call hierarchy item is the signature of the value as it was written, with its
    /// type aliases.
    #[test]
    fn test_call_hierarchy_detail_keeps_the_type_aliases_of_the_signature() {
        let mut ctx = LspTestCtx::setup("signature_with_alias", &["main.fix"]);

        let items = ctx.prepare_call_hierarchy("main.fix", 12, 0);
        assert_eq!(items.len(), 1, "{:?}", items);
        assert_eq!(
            items[0]["detail"].as_str(),
            Some("[a : Std::ToString] (a -> b) -> Main::Named a -> Main::Named b"),
            "{:?}",
            items
        );

        ctx.shutdown();
    }

    /// In a value whose body fails its type check, a variable an arm or a lambda binds hides the
    /// global value of the same name: the references to the global `w` are its declaration, its
    /// definition and the `w` of the `none()` arm.
    #[test]
    fn test_refs_global_hidden_by_locals_of_an_ill_typed_body() {
        let mut ctx = LspTestCtx::setup("refs_locals_in_ill_typed_body", &["main.fix"]);
        let locs = ctx.find_refs("main.fix", 2, 0, true);
        ctx.assert_refs(&locs, 3, "Main::w");
        let locs = ctx.find_refs("main.fix", 7, 29, true);
        ctx.assert_refs(&locs, 2, "w");
        ctx.shutdown();
    }
}
