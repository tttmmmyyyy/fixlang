// LSP integration tests for the "textDocument/completion" feature: which candidates the server
// offers, what a resolved candidate inserts, and the order the candidates are ranked in.

#[cfg(test)]
mod tests {
    use super::super::case_project::setup_test_env;
    use super::super::completion_harness::{
        find_sort_text, wait_for_completion_items, LspCompletionCtx,
    };
    use super::super::lsp_client::LspClient;
    use super::super::text_edit::{apply_lsp_edits, parse_text_edits};
    use crate::ast::name::FullName;
    use serde_json::{json, Value};
    use std::{fs, path::Path, time::Duration};

    /// Test that associated types appear in completion candidates.
    /// The completion project defines various entities:
    /// - Type (struct): MyData
    /// - Type alias: MyInt
    /// - Value (function): my_func
    /// - Trait: MyTrait
    /// - Trait alias: MyTraitAlias
    /// - Trait member: MyTrait::get_elem
    /// - Associated type: MyTrait::Elem
    #[test]
    fn test_completion_includes_all_entity_kinds() {
        let mut ctx = LspCompletionCtx::setup("completion", &["lib.fix", "main.fix"]);

        // Request completion at line 0, col 0 to get all available completions.
        let items = ctx.complete("main.fix", 0, 0);

        // Extract labels from completion items.
        let labels: Vec<String> = items
            .iter()
            .filter_map(|item| item.get("label").and_then(|l| l.as_str()).map(String::from))
            .collect();

        // Type (struct)
        assert!(
            labels.iter().any(|l| l == "Lib::MyData"),
            "Type `MyData` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Type alias
        assert!(
            labels.iter().any(|l| l == "Lib::MyInt"),
            "Type alias `MyInt` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Value (function)
        assert!(
            labels.iter().any(|l| l == "Lib::my_func"),
            "Value `my_func` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Trait
        assert!(
            labels.iter().any(|l| l == "Lib::MyTrait"),
            "Trait `MyTrait` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Trait alias
        assert!(
            labels.iter().any(|l| l == "Lib::MyTraitAlias"),
            "Trait alias `MyTraitAlias` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Trait member (value)
        assert!(
            labels.iter().any(|l| l == "Lib::MyTrait::get_elem"),
            "Trait member `get_elem` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        // Associated type
        assert!(
            labels.iter().any(|l| l.contains("Elem")),
            "Associated type `Elem` should appear in completion candidates. Got labels: {:?}",
            labels
        );

        ctx.shutdown();
    }

    /// Snapshot of the completion *insertion* behavior. Pins down what the
    /// server sends back for `completionItem/resolve` for four shapes:
    ///
    ///   typing            expected insert_text         notes
    ///   ----              --------------------         -----
    ///   `func`            `func(${1:?x}, ${2:?y})`     plain identifier
    ///   `y.func`          `func(${1:?x})`              dot-call drops last param
    ///   `Hoge::func`      `func(${1:?x}, ${2:?y})`     qualified
    ///   `y.Hoge::func`    `func(${1:?x})`              dot-call + qualified
    ///
    /// Note the `insert_text` is just the part the client splices in over
    /// the completed identifier — the namespace prefix the user already
    /// typed stays as-is on the source side. Param names `x` / `y` come
    /// from the `# Parameters` section of the doc comment on
    /// `Hoge::func`. Each name is wrapped in `?` so the inserted text is
    /// a user-hole expression (`?x` / `?y`) — the source therefore
    /// elaborates with `Std::#hole` placeholders that produce ERR_HOLE
    /// rather than "undefined name `x`" diagnostics. The `${N:...}` LSP
    /// snippet syntax additionally tells supporting clients to put the
    /// cursor on the first hole and let Tab move it to the next one,
    /// with each placeholder pre-selected so typing overwrites it.
    #[test]
    fn test_completion_insert_text_for_function_with_two_params() {
        let mut ctx = LspCompletionCtx::setup("completion_insert", &["main.fix"]);

        // The fixture file `main.fix` contains the following lines (0-indexed):
        //   13:     let _ = func;            // cursor right after `func` -> col 16
        //   14:     let _ = y.func;          // cursor right after `func` -> col 18
        //   15:     let _ = Hoge::func;      // cursor right after `func` -> col 22
        //   16:     let _ = y.Hoge::func;    // cursor right after `func` -> col 24
        let cases = [
            (13u32, 16u32, "func(${1:?x}, ${2:?y})", "plain identifier"),
            (14, 18, "func(${1:?x})", "dot-call drops last param"),
            (15, 22, "func(${1:?x}, ${2:?y})", "qualified identifier"),
            (16, 24, "func(${1:?x})", "dot-call + qualified"),
        ];

        for (line, col, expected_insert, label) in cases {
            let items = ctx.complete("main.fix", line, col);

            // Find the candidate for `Main::Hoge::func`.
            let item = items
                .iter()
                .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("Main::Hoge::func"))
                .cloned()
                .unwrap_or_else(|| {
                    panic!(
                        "[{}] Expected `Main::Hoge::func` in completion candidates at \
                         line {}, col {}. Got labels: {:?}",
                        label,
                        line,
                        col,
                        items
                            .iter()
                            .filter_map(|it| it.get("label").and_then(|l| l.as_str()))
                            .collect::<Vec<_>>()
                    )
                });

            // Resolve to fetch the final insert_text (the initial response only
            // sets it to the bare name; resolve is what appends the `(x, y)`).
            let resolved = ctx.resolve(item);
            let actual_insert = resolved
                .get("insertText")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| {
                    panic!(
                        "[{}] Resolved item missing insertText. Got: {}",
                        label, resolved
                    )
                });

            assert_eq!(
                actual_insert, expected_insert,
                "[{}] insertText mismatch at line {}, col {}",
                label, line, col
            );

            // `insertTextFormat` must be `Snippet` (= 2) so the editor
            // expands the `${N:?x}` tab-stops; otherwise the placeholder
            // syntax would be inserted as literal text.
            assert_eq!(
                resolved.get("insertTextFormat").and_then(|v| v.as_i64()),
                Some(2),
                "[{}] insertTextFormat should be Snippet (2) at line {}, col {}",
                label,
                line,
                col
            );
        }

        ctx.shutdown();
    }

    /// Completing a value of a module the file imports only part of attaches edits that add the
    /// value to the file's import statement, and leave an `import` written in a comment or a
    /// string literal as it stands.
    #[test]
    fn test_completion_auto_import_edits_the_import_statements_alone() {
        let mut ctx = LspCompletionCtx::setup("completion-auto-import", &["lib.fix", "main.fix"]);
        let source = fs::read_to_string(ctx.project_dir.join("main.fix")).unwrap();
        let (line, text) = source
            .lines()
            .enumerate()
            .find(|(_, text)| text.contains("Lib::other_value"))
            .unwrap();
        let col = text.find("other_value").unwrap() + "other_v".len();

        let items = ctx.complete("main.fix", line as u32, col as u32);
        let item = items
            .iter()
            .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("Lib::other_value"))
            .cloned()
            .expect("`Lib::other_value` is a candidate");
        let resolved = ctx.resolve(item);
        let edits = resolved
            .get("additionalTextEdits")
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("the resolved item carries import edits: {}", resolved));

        assert_eq!(
            apply_lsp_edits(&source, &parse_text_edits(edits)),
            source.replace(
                "import Lib::lib_value;\n\n//",
                "import Lib::{lib_value, other_value};\n\n//"
            )
        );

        ctx.shutdown();
    }

    /// Completing a value typed as an absolute path attaches no import edits: the absolute path
    /// reaches the value without an import, and in the fixture an import of `Lib::other_value`
    /// would make `other_value`, which names the file's own value, ambiguous.
    #[test]
    fn test_completion_of_an_absolute_path_adds_no_import() {
        let mut ctx = LspCompletionCtx::setup("completion-absolute-path", &["lib.fix", "main.fix"]);
        let source = fs::read_to_string(ctx.project_dir.join("main.fix")).unwrap();
        let (line, text) = source
            .lines()
            .enumerate()
            .find(|(_, text)| text.contains("::Lib::other_value"))
            .unwrap();
        let col = text.find("other_value").unwrap() + "other_v".len();

        let items = ctx.complete("main.fix", line as u32, col as u32);
        let item = items
            .iter()
            .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("Lib::other_value"))
            .cloned()
            .expect("`Lib::other_value` is a candidate");
        let resolved = ctx.resolve(item);

        assert_eq!(resolved.get("additionalTextEdits"), None, "{}", resolved);

        ctx.shutdown();
    }

    /// `Hoge::old_func` carries a `DEPRECATED[...]` pragma in the fixture.
    /// Its completion item should advertise that to the client via both the
    /// legacy `deprecated: true` boolean (LSP <3.15) and the modern
    /// `tags: [Deprecated]` field (LSP >=3.15) so editors render the
    /// strikethrough in the candidate list. The deprecation message must
    /// also reach the resolved item's documentation so users see *why* the
    /// symbol is discouraged.
    #[test]
    fn test_completion_marks_deprecated_symbols() {
        let mut ctx = LspCompletionCtx::setup("completion_deprecated", &["main.fix"]);

        // Position is irrelevant for "list everything"; use line 0, col 0.
        let items = ctx.complete("main.fix", 0, 0);

        let labels: Vec<String> = items
            .iter()
            .filter_map(|it| it.get("label").and_then(|l| l.as_str()).map(String::from))
            .collect();

        let deprecated_item = items
            .iter()
            .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("Main::Hoge::old_func"))
            .unwrap_or_else(|| {
                panic!(
                    "Expected `Main::Hoge::old_func` in completion candidates. \
                     Got labels: {:?}",
                    labels
                )
            });

        // Legacy field.
        assert_eq!(
            deprecated_item.get("deprecated").and_then(|v| v.as_bool()),
            Some(true),
            "`deprecated: true` should be set on the completion item for \
             `Main::Hoge::old_func`. Got: {}",
            deprecated_item
        );

        // Modern field. `CompletionItemTag::DEPRECATED` serialises to `1`.
        let tags = deprecated_item
            .get("tags")
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| {
                panic!(
                    "`tags` array should be set on the deprecated completion \
                     item. Got: {}",
                    deprecated_item
                )
            });
        assert!(
            tags.iter().any(|t| t.as_i64() == Some(1)),
            "`tags` should contain `Deprecated` (=1) for \
             `Main::Hoge::old_func`. Got tags: {:?}",
            tags
        );

