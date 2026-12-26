/// Tests of the sources the compiler saves in `.fixlang/tmp/src`.
#[cfg(all(test, unix))]
mod integration_tests {
    use crate::constants::TEMPORARY_SRC_PATH;
    use crate::tests::test_util::{assert_succeeded, run_fix};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use tempfile::TempDir;

    /// Verifies that a project whose sources are all saved builds again with `.fixlang/tmp/src`
    /// read-only, as one built by another user or mounted read-only has it.
    #[test]
    fn a_build_with_every_source_saved_writes_no_temporary_source() {
        let root = TempDir::new().expect("Failed to create temp directory");
        let proj = root.path();
        fs::write(
            proj.join("main.fix"),
            "module Main;\n\nmain : IO ();\nmain = println(\"hello\");\n",
        )
        .unwrap();
        assert_succeeded(&run_fix(proj, &["run", "-f", "main.fix"]), "the first run");

        let saved_dir = proj.join(TEMPORARY_SRC_PATH);
        fs::set_permissions(&saved_dir, Permissions::from_mode(0o555)).unwrap();
        let output = run_fix(proj, &["run", "-f", "main.fix"]);
        fs::set_permissions(&saved_dir, Permissions::from_mode(0o755)).unwrap();

        assert_succeeded(&output, "the run with the saved sources read-only");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "hello\n");
    }
}
