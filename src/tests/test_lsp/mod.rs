//! LSP integration tests.
//!
//! The tests in this file cover the lock file the language server writes for the project it is
//! serving, and the report the editor is shown when that project's dependencies cannot be
//! resolved.

pub mod bench_completion;
pub mod case_project;
pub mod completion_harness;
pub mod lsp_client;
pub mod test_code_action;
pub mod test_completion;
pub mod test_diagnostics;
pub mod test_goto_definition;
pub mod test_hover;
pub mod test_import_completion;
pub mod test_import_edit;
pub mod test_polling;
pub mod test_queued_requests;
pub mod test_references;
pub mod test_rename;
pub mod test_request_handling;
pub mod test_semantic_tokens;
pub mod test_shutdown;
pub mod test_stdin_eof;
pub mod test_workspace_symbol;
pub mod text_edit;

#[cfg(test)]
mod tests {
    use super::case_project::setup_test_env;
    use super::lsp_client::LspClient;
    use crate::constants::LOCK_FILE_LSP_PATH;
    use crate::tests::test_util::{
        fix_command, fix_command_in_home, registry_listing, write_home_with_registry,
    };
    use std::{fs, path::Path, time::Duration};
    use tempfile::TempDir;

    /// A home directory whose configuration file names a registry of its own, which lists the
    /// project `character`.
    fn home_with_character_registry() -> TempDir {
        let home = TempDir::new().expect("Failed to create temp directory");
        let registry = home.path().join("registry.toml");
        let git = "https://github.com/tttmmmyyyy/fixlang-character.git";
        fs::write(&registry, registry_listing("character", git))
            .expect("Failed to write the registry file");
        write_home_with_registry(home.path(), &registry.to_string_lossy());
        home
    }