        // A live symbol of the same fixture carries neither marker, which is
        // what tells a server that marks the deprecated symbol from one that
        // marks every symbol.
        let live_item = items
            .iter()
            .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("Main::Hoge::new_func"))
            .unwrap_or_else(|| panic!("Expected `Main::Hoge::new_func` in candidates"));
        assert_eq!(
            live_item.get("deprecated").and_then(|v| v.as_bool()),
            None,
            "Non-deprecated symbol must not have `deprecated: true`. Got: {}",
            live_item
        );
        assert!(
            live_item
                .get("tags")
                .and_then(|v| v.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(true),
            "Non-deprecated symbol must not have any tags. Got: {}",
            live_item
        );

        // The deprecation message itself must surface in the resolved
        // item's documentation so the user sees *why* the symbol is
        // discouraged in the candidate's detail panel.
        let resolved = ctx.resolve(deprecated_item.clone());
        let doc_value = resolved.get("documentation").unwrap_or_else(|| {
            panic!(
                "Resolved deprecated item should have documentation. Got: {}",
                resolved
            )
        });
        // documentation can be a plain string or `{ kind, value }` for
        // MarkupContent. We only care that the message is in there.
        let doc_text = doc_value
            .as_str()
            .map(String::from)
            .or_else(|| {
                doc_value
                    .get("value")
                    .and_then(|v| v.as_str())
                    .map(String::from)
            })
            .unwrap_or_else(|| {
                panic!(
                    "Documentation should be a string or MarkupContent. Got: {}",
                    doc_value
                )
            });
        assert!(
            doc_text.contains("Use `new_func` instead."),
            "Documentation should contain the DEPRECATED message. Got: {}",
            doc_text
        );

        ctx.shutdown();
    }

    /// `42.<cursor>` in a body that mentions both `myfunc1 : U32 -> U32 -> U32`
    /// and `myfunc2 : I64 -> I64 -> I64` — `42` is `I64` so `myfunc2` should
    /// outrank `myfunc1` in the completion list. Verifies the dot-completion
    /// ranking pipeline: receiver-type extraction and tier-based `sortText`
    /// assignment.
    #[test]
    fn test_completion_dot_sort_ranks_matching_receiver_above_others() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort", &["main.fix"]);

        // Cursor right after the dot in `    42.` on line 13 (0-indexed),
        // column 7 (= byte right after `.`). The dot-completion full
        // re-elaborate can take longer than the five seconds `complete` waits
        // on a cold cache, so the wait here is given longer.
        let items = ctx.complete_with_timeout("main.fix", 13, 7, Duration::from_secs(60));

        assert_myfunc2_outranks_myfunc1(&items);

        ctx.shutdown();
    }

    /// The on-disk file has a parse error (`42` with no dot inside
    /// `(...)`), so the snapshot Program built at LSP startup may be
    /// missing the user's module entirely. The user then types `.`
    /// (live buffer becomes parseable as `42.pure()`) and triggers
    /// completion. Type-aware ranking must still apply: the receiver
    /// type is recovered from the repaired live buffer even when the
    /// startup snapshot lacks the module.
    #[test]
    fn test_completion_dot_sort_stale_snapshot_after_dot_added() {
        let (temp_dir, project_dir) = setup_test_env("completion-dot-sort-stale");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");

        // Open the parse-erroring file. didOpen sends the on-disk
        // content; we don't save (which is what triggers diagnostics
        // in this server) — the LSP startup `Start` message already
        // ran diagnostics once before the open.
        client
            .open_document(Path::new("main.fix"))
            .expect("open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Replay: the user types `.` after `42`, turning the line
        // into `    42.`. didChange notifications carry the full text
        // (the LSP capability advertised `change: 1` = full sync).
        let abs_path = project_dir.join("main.fix");
        let dot_added = fs::read_to_string(&abs_path)
            .expect("read main.fix")
            .replace("    42\n", "    42.\n");
        let uri = client.file_uri(Path::new("main.fix"));
        client
            .send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": 2 },
                    "contentChanges": [ { "text": dot_added } ]
                }),
            )
            .expect("send didChange");

        // Trigger completion right after the inserted dot. Find the
        // line that ends with `42.` so the test stays robust to fixture
        // edits.
        let line = dot_added
            .lines()
            .position(|l| l.trim_end().ends_with("42."))
            .expect("find `42.` line in dot_added") as u32;
        let col = dot_added
            .lines()
            .nth(line as usize)
            .map(|l| l.find('.').unwrap() as u32 + 1)
            .expect("find `.` column");

        let id = client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }),
            )
            .expect("send completion");

        let items = wait_for_completion_items(&mut client, id, Duration::from_secs(60))
            .unwrap_or_else(|| {
                let log_path = project_dir.join(".fixlang/fix.log");
                let log_content =
                    fs::read_to_string(&log_path).unwrap_or_else(|_| "<no log>".into());
                let completion_log: String = log_content
                    .lines()
                    .filter(|l| l.contains("[completion]"))
                    .collect::<Vec<_>>()
                    .join("\n");
                panic!(
                    "completion did not respond within 60s.\n\
                     [completion] log lines:\n{}",
                    if completion_log.is_empty() {
                        "<none>".to_string()
                    } else {
                        completion_log
                    }
                );
            });

        let log_path = project_dir.join(".fixlang/fix.log");
        let log_content = fs::read_to_string(&log_path).unwrap_or_default();
        let completion_log: String = log_content
            .lines()
            .filter(|l| l.contains("[completion]"))
            .collect::<Vec<_>>()
            .join("\n");
        eprintln!(
            "===== [completion] log lines (scenario B) =====\n{}\n=========================================",
            if completion_log.is_empty() {
                "<none>".to_string()
            } else {
                completion_log
            }
        );

        let item_summary: Vec<String> = items
            .iter()
            .filter_map(|it| {
                let label = it.get("label")?.as_str()?;
                let sort = it
                    .get("sortText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<none>");
                Some(format!("{:>40}  sort={}", label, sort))
            })
            .filter(|s| s.contains("Main::") || s.contains("myfunc"))
            .collect();
        eprintln!(
            "===== Main:: items (scenario B) =====\n{}\n=====================================",
            item_summary.join("\n")
        );

        let _ = client.shutdown();
        let _ = client.verify_no_protocol_error();
        drop(temp_dir);

        // Assertion: myfunc2 should out-rank myfunc1 even when the
        // snapshot Program was built from a parse-erroring source.
        match (
            find_sort_text(&items, "Main::myfunc1"),
            find_sort_text(&items, "Main::myfunc2"),
        ) {
            (Some(s1), Some(s2)) => {
                assert!(
                    s2 < s1,
                    "scenario B: myfunc2 should sort before myfunc1; got myfunc2={:?}, myfunc1={:?}",
                    s2, s1
                );
            }
            (s1, s2) => panic!(
                "scenario B: missing sortText for Main::myfunc1 ({:?}) or Main::myfunc2 ({:?})",
                s1, s2
            ),
        }
    }

    /// `let n = range(50, 101).<cursor>` with the cursor right after
    /// the dot at end of line. Some `Std::Iterator::*` method (e.g.
    /// `fold`) must be ranked strictly above an alphabetically-earlier
    /// candidate like `Std::Add::add` — the dot-completion ranker must
    /// classify the receiver as a `RangeIterator`-like type and place
    /// Iterator methods in a lower-numbered tier.
    #[test]
    fn test_completion_dot_sort_iterator_at_end_of_line() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-iterator", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: main : IO () = (
        //   3:     let n = range(50, 101).
        //   4:     pure()
        //   5: );
        //
        // The `.` is at column 26 (4 spaces + "let n = range(50, 101)" =
        // 22 chars + `.` = 27 chars total; the dot is the 27th char,
        // so byte-after-dot is column 27).
        let items = ctx.complete("main.fix", 3, 27);

        // Dump the [completion] log lines so we can see what the
        // dot-context extractor actually observed as the receiver
        // type (it logs `dot-context receiver type: <ty>`).
        let log_path = ctx.project_dir.join(".fixlang/fix.log");
        if let Ok(log_content) = fs::read_to_string(&log_path) {
            let completion_log: String = log_content
                .lines()
                .filter(|l| l.contains("[completion]"))
                .collect::<Vec<_>>()
                .join("\n");
            eprintln!(
                "===== [completion] log lines =====\n{}\n==================================",
                if completion_log.is_empty() {
                    "<none>".to_string()
                } else {
                    completion_log
                }
            );
        } else {
            eprintln!(
                "===== [completion] log =====\n<no log file at {}>\n=============================",
                log_path.display()
            );
        }

        let dump_top: Vec<String> = items
            .iter()
            .filter_map(|it| {
                let label = it.get("label")?.as_str()?;
                let sort = it
                    .get("sortText")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<none>");
                Some(format!("{:>50}  sort={}", label, sort))
            })
            .take(20)
            .collect();
        eprintln!(
            "===== first 20 completion items =====\n{}\n=====================================",
            dump_top.join("\n")
        );

        let sort_fold = find_sort_text(&items, "Std::Iterator::fold");
        let sort_add = find_sort_text(&items, "Std::Add::add");
        eprintln!(
            "Std::Iterator::fold sort = {:?}, Std::Add::add sort = {:?}",
            sort_fold, sort_add
        );

        let s_fold = sort_fold.expect("Std::Iterator::fold should be a candidate");
        let s_add = sort_add.expect("Std::Add::add should be a candidate");
        assert!(
            s_fold < s_add,
            "Std::Iterator::fold should rank above Std::Add::add for a RangeIterator receiver; \
             got fold={:?}, add={:?}",
            s_fold,
            s_add
        );

        // No candidate label should contain `?` — those name the
        // opaque tycons introduced by opaque-tyvar desugar
        // (e.g. `Std::Iterator::range::?it`) and aren't anything
        // the user can write.
        let opaque_leaks: Vec<String> = items
            .iter()
            .filter_map(|it| it.get("label").and_then(|l| l.as_str()).map(String::from))
            .filter(|l| l.contains('?'))
            .collect();
        assert!(
            opaque_leaks.is_empty(),
            "completion list contains opaque-tycon labels: {:?}",
            opaque_leaks
        );

        ctx.shutdown();
    }

    /// `if cond { body.<cursor> }` where `cond` has the wrong type
    /// (here `42.myfunc2(7)` is `I64`, not `Bool`). With strict
    /// typecheck, the `cond` failure aborts elaboration of the body
    /// and the cursor's hole comes back with no inferred type, so
    /// `Main::myfunc2` cannot earn its Tier-0 rank. The
    /// `DiagnosticsConfig.error_tolerant` flag set on the completion
    /// path should make the typechecker swallow the cond error and
    /// keep elaborating siblings, restoring the I64 receiver type at
    /// the cursor.
    #[test]
    fn test_completion_dot_sort_error_tolerant_inside_if_body() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-error-tolerant", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: myfunc2 : I64 -> I64 -> I64 = |x, y| x + y;
        //   3: (blank)
        //   4: main : IO () = (
        //   5:     if 42.myfunc2(7) {
        //   6:         42.            <-- cursor right after the dot
        //   7:     }
        //   8:     pure()
        //   9: );
        //
        // Column 11 = byte just after `.` on the 8-space-indented `42.`.
        let items = ctx.complete("main.fix", 6, 11);

        let sort_myfunc2 = find_sort_text(&items, "Main::myfunc2")
            .expect("Main::myfunc2 should be a completion candidate");
        assert!(
            sort_myfunc2.starts_with('0'),
            "Main::myfunc2 should land in Tier 0 (sortText starting with `0`) \
             once error-tolerant typecheck preserves the inner hole's I64 \
             receiver; got {:?}",
            sort_myfunc2,
        );

        ctx.shutdown();
    }

    /// Assert type-aware ranking on the `myfunc1`/`myfunc2` fixture pair:
    /// `Main::myfunc2` (`I64` receiver) must land in Tier 0 and outrank
    /// `Main::myfunc1` (`U32` receiver).
    fn assert_myfunc2_outranks_myfunc1(items: &[Value]) {
        let sort_myfunc1 = find_sort_text(items, "Main::myfunc1")
            .expect("Main::myfunc1 should be a completion candidate");
        let sort_myfunc2 = find_sort_text(items, "Main::myfunc2")
            .expect("Main::myfunc2 should be a completion candidate");
        assert!(
            sort_myfunc2.starts_with('0'),
            "myfunc2 (I64 receiver) should be Tier 0; got {:?}",
            sort_myfunc2
        );
        assert!(
            sort_myfunc2 < sort_myfunc1,
            "myfunc2 (I64 receiver) should sort before myfunc1 (U32 receiver); \
             got myfunc2={:?}, myfunc1={:?}",
            sort_myfunc2,
            sort_myfunc1
        );
    }

    /// An annotation naming an unknown type variable (`(3 : b)`) sits in the
    /// binding right before the completion cursor. The tolerant elaborator
    /// must swallow the bad annotation and leave every node it substitutes
    /// typed — an untyped node aborts the server inside `fix_types` before
    /// it can answer. The sibling `42.` receiver keeps its `I64`, so ranking
    /// stays type-aware.
    #[test]
    fn test_completion_dot_beside_unknown_tyvar_annotation() {
        let mut ctx =
            LspCompletionCtx::setup("completion-tolerant-broken-annotation", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: myfunc1 : U32 -> U32 -> U32 = |x, y| x + y;
        //   3: (blank)
        //   4: myfunc2 : I64 -> I64 -> I64 = |x, y| x + y;
        //   5: (blank)
        //   6: main : IO () = (
        //   7:     let x = (3 : b);
        //   8:     let y = 42.    <-- cursor right after the dot
        //   9:     pure()
        //  10: );
        //
        // Column 15 = byte just after `.` on `    let y = 42.`.
        let items = ctx.complete_with_timeout("main.fix", 8, 15, Duration::from_secs(60));

        assert_myfunc2_outranks_myfunc1(&items);

        ctx.shutdown();
    }

    /// The completion cursor sits inside the annotated expression itself:
    /// `(42.<cursor> : b)` with `b` unknown. The tolerant elaborator drops
    /// the ill-formed annotation and still elaborates the child against the
    /// contextual type, so the receiver keeps its `I64` and ranking stays
    /// type-aware.
    #[test]
    fn test_completion_dot_inside_unknown_tyvar_annotation() {
        let mut ctx =
            LspCompletionCtx::setup("completion-tolerant-annotated-receiver", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: myfunc1 : U32 -> U32 -> U32 = |x, y| x + y;
        //   3: (blank)
        //   4: myfunc2 : I64 -> I64 -> I64 = |x, y| x + y;
        //   5: (blank)
        //   6: main : IO () = (
        //   7:     let x = (42. : b);    <-- cursor right after the dot
        //   8:     pure()
        //   9: );
        //
        // Column 16 = byte just after `.` in `(42.`.
        let items = ctx.complete_with_timeout("main.fix", 7, 16, Duration::from_secs(60));

        assert_myfunc2_outranks_myfunc1(&items);

        ctx.shutdown();
    }

    /// `let arr = [1,2,3]; arr.<cursor>` — methods in `Std::Array::*`
    /// whose receiver position unifies with `Array I64` should land
    /// in Tier 0 sub-tier `a` (InsideTyCon), out-ranking unrelated
    /// candidates.
    #[test]
    fn test_completion_dot_sort_array_method() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-array", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2-4: doc comment
        //   5-6: string_specific definition (used by the sibling test)
        //   7: (blank)
        //   8: main : IO ();
        //   9: main = (
        //  10:     let arr = [1, 2, 3];
        //  11:     let _ = arr.   <-- cursor right after the dot
        //  12:     pure()
        //  13: );
        //
        // Column 16 = byte just after `.` on `    let _ = arr.`.
        let items = ctx.complete("main.fix", 11, 16);

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("Std::Array::push_back should be a candidate");
        assert!(
            sort_push_back.starts_with("0a"),
            "Std::Array::push_back should land in Tier 0, sub-tier `a` \
             (InsideTyCon) for an Array I64 receiver; got {:?}",
            sort_push_back,
        );

        ctx.shutdown();
    }

    /// `[].<cursor>` — the receiver's type `Array #a` has a type variable the
    /// elaboration leaves open, and a function over arrays still lands in
    /// Tier 0, since its receiver position unifies with it.
    #[test]
    fn test_completion_dot_sort_empty_array_literal() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-empty-array", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: main : IO ();
        //   3: main = (
        //   4:     let _ = [].    <-- cursor right after the dot
        //   5:     pure()
        //   6: );
        //
        // Column 15 = byte just after `.` on `    let _ = [].`.
        let items = ctx.complete("main.fix", 4, 15);

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("Std::Array::push_back should be a candidate");
        assert!(
            sort_push_back.starts_with("0a"),
            "Std::Array::push_back should land in Tier 0, sub-tier `a` \
             (InsideTyCon) for an `Array #a` receiver; got {:?}",
            sort_push_back,
        );

        ctx.shutdown();
    }

    /// `let p = Point {...}; p.<cursor>` — the auto-generated field
    /// accessor `@x` should land in Tier 0 for a `Main::Point`
    /// receiver, since `Main::Point::@x : Point -> I64` has the
    /// matching head TyCon at the receiver position and lives
    /// directly under the receiver's namespace (sub-tier `a`).
    #[test]
    fn test_completion_dot_sort_struct_field() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-struct", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: type Point = unbox struct { x : I64, y : I64 };
        //   3: (blank)
        //   4: main : IO ();
        //   5: main = (
        //   6:     let p = Point { x: 1, y: 2 };
        //   7:     let _ = p.    <-- cursor right after the dot
        //   8:     pure()
        //   9: );
        //
        // Column 14 = byte just after `.` on `    let _ = p.`.
        let items = ctx.complete("main.fix", 7, 14);

        let sort_at_x = find_sort_text(&items, "Main::Point::@x")
            .expect("Main::Point::@x should be a candidate");
        assert!(
            sort_at_x.starts_with("0a"),
            "Main::Point::@x should be Tier 0 sub-tier `a` for a Point \
             receiver; got {:?}",
            sort_at_x,
        );

        ctx.shutdown();
    }

    /// For an `Array I64` receiver, a function whose receiver position
    /// is `Array String` (e.g. `Std::String::join`) should NOT be
    /// promoted to Tier 0. The bucket index puts it in the Array
    /// TyCon bucket (so it starts at Tier 1), but `Array String` and
    /// `Array I64` don't unify, so it must stay at Tier 1.
    #[test]
    fn test_completion_dot_sort_unify_filters_wrong_typearg() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-array", &["main.fix"]);

        // Same fixture / cursor as `test_completion_dot_sort_array_method`.
        let items = ctx.complete("main.fix", 11, 16);

        let sort_specific = find_sort_text(&items, "Main::string_specific")
            .expect("Main::string_specific should be a candidate");
        assert!(
            sort_specific.starts_with('1'),
            "Main::string_specific takes `Array String`, so for an Array I64 \
             receiver it must stay at Tier 1 (bucket match, unify fails); \
             got {:?}",
            sort_specific,
        );

        ctx.shutdown();
    }

    /// A struct pattern whose head names no struct — here `Item`, an
    /// associated type of `Std::Iterator` — is an error the strict
    /// typechecker reports. The completion pipeline runs
    /// `error_tolerant`, so it walks past that pattern and has to
    /// keep serving the rest of the body: the `arr.` receiver further
    /// down the same body still earns its `Array I64` type, which puts
    /// `Std::Array::push_back` in Tier 0.
    #[test]
    fn test_completion_dot_sort_past_bad_struct_pattern() {
        let mut ctx = LspCompletionCtx::setup("completion-struct-pattern-head", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: main : IO () = (
        //   3:     let Item { data : d } = 42;
        //   4:     let arr = [1, 2, 3];
        //   5:     let _ = arr.   <-- cursor right after the dot
        //   6:     pure()
        //   7: );
        //
        // Column 16 = byte just after `.` on `    let _ = arr.`.
        let items = ctx.complete("main.fix", 5, 16);

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("Std::Array::push_back should be a candidate");
        assert!(
            sort_push_back.starts_with('0'),
            "Std::Array::push_back should land in Tier 0 for an Array I64 \
             receiver even though an earlier pattern in the same body has a \
             bad head; got {:?}",
            sort_push_back,
        );

        ctx.shutdown();
    }

    /// A union pattern whose variant name the matched union does not
    /// have is an error the strict typechecker reports. The completion
    /// pipeline runs `error_tolerant`, so the pattern reaches type
    /// assignment with the namespace it was written with, and the
    /// server has to keep serving the rest of the body: the `arr.`
    /// receiver further down the same body still earns its `Array I64`
    /// type, which puts `Std::Array::push_back` in Tier 0.
    ///
    /// The project's `main.fix` puts the seven shapes that reach this
    /// state in one body, each above the `match` that writes it.
    #[test]
    fn test_completion_dot_sort_past_unresolved_union_pattern() {
        let mut ctx = LspCompletionCtx::setup("completion-union-pattern-unresolved", &["main.fix"]);

        // The cursor sits just after the dot of `    let _ = arr.`,
        // the 23rd line of main.fix (line 22 counting from 0) and its
        // column 16.
        let items = ctx.complete("main.fix", 22, 16);

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("Std::Array::push_back should be a candidate");
        assert!(
            sort_push_back.starts_with('0'),
            "Std::Array::push_back should land in Tier 0 for an Array I64 \
             receiver even though every `match` earlier in the same body \
             names a variant that cannot be resolved; got {:?}",
            sort_push_back,
        );

        ctx.shutdown();
    }

    /// The variable a union pattern binds is in scope in the arm's
    /// body even when the variant name resolves to nothing: the
    /// sub-pattern is typed all the same, so `arr : Array I64` keeps
    /// both its name and its annotated type, and a dot completion on
    /// it inside the arm's body puts `Std::Array::push_back` in
    /// Tier 0.
    #[test]
    fn test_completion_dot_sort_on_binder_of_unresolved_union_pattern() {
        let mut ctx =
            LspCompletionCtx::setup("completion-union-pattern-unresolved-binder", &["main.fix"]);

        // The cursor sits just after the dot of `            let _ = arr.`,
        // the 8th line of main.fix (line 7 counting from 0) and its
        // column 24.
        let items = ctx.complete("main.fix", 7, 24);

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("Std::Array::push_back should be a candidate");
        assert!(
            sort_push_back.starts_with('0'),
            "Std::Array::push_back should land in Tier 0 for the `arr` the \
             union pattern binds, whose annotation types it `Array I64`, \
             even though the pattern's variant name cannot be resolved; \
             got {:?}",
            sort_push_back,
        );

        ctx.shutdown();
    }

    /// When the user types a bare identifier (`mpq`) in a non-dot
    /// context after `import GMP.Q;`, the `GMP.Q::mpq` global must
    /// (a) appear in the completion response and (b) carry a
    /// `filterText` equal to its bare name (`"mpq"`) so the LSP client
    /// matches the typed text directly against the function name
    /// rather than fuzzy-matching the full qualified label and
    /// scoring the trailing-name match down behind same-prefix
    /// neighbours like `GMP.Q::MPQ::*`.
    #[test]
    fn test_completion_dotted_module_bare_name() {
        let mut ctx = LspCompletionCtx::setup("completion-dotted-module", &["lib.fix", "main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: import GMP.Q;
        //   3: (blank)
        //   4: main : IO ();
        //   5: main = (
        //   6:     let q = mpq(1, 2);   <-- cursor at end of "mpq" (col 15)
        //   7:     pure()
        //   8: );
        let items = ctx.complete("main.fix", 6, 15);

        let mpq_item = items
            .iter()
            .find(|it| it.get("label").and_then(|l| l.as_str()) == Some("GMP.Q::mpq"))
            .expect("GMP.Q::mpq should appear in the completion response");

        let filter_text = mpq_item.get("filterText").and_then(|v| v.as_str());
        assert_eq!(
            filter_text,
            Some("mpq"),
            "GMP.Q::mpq's filterText should be the bare name `mpq`, not the \
             full qualified label; got {:?}",
            filter_text,
        );

        ctx.shutdown();
    }

    /// `(a, a).<cursor>` inside a non-exhaustive `match` arm. The scenario
    /// can crash the elaborator if the Match's failed exhaustiveness check
    /// leaves the child subtree untyped and `fix_types` then unwrap-panics on
    /// the missing `type_`; a panic in the LSP process leaves the editor hung
    /// on the completion request.
    ///
    /// This test asserts only "the server stays up and replies".
    /// `test_completion_dot_after_tuple_infers_tuple_receiver` checks
    /// the stronger property that the receiver type was actually
    /// recovered from the partially-typed subtree.
    #[test]
    fn test_completion_dot_after_tuple_no_crash() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-after-tuple", &["main.fix"]);

        // main.fix line 6 (0-indexed): "    some(a) => (a, a)."
        // length 22, cursor at column 22 = byte just after the `.`.
        let items = ctx.complete("main.fix", 6, 22);

        assert!(
            !items.is_empty(),
            "completion response must include candidates even when \
             the surrounding match is structurally broken",
        );

        ctx.shutdown();
    }

    /// Where `test_completion_dot_after_tuple_no_crash` asks only that the
    /// server reply, this asks what the reply says: when dot completion fires
    /// at `(a, a).<cursor>` inside a structurally broken Match arm, every
    /// sub-node still carries an inferred type, so the dot-completion pipeline
    /// can read off `(I64, I64)` as the receiver. Tuple field accessors should
    /// land in Tier 0; unrelated methods on different TyCons (e.g.
    /// `Iterator::fold`) should not.
    ///
    /// A failure here signals that the tolerant elaborator is discarding
    /// typed sub-trees (or `fix_types` is truncating the substituted types) —
    /// a fresh tyvar at the receiver would put every method into the
    /// catch-all Tier 2/3, not Tier 0.
    #[test]
    fn test_completion_dot_after_tuple_infers_tuple_receiver() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-after-tuple", &["main.fix"]);

        let items = ctx.complete("main.fix", 6, 22);

        let sort_at_0 = find_sort_text(&items, "Std::Tuple2::@0")
            .expect("Std::Tuple2::@0 should appear in the completion list");
        assert!(
            sort_at_0.starts_with('0'),
            "Std::Tuple2::@0 should land in Tier 0 for a tuple receiver; got {:?}",
            sort_at_0,
        );

        // `Std::Iterator::fold` is a typical receiver-of-different-TyCon
        // method: were the receiver merely a fresh tyvar, it would
        // bucket-match and could be wrongly promoted. The receiver here is
        // `(I64, I64)`, which doesn't unify with `Iterator i`, so `fold` must
        // stay out of Tier 0.
        let sort_fold = find_sort_text(&items, "Std::Iterator::fold")
            .expect("Std::Iterator::fold should appear in the completion list");
        assert!(
            !sort_fold.starts_with('0'),
            "Std::Iterator::fold must NOT be Tier 0 for a tuple receiver; got {:?}",
            sort_fold,
        );

        ctx.shutdown();
    }

    /// Completion at a position that is NOT in dot context must NOT
    /// attach `sortText` to live items — the dot-context ranker is
    /// type-specific and irrelevant here, and keeping the field unset
    /// preserves the LSP client's default alphabetical ordering for
    /// live symbols. Two kinds of items are the exceptions: deprecated
    /// items get a `~`-prefixed sortText so they drop below live
    /// siblings, and the private items of modules outside the project
    /// (`Std::Tuple1::_act_0_const`, `Std::IO::IOHandle::set__data`, ...) get a
    /// `~~`-prefixed one.
    #[test]
    fn test_completion_dot_sort_no_dot_unchanged() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort", &["main.fix"]);

        // Line 11 of the `completion-dot-sort` fixture is the blank
        // line between `myfunc2`'s definition and `main`'s
        // declaration — a non-dot context.
        let items = ctx.complete("main.fix", 11, 0);

        assert!(
            !items.is_empty(),
            "non-dot completion should still return candidates"
        );
        // Non-deprecated items must not have sortText; deprecated
        // items (e.g. `Std::I16::to_I64`) must have a `~`-prefixed
        // sortText. We classify by inspecting `deprecated`/`tags` on
        // each item and require the two columns agree.
        let mismatched: Vec<String> = items
            .iter()
            .filter_map(|it| {
                let label = it.get("label").and_then(|v| v.as_str())?;
                let sort = it.get("sortText").and_then(|v| v.as_str());
                let deprecated_flag = it
                    .get("deprecated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let tag_flag = it
                    .get("tags")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().any(|t| t.as_i64() == Some(1)))
                    .unwrap_or(false);
                let is_deprecated = deprecated_flag || tag_flag;
                // A private item, or an accessor of a field or variant whose name starts with `_`.
                let is_foreign_private = FullName::parse(label).is_some_and(|name| {
                    let accessor_of_private_field =
                        ["@_", "set__", "mod__", "act__", "as__", "is__"]
                            .iter()
                            .any(|prefix| name.name.starts_with(prefix));
                    (name.is_private() || accessor_of_private_field) && name.module() != "Main"
                });
                if is_foreign_private {
                    return match sort {
                        Some(s) if s.starts_with("~~") => None,
                        _ => Some(format!(
                            "private `{}` of another module should have a `~~`-prefixed \
                             sortText, got {:?}",
                            label, sort
                        )),
                    };
                }
                match (is_deprecated, sort) {
                    (false, Some(s)) => Some(format!(
                        "live `{}` should have no sortText, got {:?}",
                        label, s
                    )),
                    (true, None) => Some(format!(
                        "deprecated `{}` should have a `~`-prefixed sortText, got none",
                        label
                    )),
                    (true, Some(s)) if !s.starts_with('~') => Some(format!(
                        "deprecated `{}` sortText must start with `~`, got {:?}",
                        label, s
                    )),
                    _ => None,
                }
            })
            .collect();
        assert!(
            mismatched.is_empty(),
            "non-dot completion sortText shape mismatch: {:#?}",
            mismatched,
        );

        ctx.shutdown();
    }

    /// Deprecated symbols must rank lower than non-deprecated ones in
    /// non-dot context. Live items keep `sortText = None` (the LSP
    /// client falls back to `label`); deprecated items get a sortText
    /// prefixed with `~` (0x7E), which is greater than every character
    /// that can appear in a Fix identifier or `::` separator, so a
    /// deprecated item's sort key always sorts after a live item's
    /// label.
    #[test]
    fn test_completion_deprecated_ranks_lower_in_non_dot_context() {
        let mut ctx = LspCompletionCtx::setup("completion_deprecated", &["main.fix"]);

        // Position is irrelevant for "list everything"; line 0, col 0
        // is a non-dot context, so live items must have no sortText
        // and the deprecated one must have a `~`-prefixed sortText.
        let items = ctx.complete("main.fix", 0, 0);

        let new_sort = find_sort_text(&items, "Main::Hoge::new_func");
        assert_eq!(
            new_sort, None,
            "non-deprecated `Main::Hoge::new_func` should have no \
             sortText in non-dot context; got {:?}",
            new_sort,
        );

        let old_sort = find_sort_text(&items, "Main::Hoge::old_func")
            .expect("deprecated `Main::Hoge::old_func` should have a sortText");
        assert!(
            old_sort.starts_with('~'),
            "deprecated `Main::Hoge::old_func` sortText should start \
             with `~` so it ranks below every live item; got {:?}",
            old_sort,
        );

        // Effective sort-key comparison: live falls back to label.
        // `~Main::Hoge::old_func` > `Main::Hoge::new_func` because
        // '~' > 'M' lexicographically.
        let new_key = "Main::Hoge::new_func".to_string();
        assert!(
            new_key < old_sort,
            "live new_func effective sort key {:?} must be less than \
             deprecated old_func sortText {:?}",
            new_key,
            old_sort,
        );

        ctx.shutdown();
    }

    /// Within the dot-completion tier system, a deprecated candidate
    /// must rank below a live candidate that shares its (tier,
    /// ns_match) bucket. The fixture defines two functions with the
    /// same receiver type (`I64 -> I64`) at the same namespace level,
    /// one of which is `DEPRECATED`. At `42.<cursor>` both land in
    /// Tier 0 sub-tier `c` (Unrelated to `Std::I64`); the encoding
    /// adds a third sub-position for deprecation (`0` for live, `1`
    /// for deprecated), so the live one's sortText sorts strictly
    /// before the deprecated one's.
    #[test]
    fn test_completion_dot_sort_deprecated_ranks_below_live_at_same_tier() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-sort-deprecated", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: live_func : I64 -> I64;
        //   3: live_func = |x| x + 1;
        //   4: (blank)
        //   5: old_func : I64 -> I64;
        //   6: old_func = |x| x + 1;
        //   7: DEPRECATED[old_func, "Use `live_func` instead."];
        //   8: (blank)
        //   9: main : IO () = (
        //  10:     42.
        //  11:     pure()
        //  12: );
        //
        // Column 7 = byte just after `.` on `    42.`. The dot-context
        // elaborate can take longer than the five seconds `complete` waits on
        // a cold cache, so the wait here is given longer.
        let items = ctx.complete_with_timeout("main.fix", 10, 7, Duration::from_secs(60));

        let sort_live = find_sort_text(&items, "Main::live_func")
            .expect("Main::live_func should be a completion candidate");
        let sort_old = find_sort_text(&items, "Main::old_func")
            .expect("Main::old_func should be a completion candidate");

        // Both should land at Tier 0 (I64 receiver matches both).
        assert!(
            sort_live.starts_with('0'),
            "Main::live_func should be Tier 0 for an I64 receiver; got {:?}",
            sort_live,
        );
        assert!(
            sort_old.starts_with('0'),
            "Main::old_func should be Tier 0 for an I64 receiver (deprecation \
             is a sub-tier, not a tier penalty); got {:?}",
            sort_old,
        );

        // Live ranks above deprecated within the same (tier, ns_match).
        assert!(
            sort_live < sort_old,
            "live `Main::live_func` sortText ({:?}) must be less than \
             deprecated `Main::old_func` sortText ({:?})",
            sort_live,
            sort_old,
        );

        ctx.shutdown();
    }

    /// While the cursor is inside a comment (`//` line comment or
    /// `/* */` block comment) the server must return *no* completion
    /// candidates — the user is writing prose, not code. A position in
    /// ordinary code on the same fixture must still return candidates,
    /// proving the suppression is scoped to comments and didn't disable
    /// completion outright.
    #[test]
    fn test_completion_suppressed_inside_comments() {
        let mut ctx = LspCompletionCtx::setup("completion-in-comment", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: myfunc : I64 -> I64 = |x| x + 1;
        //   3: (blank)
        //   4: // myfunc comment line
        //   5: main : IO () = (
        //   6:     let _ = myfunc /* block myfunc */ ;
        //   7:     pure()
        //   8: );

        // Inside the `//` line comment (col 10 is within the word
        // "comment" after `// myfunc `).
        let in_line_comment = ctx.complete("main.fix", 4, 10);
        assert!(
            in_line_comment.is_empty(),
            "completion inside a `//` line comment must be empty; got {:?}",
            in_line_comment
                .iter()
                .filter_map(|it| it.get("label").and_then(|l| l.as_str()))
                .collect::<Vec<_>>(),
        );

        // Inside the `/* */` block comment (col 30 is within the word
        // "myfunc" sitting inside the block comment).
        let in_block_comment = ctx.complete("main.fix", 6, 30);
        assert!(
            in_block_comment.is_empty(),
            "completion inside a `/* */` block comment must be empty; got {:?}",
            in_block_comment
                .iter()
                .filter_map(|it| it.get("label").and_then(|l| l.as_str()))
                .collect::<Vec<_>>(),
        );

        // Ordinary code on the same line: cursor right after the
        // `myfunc` identifier (col 18, just before the space preceding
        // the block comment). Suppression must not reach here.
        let in_code = ctx.complete("main.fix", 6, 18);
        let labels: Vec<String> = in_code
            .iter()
            .filter_map(|it| it.get("label").and_then(|l| l.as_str()).map(String::from))
            .collect();
        assert!(
            labels.iter().any(|l| l == "Main::myfunc"),
            "completion in ordinary code must still return candidates \
             (expected `Main::myfunc`); got {:?}",
            labels,
        );

        ctx.shutdown();
    }

    /// A dot at the end of a *top-level value's* body
    /// (`foo : I64 = "Foo".`) extracts the receiver type (`String`) so
    /// String methods rank in Tier 0.
    ///
    /// The hazard: the repair pre-pass scans forward from the dot, and
    /// the next non-whitespace token is the following top-level
    /// declaration (`main`) across a blank line. The scan must not rewrite
    /// `main` into the hole — doing so destroys the `main` declaration, the
    /// file no longer elaborates, no receiver type is found, and completion
    /// falls back to an untiered (alphabetical) list with String methods
    /// buried below unrelated ones. The hole must instead anchor right
    /// after the dot.
    #[test]
    fn test_completion_dot_at_end_of_top_level_value_body() {
        let mut ctx = LspCompletionCtx::setup("completion-dot-toplevel-value", &["main.fix"]);

        // main.fix layout (0-indexed):
        //   0: module Main;
        //   1: (blank)
        //   2: foo : I64 = "Foo".   <- dot at end; cursor at col 18
        //   3: (blank)
        //   4: main : IO () = (
        //   5:     pure()
        //   6: );
        let items = ctx.complete_with_timeout("main.fix", 2, 18, Duration::from_secs(60));

        // The receiver is a `String`, so the dot-context ranker must have
        // run: at least one `Std::String::*` candidate must land in
        // Tier 0 (a `0`-prefixed sortText).
        let best_string_sort = items
            .iter()
            .filter(|it| {
                it.get("label")
                    .and_then(|l| l.as_str())
                    .map_or(false, |l| l.starts_with("Std::String::"))
            })
            .filter_map(|it| it.get("sortText").and_then(|v| v.as_str()))
            .min();
        let best = best_string_sort.unwrap_or_else(|| {
            panic!(
                "expected at least one `Std::String::*` candidate carrying a \
                 dot-context sortText (receiver should be String); got {} items",
                items.len()
            )
        });
        assert!(
            best.starts_with('0'),
            "a `Std::String::*` method should rank in Tier 0 for a String \
             receiver; best sortText was {:?}",
            best,
        );

        ctx.shutdown();
    }

    /// The receiver of a dot completion is found on a line whose earlier text is multi-byte, where
    /// the protocol's UTF-16 column and the buffer's byte offset differ.
    #[test]
    fn test_completion_dot_sort_after_multibyte_text_on_the_line() {
        let (_temp_dir, project_dir) = setup_test_env("completion-dot-sort-array");
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        let abs_path = project_dir.join("main.fix");
        let with_multibyte = fs::read_to_string(&abs_path)
            .expect("read main.fix")
            .replace(
                "    let _ = arr.",
                "    let _ = /* \u{65e5}\u{672c}\u{8a9e} */ arr.",
            );
        let uri = client.file_uri(Path::new("main.fix"));
        client
            .send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": 2 },
                    "contentChanges": [ { "text": with_multibyte } ]
                }),
            )
            .expect("send didChange");

        // The cursor sits right after the dot, whose UTF-16 column is six less than its byte
        // offset in the line.
        let line = with_multibyte
            .lines()
            .position(|l| l.trim_end().ends_with("arr."))
            .expect("find the receiver line") as u32;
        let col = with_multibyte
            .lines()
            .nth(line as usize)
            .unwrap()
            .chars()
            .count() as u32;
        let id = client
            .send_request(
                "textDocument/completion",
                json!({
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": col }
                }),
            )
            .expect("send completion");
        let items = wait_for_completion_items(&mut client, id, Duration::from_secs(60))
            .expect("completion did not respond within 60s");

        let sort_push_back = find_sort_text(&items, "Std::Array::push_back")
            .expect("`Std::Array::push_back` is expected among the candidates");
        assert!(
            sort_push_back.starts_with("0a"),
            "`Std::Array::push_back` is expected in tier 0, sub-tier `a`, for an `Array I64` receiver, but its sort key is {:?}",
            sort_push_back
        );

        let _ = client.shutdown();
    }

    /// After a namespace whose name starts with `_` and a capital letter, the candidates are the
    /// members of that namespace: `Lib::_Ns::helper` is offered and `Lib::outside` is not.
    #[test]
    fn test_completion_in_namespace_named_with_an_underscore() {
        let mut ctx = LspCompletionCtx::setup("underscore_names", &["lib.fix", "main.fix"]);

        // main.fix line 7 is `    let n = _Ns::helper;`; the cursor stands after `_Ns::`.
        let items = ctx.complete("main.fix", 7, 17);
        let labels: Vec<&str> = items
            .iter()
            .filter_map(|it| it.get("label").and_then(|l| l.as_str()))
            .collect();
        assert!(
            labels.contains(&"Lib::_Ns::helper"),
            "Lib::_Ns::helper should be offered; got {:?}",
            labels
        );
        assert!(
            !labels.contains(&"Lib::outside"),
            "Lib::outside lies outside `_Ns` and should not be offered; got {:?}",
            labels
        );

        ctx.shutdown();
    }

    /// The private items of a dependency rank below every other candidate, by a `~~`-prefixed
    /// sortText: `Lib::_Ns::helper` and the type `Lib::_Foo`. A public item of the dependency,
    /// `Lib::outside`, and a private item of the project, `Main::_local`, keep the client's default
    /// ordering.
    #[test]
    fn test_completion_ranks_private_items_of_dependencies_last() {
        let mut ctx = LspCompletionCtx::setup("underscore_names_dependency", &["main.fix"]);

        // main.fix line 3 (0-indexed) is a blank line, a non-dot context.
        let items = ctx.complete("main.fix", 3, 0);
        for label in ["Lib::_Ns::helper", "Lib::_Foo"] {
            let sort = find_sort_text(&items, label);
            assert!(
                sort.as_deref().is_some_and(|s| s.starts_with("~~")),
                "`{}` should have a `~~`-prefixed sortText; got {:?}",
                label,
                sort
            );
        }
        for label in ["Lib::outside", "Main::_local"] {
            assert!(
                items
                    .iter()
                    .any(|it| it.get("label").and_then(|l| l.as_str()) == Some(label)),
                "`{}` should be offered",
                label
            );
            let sort = find_sort_text(&items, label);
            assert_eq!(sort, None, "`{}` should have no sortText", label);
        }

        ctx.shutdown();
    }

    /// Inside an import statement, the private items and namespaces of a dependency rank below its
    /// public items: `_Foo`, `_Ns` and `__x` get a `~~`-prefixed sortText, and `outside` gets none.
    #[test]
    fn test_import_completion_ranks_private_items_of_dependencies_last() {
        let mut ctx = LspCompletionCtx::setup("underscore_names_dependency", &["main.fix"]);

        // main.fix line 2 (0-indexed) is `import Lib::{_Foo, _Ns::helper, outside, __x};`; the
        // cursor stands after `{`.
        let items = ctx.complete("main.fix", 2, 13);
        for label in ["_Foo", "_Ns", "__x"] {
            let sort = find_sort_text(&items, label);
            assert!(
                sort.as_deref().is_some_and(|s| s.starts_with("~~")),
                "`{}` should have a `~~`-prefixed sortText; got {:?}",
                label,
                sort
            );
        }
        assert_eq!(find_sort_text(&items, "outside"), None);

        ctx.shutdown();
    }

    /// In a dot context, a private item of a dependency ranks below every other candidate, the
    /// ones of the same tier included: `Lib::_bump` takes an `I64` as `Lib::bump` does, and its
    /// sortText is greater than the sort key of every other item.
    #[test]
    fn test_dot_completion_ranks_private_items_of_dependencies_last() {
        let mut ctx =
            LspCompletionCtx::setup("underscore_names_ranking", &["local.fix", "main.fix"]);

        // main.fix line 7 (0-indexed) is `    let n = 42.bump;`; the cursor stands after `.`.
        let items = ctx.complete_with_timeout("main.fix", 7, 15, Duration::from_secs(60));
        let private_sort = find_sort_text(&items, "Lib::_bump")
            .expect("Lib::_bump should be a completion candidate");
        assert!(
            private_sort.starts_with("~~"),
            "Lib::_bump should have a `~~`-prefixed sortText; got {:?}",
            private_sort
        );
        for item in &items {
            let label = item.get("label").and_then(|l| l.as_str()).unwrap();
            let key = item
                .get("sortText")
                .and_then(|s| s.as_str())
                .unwrap_or(label);
            // The other private items of dependencies and `Std` rank last as `Lib::_bump` does.
            if key.starts_with("~~") {
                continue;
            }
            assert!(
                key < private_sort.as_str(),
                "`{}` (sort key {:?}) should rank above Lib::_bump ({:?})",
                label,
                key,
                private_sort
            );
        }

        ctx.shutdown();
    }

    /// At the module position of an import statement, a dependency's module with a part starting
    /// with `_`, `Lib._Impl`, ranks last by a `~~`-prefixed sortText, while the dependency's
    /// public module `Lib` and the project's own module `Main._Local` keep the client's default
    /// ordering.
    #[test]
    fn test_import_completion_ranks_private_modules_of_dependencies_last() {
        let mut ctx =
            LspCompletionCtx::setup("underscore_names_ranking", &["local.fix", "main.fix"]);

        // main.fix line 2 (0-indexed) is `import Lib._Impl;`; the cursor stands after `import `.
        let items = ctx.complete("main.fix", 2, 7);
        let sort = find_sort_text(&items, "Lib._Impl");
        assert!(
            sort.as_deref().is_some_and(|s| s.starts_with("~~")),
            "`Lib._Impl` should have a `~~`-prefixed sortText; got {:?}",
            sort
        );
        for label in ["Lib", "Main._Local"] {
            assert!(
                items
                    .iter()
                    .any(|it| it.get("label").and_then(|l| l.as_str()) == Some(label)),
                "`{}` should be offered",
                label
            );
            assert_eq!(
                find_sort_text(&items, label),
                None,
                "`{}` should have no sortText",
                label
            );
        }

        ctx.shutdown();
    }

    /// A dot completion answered while no diagnostics pass has produced a program — the saved
    /// `main.fix` imports a module that does not exist, so every pass fails — still tells the
    /// project's own private items from a dependency's: `Main::_local` gets no `~~`-prefixed
    /// sortText, while `Lib::_Ns::helper` gets one.
    #[test]
    fn test_dot_completion_without_a_diagnostics_result_ranks_own_private_items_as_own() {
        let (_temp_dir, project_dir) = setup_test_env("underscore_names_dependency");
        let path = project_dir.join("main.fix");
        let original = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            original.replace("module Main;\n", "module Main;\nimport Nowhere;\n"),
        )
        .unwrap();
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // The buffer drops the broken import and adds a dot completion site, unsaved.
        let live = format!(
            "{}\nprobe : IO () = (\n    let _ = 42.\n    pure()\n);\n",
            original
        );
        fs::write(&path, &live).unwrap();
        client.change_document(Path::new("main.fix")).unwrap();
        let line = live.lines().position(|l| l.ends_with("42.")).unwrap() as u32;
        let uri = client.file_uri(Path::new("main.fix"));
        let id = client
            .send_request(
                "textDocument/completion",
                json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": 15}}),
            )
            .unwrap();
        let items = wait_for_completion_items(&mut client, id, Duration::from_secs(60))
            .expect("completion should respond");

        let own = find_sort_text(&items, "Main::_local").expect("Main::_local should be offered");
        assert!(
            !own.starts_with("~~"),
            "Main::_local is the project's own; got {:?}",
            own
        );
        let foreign =
            find_sort_text(&items, "Lib::_Ns::helper").expect("Lib::_Ns::helper should be offered");
        assert!(
            foreign.starts_with("~~"),
            "Lib::_Ns::helper is a dependency's; got {:?}",
            foreign
        );

        let _ = client.shutdown();
    }

    /// A completion outside a dot, asked while no diagnostics pass has produced a program — the
    /// saved `main.fix` imports a module that does not exist, so every pass fails — is answered
    /// with an empty list marked incomplete, so that the client asks again as the user types on.
    /// Once a pass produces a program, the same request is answered with the candidates.
    #[test]
    fn test_completion_without_a_program_is_marked_incomplete() {
        let (_temp_dir, project_dir) = setup_test_env("completion");
        let path = project_dir.join("main.fix");
        let original = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            original.replace("module Main;\n", "module Main;\nimport Nowhere;\n"),
        )
        .unwrap();
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Line 2 (0-indexed) is the blank line after the broken import, a non-dot context.
        let uri = client.file_uri(Path::new("main.fix"));
        let request = json!({"textDocument": {"uri": uri}, "position": {"line": 2, "character": 0}});
        let id = client
            .send_request("textDocument/completion", request.clone())
            .unwrap();
        let response = client
            .wait_for_response(id, Duration::from_secs(60))
            .expect("completion should respond");
        assert_eq!(
            response.get("result"),
            Some(&json!({"isIncomplete": true, "items": []})),
            "a completion with no program to collect candidates from should be an empty list marked incomplete"
        );

        fs::write(&path, &original).unwrap();
        client.change_document(Path::new("main.fix")).unwrap();
        client.save_and_wait_for_a_pass(Path::new("main.fix"));
        let id = client
            .send_request("textDocument/completion", request)
            .unwrap();
        let items = wait_for_completion_items(&mut client, id, Duration::from_secs(60))
            .expect("completion should respond");
        assert!(
            items
                .iter()
                .any(|item| item.get("label") == Some(&json!("Lib::my_func"))),
            "once a program is built, the candidates should be offered; got {:?}",
            items
        );

        let _ = client.shutdown();
    }


    /// A completion inside an `import` statement, asked while no diagnostics pass has produced a
    /// program — the saved `main.fix` imports a module that does not exist, so every pass fails —
    /// is answered with an empty list marked incomplete, so that the client asks again as the user
    /// types on.
    #[test]
    fn test_import_completion_without_a_program_is_marked_incomplete() {
        let (_temp_dir, project_dir) = setup_test_env("completion");
        let path = project_dir.join("main.fix");
        let original = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            original.replace("module Main;\n", "module Main;\nimport Nowhere;\n"),
        )
        .unwrap();
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Line 3 (0-indexed) is `import Lib;`; the cursor sits after `import `.
        let uri = client.file_uri(Path::new("main.fix"));
        let id = client
            .send_request(
                "textDocument/completion",
                json!({"textDocument": {"uri": uri}, "position": {"line": 3, "character": 7}}),
            )
            .unwrap();
        let response = client
            .wait_for_response(id, Duration::from_secs(60))
            .expect("completion should respond");
        assert_eq!(
            response.get("result"),
            Some(&json!({"isIncomplete": true, "items": []})),
            "an import completion with no program to collect candidates from should be an empty \
             list marked incomplete"
        );

        let _ = client.shutdown();
    }
    /// The accessors the compiler defines for a private field or variant of a dependency's type
    /// rank below every other candidate, as the private items of the dependency do: `@_x`,
    /// `set__x`, `mod__x` and `act__x` of `Lib::Pub`, and `as__v`, `is__v` and `mod__v` of
    /// `Lib::PubU`, get a `~~`-prefixed sortText, and `Lib::Pub::@y` of the public field `y` gets
    /// none.
    #[test]
    fn test_completion_ranks_accessors_of_private_fields_of_dependencies_last() {
        let mut ctx = LspCompletionCtx::setup("underscore_names_dependency", &["main.fix"]);

        // main.fix line 3 (0-indexed) is a blank line, a non-dot context.
        let items = ctx.complete("main.fix", 3, 0);
        for label in [
            "Lib::Pub::@_x",
            "Lib::Pub::set__x",
            "Lib::Pub::mod__x",
            "Lib::Pub::act__x",
            "Lib::PubU::as__v",
            "Lib::PubU::is__v",
            "Lib::PubU::mod__v",
        ] {
            let sort = find_sort_text(&items, label);
            assert!(
                sort.as_deref().is_some_and(|s| s.starts_with("~~")),
                "`{}` should have a `~~`-prefixed sortText; got {:?}",
                label,
                sort
            );
        }
        assert_eq!(find_sort_text(&items, "Lib::Pub::@y"), None);

        ctx.shutdown();
    }

    /// The detail of the completion item of a global value is its signature as it was written, with
    /// its type aliases.
    #[test]
    fn test_completion_detail_keeps_the_type_aliases_of_the_signature() {
        let mut ctx = LspCompletionCtx::setup("signature_with_alias", &["main.fix"]);

        let items = ctx.complete("main.fix", 20, 16);
        for (name, signature) in [
            (
                "relabel",
                "[a : Std::ToString] (a -> b) -> Main::Named a -> Main::Named b",
            ),
            ("label", "[a : Main::Labeled] Main::Named a -> Std::String"),
        ] {
            let details: Vec<_> = items
                .iter()
                .filter(|item| {
                    item["label"].as_str() == Some(name)
                        || item["filterText"].as_str() == Some(name)
                })
                .map(|item| item["detail"].as_str())
                .collect();
            assert!(
                details.contains(&Some(signature)),
                "the item of `{}` should carry `{}`. Got: {:?}",
                name,
                signature,
                details
            );
        }

        ctx.shutdown();
    }
}