    /// The LSP server automatically generates a lock file containing the
    /// project's dependencies, and diagnostics clear once a missing
    /// dependency is added.
    #[test]
    fn test_lsp_auto_lockfile_generation() {
        let (_temp_dir, project_dir) = setup_test_env("project_with_deps");

        // Clean up before test
        let _ = fix_command()
            .arg("clean")
            .current_dir(&project_dir)
            .output();

        // Start LSP client
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");

        // Initialize LSP
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");

        // Open main.fix (which imports Character only)
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");

        // Send didSave to trigger diagnostics
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Verify that main.fix has the specific error message
        let main_diagnostics = client.get_diagnostics(Path::new("main.fix"));
        let main_has_character_error = main_diagnostics.iter().any(|diag| {
            if let Some(message) = diag.get("message").and_then(|m| m.as_str()) {
                message.contains("Cannot find module") && message.contains("Character")
            } else {
                false
            }
        });

        assert!(
            main_has_character_error,
            "main.fix should have 'Cannot find module Character' error, but found: {:?}",
            main_diagnostics
        );

        // Add normal dependency
        let home = home_with_character_registry();
        let output = fix_command_in_home(home.path())
            .arg("deps")
            .arg("add")
            .arg("character")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to add character dependency");

        assert!(
            output.status.success(),
            "Failed to add character dependency: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Send didSave to trigger diagnostics and LSP lock file generation
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Check if LSP lock file was generated
        let lsp_lock_file = project_dir.join(LOCK_FILE_LSP_PATH);
        assert!(
            lsp_lock_file.exists(),
            "LSP lock file should be created at {:?}",
            lsp_lock_file
        );

        // Verify lock file contains the dependency
        let content = fs::read_to_string(&lsp_lock_file).expect("Failed to read LSP lock file");
        assert!(
            content.contains("character"),
            "LSP lock file should include dependency (character)"
        );

        // Verify that all diagnostic errors have been resolved
        client
            .verify_no_diagnostics()
            .expect("All diagnostic errors should be resolved after adding dependencies");

        // Shutdown
        client.shutdown().expect("Failed to shutdown LSP");

        // Check for reader thread errors
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// The LSP server automatically generates a lock file covering
    /// test-dependencies when test.fix imports an external library added
    /// with `fix deps add --test`.
    #[test]
    fn test_lsp_auto_lockfile_generation_for_test_deps() {
        let (_temp_dir, project_dir) = setup_test_env("project_with_test_deps");

        // Clean up before test
        let _ = fix_command()
            .arg("clean")
            .current_dir(&project_dir)
            .output();

        // Start LSP client
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");

        // Initialize LSP
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");

        // Open test.fix (which imports Character but has no test_dependencies)
        client
            .open_document(Path::new("test.fix"))
            .expect("Failed to open test.fix");

        // Send didSave to trigger diagnostics
        client.save_and_wait_for_a_pass(Path::new("test.fix"));

        // Verify that test.fix has the specific error message about missing Character module
        let test_diagnostics = client.get_diagnostics(Path::new("test.fix"));
        let has_character_error = test_diagnostics.iter().any(|diag| {
            if let Some(message) = diag.get("message").and_then(|m| m.as_str()) {
                message.contains("Cannot find module") && message.contains("Character")
            } else {
                false
            }
        });

        assert!(
            has_character_error,
            "test.fix should have 'Cannot find module Character' error, but found: {:?}",
            test_diagnostics
        );

        // Add character as a test dependency
        let home = home_with_character_registry();
        let output = fix_command_in_home(home.path())
            .arg("deps")
            .arg("add")
            .arg("--test")
            .arg("character")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to add character test dependency");

        assert!(
            output.status.success(),
            "Failed to add character test dependency: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        // Send didSave to trigger diagnostics and LSP lock file generation
        client.save_and_wait_for_a_pass(Path::new("test.fix"));

        // Check if LSP lock file was generated
        let lsp_lock_file = project_dir.join(LOCK_FILE_LSP_PATH);
        assert!(
            lsp_lock_file.exists(),
            "LSP lock file should be created at {:?}",
            lsp_lock_file
        );

        // Verify lock file contains the test dependency
        let content = fs::read_to_string(&lsp_lock_file).expect("Failed to read LSP lock file");
        assert!(
            content.contains("character"),
            "LSP lock file should include test dependency (character)"
        );

        // Verify that all diagnostic errors have been resolved
        client
            .verify_no_diagnostics()
            .expect("All diagnostic errors should be resolved after adding test dependencies");

        // Shutdown
        client.shutdown().expect("Failed to shutdown LSP");

        // Check for reader thread errors
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }

    /// The LSP server shows diagnostic errors, anchored to fixproj.toml,
    /// when dependency resolution fails.
    #[test]
    fn test_lsp_dependency_resolution_failure() {
        let (_temp_dir, project_dir) = setup_test_env("project_with_invalid_dep");

        // Clean up before test
        let _ = fix_command()
            .arg("clean")
            .current_dir(&project_dir)
            .output();

        // Start LSP client
        let mut client = LspClient::new(&project_dir).expect("Failed to start LSP");

        // Initialize LSP
        client
            .initialize(&project_dir, Duration::from_secs(5))
            .expect("Failed to initialize LSP");

        // Open main.fix
        client
            .open_document(Path::new("main.fix"))
            .expect("Failed to open main.fix");

        // Send didSave to trigger diagnostics and dependency resolution
        client.save_and_wait_for_a_pass(Path::new("main.fix"));

        // Get all diagnostics (dependency resolution errors may not be tied to main.fix)
        let all_diagnostics = client.get_all_diagnostics();

        // Verify that diagnostic errors are present somewhere
        // When dependency resolution fails, the error should be visible to the user
        let total_diagnostics: usize = all_diagnostics.values().map(|v| v.len()).sum();
        assert!(
            total_diagnostics > 0,
            "Should have diagnostic errors when dependency resolution fails"
        );

        // Collect all diagnostic messages from all files
        let all_messages: Vec<String> = all_diagnostics
            .values()
            .flat_map(|diagnostics| {
                diagnostics.iter().filter_map(|diag| {
                    diag.get("message")
                        .and_then(|m| m.as_str())
                        .map(String::from)
                })
            })
            .collect();

        // Verify the error message contains "Failed to clone the repository"
        let has_clone_error = all_messages
            .iter()
            .any(|message| message.contains("Failed to clone the repository"));

        assert!(
            has_clone_error,
            "Should have 'Failed to clone the repository' error. Found messages: {:?}",
            all_messages
        );

        // The dependency-resolution failure has no source span. Such errors
        // must be anchored to `fixproj.toml` so editors display them; if they
        // were published against the project directory's URI instead, editors
        // would silently drop them (the diagnostic would appear empty).
        let clone_error_on_project_file = all_diagnostics.iter().any(|(path, diagnostics)| {
            path.file_name().and_then(|n| n.to_str()) == Some("fixproj.toml")
                && diagnostics.iter().any(|diag| {
                    diag.get("message")
                        .and_then(|m| m.as_str())
                        .map_or(false, |m| m.contains("Failed to clone the repository"))
                })
        });
        assert!(
            clone_error_on_project_file,
            "A location-less error must be anchored to fixproj.toml. Diagnostics: {:?}",
            all_diagnostics
        );

        // Verify that at least one diagnostic has Error severity, so that the user sees the
        // failure as an error.
        let has_error_severity = all_diagnostics.values().flatten().any(|diag| {
            if let Some(severity) = diag.get("severity").and_then(|s| s.as_u64()) {
                severity == 1 // 1 = Error in LSP protocol
            } else {
                false
            }
        });

        assert!(
            has_error_severity,
            "Dependency resolution failure should be shown as an error (not just warning). Diagnostics: {:?}",
            all_diagnostics
        );

        // Shutdown
        client.shutdown().expect("Failed to shutdown LSP");

        // Check for reader thread errors
        client
            .verify_no_protocol_error()
            .expect("Reader thread should not have errors");
    }
}
