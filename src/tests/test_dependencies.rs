/// Tests that run the `fix` command over the Fix projects kept in
/// `src/tests/test_dependencies/cases`.
#[cfg(test)]
mod integration_tests {
    use crate::constants::{FIX_CONFIG_FILE_NAME, LOCK_FILE_PATH, LOCK_FILE_TEST_PATH};
    use crate::tests::test_util::{
        assert_succeeded, copy_dir_recursive, fix_command, fix_command_in_home, registry_listing,
        run_fix, run_git, write_home_with_registry,
    };
    use std::{
        fs,
        io::{Read, Write},
        net::{TcpListener, TcpStream},
        path::{Path, PathBuf},
        process::{Command, Output},
        sync::{Arc, Mutex},
        thread,
    };
    use tempfile::TempDir;

    /// The directory holding the test-case projects in the repository. A test copies it out and
    /// runs in the copy, so what it holds stays as it is.
    fn get_test_cases_dir() -> PathBuf {
        let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("src/tests/test_dependencies/cases");
        path
    }

    /// Copy the test cases into a temporary directory and return it beside the directory of the
    /// project at `project_path` within it. The whole set is copied every time, so that a project
    /// reaches the ones it depends on by the relative paths its project file writes.
    fn setup_case_env(project_path: &str) -> (TempDir, PathBuf) {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let test_cases_dst = temp_dir.path().to_path_buf();
        copy_dir_recursive(&get_test_cases_dir(), &test_cases_dst)
            .expect("Failed to copy test cases");
        let project_dir = test_cases_dst.join(project_path);
        (temp_dir, project_dir)
    }

    /// The `fix <subcommand>` run of the project at `project_path`, in a temporary copy of the test
    /// cases. The temporary directory is returned so that it outlives the output.
    fn run_case(project_path: &str, subcommand: &str) -> (TempDir, Output) {
        let (temp_dir, project_dir) = setup_case_env(project_path);
        cleanup_test_project(&project_dir);
        let output = fix_command()
            .arg(subcommand)
            .current_dir(&project_dir)
            .output()
            .unwrap_or_else(|err| panic!("Failed to execute fix {}: {}", subcommand, err));
        assert!(
            output.status.success(),
            "fix {} failed:\nstdout: {}\nstderr: {}",
            subcommand,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        (temp_dir, output)
    }

    /// The build of the project at `project_path`, run in a temporary copy of the test cases.
    fn build_case(project_path: &str) -> (TempDir, Output) {
        run_case(project_path, "build")
    }

    /// Removes the lock files and the build artifacts of the project at `project_dir`, so that the
    /// run that follows starts from a project that has never been built.
    fn cleanup_test_project(project_dir: &PathBuf) {
        let _ = fs::remove_file(project_dir.join(LOCK_FILE_PATH));
        let _ = fs::remove_file(project_dir.join(LOCK_FILE_TEST_PATH));
        let _ = fix_command().arg("clean").current_dir(project_dir).output();
    }

    /// A build writes `fixdeps.lock` alone, and locks the ordinary dependencies alone: the test
    /// dependencies of the project and the test dependencies of the projects it depends on both
    /// stay out of the lock file.
    #[test]
    fn test_dependencies_build_mode() {
        let (_temp_dir, project_dir) = setup_case_env("dependencies_for_test/main_project");
        cleanup_test_project(&project_dir);

        // Run `fix build` in the test project directory
        let output = fix_command()
            .arg("build")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix build");

        // Check that the command succeeded
        if !output.status.success() {
            eprintln!("fix build failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&output.stderr));
            panic!("fix build command failed");
        }

        // Verify fixdeps.lock exists
        let lock_file_path = project_dir.join(LOCK_FILE_PATH);
        assert!(
            lock_file_path.exists(),
            "fixdeps.lock should be created in build mode"
        );

        // Verify fixdeps.test.lock does NOT exist
        let test_lock_file_path = project_dir.join(LOCK_FILE_TEST_PATH);
        assert!(
            !test_lock_file_path.exists(),
            "fixdeps.test.lock should NOT be created in build mode"
        );

        // Read and verify lock file contents
        let lock_content = fs::read_to_string(&lock_file_path).expect("Failed to read lock file");

        // Check that normal-dep is included
        assert!(
            lock_content.contains("normal-dep"),
            "Lock file should contain normal-dep"
        );

        // Check that test-dep is NOT included (neither as main project's test dependency
        // nor as normal-dep's test dependency)
        assert!(
            !lock_content.contains("test-dep"),
            "Lock file should NOT contain test-dep in build mode (test dependencies of dependencies should also be excluded)"
        );
    }

    /// `fix test` writes `fixdeps.test.lock` on its own when the project has none, and the test it
    /// then runs reaches the test dependencies that lock file names. `test-dep` is locked because
    /// the main project declares it as a test dependency; the test dependencies of `normal-dep`
    /// stay out.
    #[test]
    fn test_dependencies_test_mode() {
        let (_temp_dir, project_dir) = setup_case_env("dependencies_for_test/main_project");
        cleanup_test_project(&project_dir);

        // Run `fix test` directly (should auto-generate lock file and install dependencies)
        let output = fix_command()
            .arg("test")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix test");

        // Check that the command succeeded
        if !output.status.success() {
            eprintln!("fix test failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&output.stderr));
            panic!("fix test command failed");
        }

        // Verify fixdeps.test.lock was created
        let test_lock_file_path = project_dir.join(LOCK_FILE_TEST_PATH);
        assert!(
            test_lock_file_path.exists(),
            "fixdeps.test.lock should be created by `fix test`"
        );

        // Verify fixdeps.lock was NOT created
        let lock_file_path = project_dir.join(LOCK_FILE_PATH);
        assert!(
            !lock_file_path.exists(),
            "fixdeps.lock should NOT be created by `fix test`"
        );

        // Read and verify test lock file contents
        let test_lock_content =
            fs::read_to_string(&test_lock_file_path).expect("Failed to read test lock file");

        // Check that both dependencies are included in test lock file
        assert!(
            test_lock_content.contains("normal-dep"),
            "Test lock file should contain normal-dep"
        );
        assert!(
            test_lock_content.contains("test-dep"),
            "Test lock file should contain test-dep"
        );

        // Verify the test ran and passed
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("test Test::test ... ok"),
            "Test should run and pass\n{}",
            stderr
        );
    }

    /// Spelling the steps of a build out as `fix deps update`, `fix deps install` and `fix build`
    /// locks the ordinary dependencies alone: `fix deps update` without `--test` writes
    /// `fixdeps.lock` alone, and `test-dep` stays out of it.
    #[test]
    fn test_dependencies_build_workflow() {
        let (_temp_dir, project_dir) = setup_case_env("dependencies_for_test/main_project");
        cleanup_test_project(&project_dir);

        // Step 1: Update dependencies
        let update_output = fix_command()
            .args(&["deps", "update"])
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix deps update");

        if !update_output.status.success() {
            eprintln!("fix deps update failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&update_output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&update_output.stderr));
            panic!("fix deps update command failed");
        }

        // Verify fixdeps.lock was created
        let lock_file_path = project_dir.join(LOCK_FILE_PATH);
        assert!(
            lock_file_path.exists(),
            "fixdeps.lock should be created by `fix deps update`"
        );

        // Verify fixdeps.test.lock was NOT created
        let test_lock_file_path = project_dir.join(LOCK_FILE_TEST_PATH);
        assert!(
            !test_lock_file_path.exists(),
            "fixdeps.test.lock should NOT be created by `fix deps update` (without --test)"
        );

        // Step 2: Install dependencies
        let install_output = fix_command()
            .args(&["deps", "install"])
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix deps install");

        if !install_output.status.success() {
            eprintln!("fix deps install failed:");
            eprintln!(
                "stdout: {}",
                String::from_utf8_lossy(&install_output.stdout)
            );
            eprintln!(
                "stderr: {}",
                String::from_utf8_lossy(&install_output.stderr)
            );
            panic!("fix deps install command failed");
        }

        // Step 3: Build
        let build_output = fix_command()
            .arg("build")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix build");

        if !build_output.status.success() {
            eprintln!("fix build failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&build_output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&build_output.stderr));
            panic!("fix build command failed");
        }

        // Verify lock file contents
        let lock_content = fs::read_to_string(&lock_file_path).expect("Failed to read lock file");
        assert!(
            lock_content.contains("normal-dep"),
            "Lock file should contain normal-dep"
        );
        assert!(
            !lock_content.contains("test-dep"),
            "Lock file should NOT contain test-dep (neither as main project's test dependency nor as normal-dep's test dependency)"
        );
    }

    /// Spelling the steps of a test run out as `fix deps update --test`, `fix deps install --test`
    /// and `fix test` locks the ordinary and the test dependencies together: `--test` writes
    /// `fixdeps.test.lock` alone, and the test the run then executes passes.
    #[test]
    fn test_dependencies_test_workflow() {
        let (_temp_dir, project_dir) = setup_case_env("dependencies_for_test/main_project");
        cleanup_test_project(&project_dir);

        // Step 1: Update test dependencies
        let update_output = fix_command()
            .args(&["deps", "update", "--test"])
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix deps update --test");

        if !update_output.status.success() {
            eprintln!("fix deps update --test failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&update_output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&update_output.stderr));
            panic!("fix deps update --test command failed");
        }

        // Verify fixdeps.test.lock was created
        let test_lock_file_path = project_dir.join(LOCK_FILE_TEST_PATH);
        assert!(
            test_lock_file_path.exists(),
            "fixdeps.test.lock should be created by `fix deps update --test`"
        );

        // Verify fixdeps.lock was NOT created
        let lock_file_path = project_dir.join(LOCK_FILE_PATH);
        assert!(
            !lock_file_path.exists(),
            "fixdeps.lock should NOT be created by `fix deps update --test`"
        );

        // Step 2: Install test dependencies
        let install_output = fix_command()
            .args(&["deps", "install", "--test"])
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix deps install --test");

        if !install_output.status.success() {
            eprintln!("fix deps install --test failed:");
            eprintln!(
                "stdout: {}",
                String::from_utf8_lossy(&install_output.stdout)
            );
            eprintln!(
                "stderr: {}",
                String::from_utf8_lossy(&install_output.stderr)
            );
            panic!("fix deps install --test command failed");
        }

        // Step 3: Run test
        let test_output = fix_command()
            .arg("test")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix test");

        if !test_output.status.success() {
            eprintln!("fix test failed:");
            eprintln!("stdout: {}", String::from_utf8_lossy(&test_output.stdout));
            eprintln!("stderr: {}", String::from_utf8_lossy(&test_output.stderr));
            panic!("fix test command failed");
        }

        // Verify test lock file contents
        let test_lock_content =
            fs::read_to_string(&test_lock_file_path).expect("Failed to read test lock file");
        assert!(
            test_lock_content.contains("normal-dep"),
            "Test lock file should contain normal-dep"
        );
        assert!(
            test_lock_content.contains("test-dep"),
            "Test lock file should contain test-dep"
        );

        // Verify the test ran and passed
        let stderr = String::from_utf8_lossy(&test_output.stderr);
        assert!(
            stderr.contains("test Test::test ... ok"),
            "Test should run and pass\n{}",
            stderr
        );
    }

    /// A project importing a module of a project it does not declare is warned about, and the
    /// dependency it does declare is not. `root` declares `undeclared-depa` alone, and imports both
    /// `DepA` (of that project) and `DepB` (of `undeclared-depb`, which `undeclared-depa` declares).
    #[test]
    fn test_import_of_undeclared_transitive_dependency_warns() {
        let (_temp_dir, output) = build_case("undeclared_dependency/root");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the import of `DepB` is the one import to warn about, and the import of `DepA` is \
             declared:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "Module `DepB` belongs to the project \"undeclared-depb\", which the project \
                 \"undeclared-root\" does not declare as a dependency."
            ),
            "the warning names the module, the project that provides it, and the project that \
             imports it:\n{}",
            stderr
        );
        assert!(
            stderr.contains("import DepB;"),
            "the warning points at the import statement:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "[[dependencies]]\nname = \"undeclared-depb\"\nversion = \"0.1.0\"\npath = \"../depb\""
            ),
            "the warning carries the entry to paste, naming the version to require and the path \
             the depending project reaches it by:\n{}",
            stderr
        );
    }

    /// An absolute path reaches a module without an import statement written for it, and is warned
    /// about the same way. `root_abs` imports `DepA` and writes `::DepB::secret_value`.
    #[test]
    fn test_absolute_path_to_undeclared_transitive_dependency_warns() {
        let (_temp_dir, output) = build_case("undeclared_dependency/root_abs");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the absolute path is the one thing to warn about:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "Module `DepB` belongs to the project \"undeclared-depb\", which the project \
                 \"undeclared-root-abs\" does not declare as a dependency."
            ),
            "the warning names the module, the project that provides it, and the project that \
             writes the path:\n{}",
            stderr
        );
        assert!(
            stderr.contains("::DepB::secret_value"),
            "the warning points at the absolute path:\n{}",
            stderr
        );
    }

    /// An import that crosses no project boundary needs no declaration: a module of the importing
    /// project itself, and `Std`, whose files belong to no project at all.
    #[test]
    fn test_import_within_one_project_does_not_warn() {
        let (_temp_dir, output) = build_case("undeclared_dependency/one_project");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            !stderr.contains("does not declare as a dependency"),
            "a project's own module and `Std` are declared by nothing and warned about by \
             nothing:\n{}",
            stderr
        );
    }

    /// The test sources of a test build are judged by the test declarations. `root_test` declares
    /// `undeclared-depa` as a test dependency alone, and `test.fix` imports both `DepA` (of that
    /// project) and `DepB` (of `undeclared-depb`, which `undeclared-depa` declares).
    #[test]
    fn test_undeclared_dependency_in_test_sources_warns() {
        let (_temp_dir, output) = run_case("undeclared_dependency/root_test", "test");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the import of `DepB` is the one import to warn about, and the test dependency \
             `undeclared-depa` is declared:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "Module `DepB` belongs to the project \"undeclared-depb\", which the project \
                 \"undeclared-root-test\" does not declare as a dependency."
            ),
            "the warning names the module, the project that provides it, and the project that \
             imports it:\n{}",
            stderr
        );
        assert!(
            stderr.contains("in \"test.fix\""),
            "the warning points at the import in the test source:\n{}",
            stderr
        );
    }

    /// A test dependency is declared for the test sources alone, so an ordinary source that imports
    /// one is warned about even in a test build, where the module is there to import.
    /// `root_build_uses_test_dep` declares `undeclared-depa` as a test dependency, and its
    /// `main.fix` imports `DepA`.
    #[test]
    fn test_ordinary_source_importing_a_test_dependency_warns() {
        let (_temp_dir, output) =
            run_case("undeclared_dependency/root_build_uses_test_dep", "test");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the import in `main.fix` is the one import to warn about:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "Module `DepA` belongs to the project \"undeclared-depa\", which the project \
                 \"undeclared-root-build-uses-test-dep\" does not declare as a dependency."
            ),
            "the warning names the test dependency the ordinary source reached:\n{}",
            stderr
        );
        assert!(
            stderr.contains("in \"main.fix\""),
            "the warning points at the import in the ordinary source:\n{}",
            stderr
        );
    }

    /// A source an ordinary build compiles is judged by the ordinary declarations, whether or not
    /// the `[build.test]` section lists it again. `root_test_repeats_build_file` declares
    /// `undeclared-depa` as a test dependency, its `main.fix` imports `DepA`, and its
    /// `[build.test]` repeats `main.fix` beside `test.fix`.
    #[test]
    fn test_ordinary_source_repeated_under_test_still_warns() {
        let (_temp_dir, output) =
            run_case("undeclared_dependency/root_test_repeats_build_file", "test");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the import in `main.fix` is the one import to warn about:\n{}",
            stderr
        );
        assert!(
            stderr.contains(
                "Module `DepA` belongs to the project \"undeclared-depa\", which the project \
                 \"undeclared-root-test-repeats-build-file\" does not declare as a dependency."
            ),
            "repeating the file under `[build.test]` leaves it under the ordinary declarations:\n{}",
            stderr
        );
    }

    /// A project is told about the imports its own sources make. An import inside a dependency is
    /// that dependency's own affair: the project file the report would name belongs to its author,
    /// and for a dependency the compiler clones, the next `fix deps update` writes over it.
    /// `root_declares_both` declares `undeclared-depc` and `undeclared-depb`, and
    /// `undeclared-depc` imports `DepB` while declaring nothing.
    #[test]
    fn test_undeclared_import_inside_a_dependency_is_not_reported() {
        let (_temp_dir, output) = build_case("undeclared_dependency/root_declares_both");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            !stderr.contains("does not declare as a dependency"),
            "the build of a project reports the imports of that project's own sources:\n{}",
            stderr
        );
    }

    /// One declaration answers every import between two projects, so the two of them stand for one
    /// warning, pointing at the import that comes first in the source. `root_two_imports` imports
    /// `DepB2` and then `DepB`, both of `undeclared-depb`, and declares neither.
    #[test]
    fn test_undeclared_dependency_warns_once_at_the_earliest_import() {
        let (_temp_dir, output) = build_case("undeclared_dependency/root_two_imports");
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert_eq!(
            stderr.matches("does not declare as a dependency").count(),
            1,
            "the two imports of `undeclared-depb` are one project to declare:\n{}",
            stderr
        );
        assert!(
            stderr.contains("Module `DepB2` belongs to the project \"undeclared-depb\""),
            "the warning names the module of the import that comes first, which the later import \
             of `DepB` does not displace:\n{}",
            stderr
        );
    }

    /// Creates a local upstream git repository at `repo_dir` holding a project of `name` at
    /// `version`, whose module is `module`, and tags the commit with the version.
    fn create_upstream_repo(repo_dir: &Path, name: &str, version: &str, module: &str) {
        fs::create_dir_all(repo_dir).expect("Failed to create the upstream directory");
        run_git(repo_dir, &["init", "-q", "-b", "main"]);
        run_git(repo_dir, &["config", "user.email", "test@example.com"]);
        run_git(repo_dir, &["config", "user.name", "Test"]);
        fs::write(
            repo_dir.join("lib.fix"),
            format!(
                "module {};\n\nupstream_value : I64;\nupstream_value = 7;\n",
                module
            ),
        )
        .expect("Failed to write the source of the upstream project");
        release_upstream_version(repo_dir, name, version, "*", "");
    }

    /// Commits a project file for `name` at `version` to the upstream repository at `repo_dir`,
    /// and tags the commit with the version. The project file requires `fix_version` of the
    /// compiler, and ends with `dependencies`, which holds `[[dependencies]]` entries.
    fn release_upstream_version(
        repo_dir: &Path,
        name: &str,
        version: &str,
        fix_version: &str,
        dependencies: &str,
    ) {
        fs::write(
            repo_dir.join("fixproj.toml"),
            format!(
                "[general]\nname = \"{}\"\nversion = \"{}\"\nfix_version = \"{}\"\n\n\
                 [build]\nfiles = [\"lib.fix\"]\n\n{}",
                name, version, fix_version, dependencies
            ),
        )
        .expect("Failed to write the project file of the upstream project");
        run_git(repo_dir, &["add", "fixproj.toml", "lib.fix"]);
        run_git(repo_dir, &["commit", "-q", "-m", version]);
        run_git(repo_dir, &["tag", version]);
    }

    /// A `[[dependencies]]` entry requiring `requirement` of the project `name` published through
    /// the git repository at `repo_dir`.
    fn git_dependency_entry(name: &str, requirement: &str, repo_dir: &Path) -> String {
        format!(
            "[[dependencies]]\nname = \"{}\"\nversion = \"{}\"\ngit = {{ url = \"{}\" }}\n",
            name,
            requirement,
            repo_dir.to_string_lossy()
        )
    }

    /// Writes at `project_dir` the project file of a root project named `name` that accepts every
    /// compiler and has the `[[dependencies]]` entries `dependencies`.
    fn write_root_project(project_dir: &Path, name: &str, dependencies: &str) {
        fs::create_dir_all(project_dir).expect("Failed to create the root project");
        fs::write(
            project_dir.join("fixproj.toml"),
            format!(
                "[general]\nname = \"{}\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
                 [build]\nfiles = [\"main.fix\"]\n\n{}",
                name, dependencies
            ),
        )
        .expect("Failed to write the project file of the root project");
    }

    /// Writes at `project_dir` a root project as `write_root_project` does, runs `fix deps update`
    /// there, and returns the lock file it writes.
    fn update_root_project(project_dir: &Path, name: &str, dependencies: &str) -> toml::Value {
        write_root_project(project_dir, name, dependencies);
        let output = run_fix(project_dir, &["deps", "update"]);
        assert_succeeded(&output, "fix deps update resolves the dependencies");
        toml::from_str(&fs::read_to_string(project_dir.join(LOCK_FILE_PATH)).unwrap()).unwrap()
    }

    /// The entry of the dependency `name` in the lock file `lock`.
    fn locked_entry<'a>(lock: &'a toml::Value, name: &str) -> &'a toml::Value {
        lock["dependencies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|dep| dep["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("the lock file has no \"{}\":\n{}", name, lock))
    }

    /// When the root project pins an older version of a package and a dependency accepts a newer
    /// one as well, the pinned version is chosen.
    ///
    /// The root project requires `resolve-collection` `=1.0.0` and `resolve-common` `=1.0.0`, and
    /// `resolve-collection` requires `resolve-common` `^1.0.0`, which `resolve-common` 1.1.0
    /// satisfies as well. `resolve-common` 1.0.0 satisfies all three.
    #[test]
    fn test_a_pinned_version_is_chosen_over_a_newer_one_a_dependency_accepts() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let common_repo = temp_dir.path().join("common");
        create_upstream_repo(&common_repo, "resolve-common", "1.0.0", "ResolveCommon");
        release_upstream_version(&common_repo, "resolve-common", "1.1.0", "*", "");

        let collection_repo = temp_dir.path().join("collection");
        create_upstream_repo(
            &collection_repo,
            "resolve-collection",
            "0.1.0",
            "ResolveCollection",
        );
        release_upstream_version(
            &collection_repo,
            "resolve-collection",
            "1.0.0",
            "*",
            &git_dependency_entry("resolve-common", "^1.0.0", &common_repo),
        );

        let lock = update_root_project(
            &temp_dir.path().join("root"),
            "resolve-root",
            &format!(
                "{}\n{}",
                git_dependency_entry("resolve-collection", "=1.0.0", &collection_repo),
                git_dependency_entry("resolve-common", "=1.0.0", &common_repo)
            ),
        );
        assert_eq!(
            locked_entry(&lock, "resolve-common")["version"].as_str(),
            Some("1.0.0")
        );
    }

    /// A version of a dependency whose `fix_version` rejects the running compiler is skipped,
    /// and the newest version that accepts it is chosen.
    #[test]
    fn test_a_version_rejecting_the_compiler_is_skipped() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "resolve-for-fix", "1.0.0", "ResolveForFix");
        release_upstream_version(&lib_repo, "resolve-for-fix", "2.0.0", ">=99.0.0", "");

        let lock = update_root_project(
            &temp_dir.path().join("root"),
            "resolve-for-fix-root",
            &git_dependency_entry("resolve-for-fix", "*", &lib_repo),
        );
        assert_eq!(
            locked_entry(&lock, "resolve-for-fix")["version"].as_str(),
            Some("1.0.0")
        );
    }

    /// A skipped version takes nothing with it: when it fetched a dependency from one
    /// repository, the version chosen instead can fetch that dependency from another.
    ///
    /// `resolve-src-lib` 2.0.0 rejects the running compiler and fetches `resolve-src-dep` from one
    /// repository; 1.0.0 fetches it from another.
    #[test]
    fn test_a_skipped_version_leaves_no_source_behind() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let first_dep_repo = temp_dir.path().join("first-dep");
        let second_dep_repo = temp_dir.path().join("second-dep");
        for repo in [&first_dep_repo, &second_dep_repo] {
            create_upstream_repo(repo, "resolve-src-dep", "1.0.0", "ResolveSrcDep");
        }
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "resolve-src-lib", "0.1.0", "ResolveSrcLib");
        release_upstream_version(
            &lib_repo,
            "resolve-src-lib",
            "1.0.0",
            "*",
            &git_dependency_entry("resolve-src-dep", "*", &second_dep_repo),
        );
        release_upstream_version(
            &lib_repo,
            "resolve-src-lib",
            "2.0.0",
            ">=99.0.0",
            &git_dependency_entry("resolve-src-dep", "*", &first_dep_repo),
        );

        let lock = update_root_project(
            &temp_dir.path().join("root"),
            "resolve-src-root",
            &git_dependency_entry("resolve-src-lib", ">=1.0.0", &lib_repo),
        );
        assert_eq!(
            locked_entry(&lock, "resolve-src-lib")["version"].as_str(),
            Some("1.0.0")
        );
        assert_eq!(
            locked_entry(&lock, "resolve-src-dep")["git"]["repo"].as_str(),
            Some(second_dep_repo.to_string_lossy().as_ref())
        );
    }

    /// Commits to the upstream repository at `repo_dir` a project file for `name` that claims
    /// `file_version`, and tags the commit `tag`: a release whose author forgot to update the
    /// version in the project file. The project has no dependency.
    fn release_with_a_stale_version(repo_dir: &Path, name: &str, tag: &str, file_version: &str) {
        fs::write(
            repo_dir.join("fixproj.toml"),
            format!(
                "[general]\nname = \"{}\"\nversion = \"{}\"\nfix_version = \"*\"\n\n\
                 [build]\nfiles = [\"lib.fix\"]\n",
                name, file_version
            ),
        )
        .expect("Failed to write the project file of the upstream project");
        run_git(repo_dir, &["commit", "-q", "-am", tag]);
        run_git(repo_dir, &["tag", tag]);
    }

    /// A tag whose project file names another version is skipped, and lends nothing to the
    /// version it names: the lock file holds the dependencies of that version's own project file.
    ///
    /// The tag 1.1.0 of `stale-lib` carries a project file that still says 1.0.0 and requires
    /// nothing; the tag 1.0.0 requires `stale-dep`.
    #[test]
    fn test_a_tag_naming_another_version_lends_no_project_file() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let dep_repo = temp_dir.path().join("dep");
        create_upstream_repo(&dep_repo, "stale-dep", "1.0.0", "StaleDep");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "stale-lib", "0.1.0", "StaleLib");
        release_upstream_version(
            &lib_repo,
            "stale-lib",
            "1.0.0",
            "*",
            &git_dependency_entry("stale-dep", "*", &dep_repo),
        );
        release_with_a_stale_version(&lib_repo, "stale-lib", "1.1.0", "1.0.0");

        let lock = update_root_project(
            &temp_dir.path().join("root"),
            "stale-root",
            &git_dependency_entry("stale-lib", "*", &lib_repo),
        );
        assert_eq!(
            locked_entry(&lock, "stale-lib")["version"].as_str(),
            Some("1.0.0")
        );
        assert_eq!(
            locked_entry(&lock, "stale-dep")["version"].as_str(),
            Some("1.0.0")
        );
    }

    /// Runs `fix deps add <name>` in a new root project under `temp_dir`, with a registry that
    /// lists `name` at the git repository `repo`. Returns the run and the project file after it.
    fn deps_add_from_registry(
        temp_dir: &Path,
        name: &str,
        repo: &Path,
    ) -> (std::process::Output, String) {
        let registry = temp_dir.join("registry.toml");
        fs::write(&registry, registry_listing(name, &repo.to_string_lossy()))
            .expect("Failed to write the registry file");
        let home = temp_dir.join("home");
        write_home_with_registry(&home, &registry.to_string_lossy());

        let project_dir = temp_dir.join("root");
        write_root_project(&project_dir, "deps-add-root", "");
        let output = fix_command_in_home(&home)
            .args(["deps", "add", name])
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix deps add");
        let project_file = fs::read_to_string(project_dir.join("fixproj.toml")).unwrap();
        (output, project_file)
    }

    /// The version requirement `fix deps add` wrote into `project_file` for its one dependency, or
    /// `None` when the project file has no dependency.
    fn added_requirement(project_file: &str) -> Option<String> {
        let project_file: toml::Value = toml::from_str(project_file).unwrap();
        project_file
            .get("dependencies")
            .map(|deps| deps[0]["version"].as_str().unwrap().to_string())
    }

    /// `fix deps add` with no version requires the newest tagged version whose `fix_version`
    /// accepts the running compiler, skipping a newer one that rejects it.
    #[test]
    fn test_deps_add_requires_the_newest_version_accepting_the_compiler() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "add-for-fix", "1.0.0", "AddForFix");
        release_upstream_version(&lib_repo, "add-for-fix", "2.0.0", ">=99.0.0", "");

        let (output, project_file) =
            deps_add_from_registry(temp_dir.path(), "add-for-fix", &lib_repo);
        assert_succeeded(&output, "fix deps add adds the project");
        assert_eq!(added_requirement(&project_file).as_deref(), Some("1.0.0"));
    }

    /// `fix deps add` with no version, when the newest tag is a pre-release, requires that version
    /// with its pre-release, so the requirement accepts the version it names.
    #[test]
    fn test_deps_add_requires_a_pre_release_with_its_pre_release() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "add-beta", "1.0.0", "AddBeta");
        release_upstream_version(&lib_repo, "add-beta", "2.0.0-beta", "*", "");

        let (output, project_file) = deps_add_from_registry(temp_dir.path(), "add-beta", &lib_repo);
        assert_succeeded(&output, "fix deps add adds the project");
        assert_eq!(
            added_requirement(&project_file).as_deref(),
            Some("2.0.0-beta")
        );
    }

    /// `fix deps add` with no version skips a tag whose project file names another version,
    /// as the resolution does, and requires the newest tag the resolution can use.
    #[test]
    fn test_deps_add_skips_a_tag_naming_another_version() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "add-stale", "1.0.0", "AddStale");
        release_with_a_stale_version(&lib_repo, "add-stale", "1.1.0", "1.0.0");

        let (output, project_file) =
            deps_add_from_registry(temp_dir.path(), "add-stale", &lib_repo);
        assert_succeeded(&output, "fix deps add adds the project");
        assert_eq!(added_requirement(&project_file).as_deref(), Some("1.0.0"));
    }

    /// When the resolution can use no version of the project, `fix deps add` fails, saying why,
    /// and leaves the project file as it was.
    ///
    /// The repository has no tag, and its newest commit rejects the running compiler.
    #[test]
    fn test_deps_add_with_no_usable_version_leaves_the_project_file() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "add-none", "1.0.0", "AddNone");
        release_upstream_version(&lib_repo, "add-none", "2.0.0", ">=99.0.0", "");
        for tag in ["1.0.0", "2.0.0"] {
            run_git(&lib_repo, &["tag", "-d", tag]);
        }

        let (output, project_file) = deps_add_from_registry(temp_dir.path(), "add-none", &lib_repo);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(">=99.0.0"),
            "fix deps add fails, naming the compiler versions the project requires:\n{}",
            stderr
        );
        assert_eq!(added_requirement(&project_file), None, "{}", project_file);
    }

    /// An answer of `RegistryServer`: its status line, its headers and its body.
    #[derive(Clone)]
    struct Answer {
        status: &'static str,
        headers: &'static str,
        body: String,
    }

    /// The answer that carries no registry file and has the status `status`.
    fn refusal(status: &'static str) -> Answer {
        Answer {
            status,
            headers: "",
            body: format!("<html>{}</html>", status),
        }
    }

    /// The address of a proxy that is not there, which keeps the default registry out of reach.
    const MISSING_PROXY: &str = "http://127.0.0.1:9";

    /// A registry on a local HTTP server, with a home directory that names it and a git repository
    /// that it lists as the project `served`.
    struct RegistryServer {
        temp_dir: TempDir,
        /// What the server answers the requests to come with, the next one first. The last one
        /// answers every request after it as well.
        answers: Arc<Mutex<Vec<Answer>>>,
        /// The requests received so far, in lower case.
        requests: Arc<Mutex<Vec<String>>>,
    }

    impl RegistryServer {
        fn start() -> RegistryServer {
            let temp_dir = TempDir::new().expect("Failed to create temp directory");
            create_upstream_repo(&temp_dir.path().join("lib"), "served", "1.0.0", "Served");
            let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind a local port");
            write_home_with_registry(
                &temp_dir.path().join("home"),
                &format!("http://{}/registry.toml", listener.local_addr().unwrap()),
            );
            let server = RegistryServer {
                temp_dir,
                answers: Arc::default(),
                requests: Arc::default(),
            };
            let (answers, requests) = (server.answers.clone(), server.requests.clone());
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    requests.lock().unwrap().push(read_request(&stream));
                    let answer = {
                        let mut answers = answers.lock().unwrap();
                        if answers.len() > 1 {
                            answers.remove(0)
                        } else {
                            answers[0].clone()
                        }
                    };
                    let _ = write!(
                        &stream,
                        "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n{}\r\n{}",
                        answer.status,
                        answer.body.len(),
                        answer.headers,
                        answer.body
                    );
                }
            });
            server
        }

        /// The answer that carries the registry file, with `headers`, each ended by CRLF.
        fn registry_file(&self, headers: &'static str) -> Answer {
            let repo = self.temp_dir.path().join("lib");
            Answer {
                status: "200 OK",
                headers,
                body: registry_listing("served", &repo.to_string_lossy()),
            }
        }

        /// Writes a registry file named `file_name` that lists the repository of the server as the
        /// project `served`, and names it in the configuration file after the registry on the server.
        fn add_registry_file(&self, file_name: &str) {
            let repo = self.temp_dir.path().join("lib");
            let path = self.temp_dir.path().join(file_name);
            fs::write(&path, registry_listing("served", &repo.to_string_lossy())).unwrap();
            let config_path = self.temp_dir.path().join("home").join(FIX_CONFIG_FILE_NAME);
            let config = fs::read_to_string(&config_path).unwrap();
            let config = config.replace(']', &format!(", \"{}\"]", path.to_string_lossy()));
            fs::write(&config_path, config).unwrap();
        }

        /// Runs `fix deps add served` in a new project, while the server answers with `answers`.
        /// Returns whether it succeeded, what it wrote to the standard error, and the requests it
        /// sent.
        fn deps_add(&self, answers: &[Answer]) -> (bool, String, Vec<String>) {
            *self.answers.lock().unwrap() = answers.to_vec();
            self.requests.lock().unwrap().clear();
            let project = TempDir::new_in(self.temp_dir.path()).unwrap();
            write_root_project(project.path(), "registry-root", "");
            let output = fix_command_in_home(&self.temp_dir.path().join("home"))
                .args(["deps", "add", "served"])
                .current_dir(project.path())
                .env("HTTPS_PROXY", MISSING_PROXY)
                .output()
                .expect("Failed to execute fix deps add");
            (
                output.status.success(),
                String::from_utf8_lossy(&output.stderr).to_string(),
                self.requests.lock().unwrap().clone(),
            )
        }
    }

    /// Reads from `stream` the head of an HTTP request, in lower case.
    fn read_request(mut stream: &TcpStream) -> String {
        let mut request = Vec::new();
        let mut buffer = [0u8; 1024];
        while !request.ends_with(b"\r\n\r\n") {
            match stream.read(&mut buffer) {
                Ok(count) if count > 0 => request.extend_from_slice(&buffer[..count]),
                _ => break,
            }
        }
        String::from_utf8_lossy(&request).to_lowercase()
    }

    /// Where the server of a registry refuses to answer, `fix deps add` reports the status, at once.
    #[test]
    fn test_registry_refusal_is_reported_by_its_status() {
        let server = RegistryServer::start();
        for (status, hint) in [("404 Not Found", false), ("429 Too Many Requests", true)] {
            let (success, stderr, requests) = server.deps_add(&[refusal(status)]);
            assert!(!success, "{}", stderr);
            assert!(
                stderr.contains(&format!("the server answered \"{}\"", status)),
                "{}",
                stderr
            );
            assert_eq!(stderr.contains("hint: "), hint, "{}", stderr);
            assert_eq!(requests.len(), 1, "{:?}", requests);
        }
    }

    /// A failure on the side of the server is met by asking again, up to twice.
    #[test]
    fn test_registry_server_error_is_asked_again() {
        let server = RegistryServer::start();
        let error = refusal("503 Service Unavailable");

        let (success, stderr, requests) = server.deps_add(&[error.clone()]);
        assert!(!success, "{}", stderr);
        assert_eq!(requests.len(), 3, "{:?}", requests);

        let answers = [error.clone(), error, server.registry_file("")];
        let (success, stderr, requests) = server.deps_add(&answers);
        assert!(success, "{}", stderr);
        assert_eq!(requests.len(), 3, "{:?}", requests);
    }

    /// The registry file is fetched once for as long as the server allows it to be used.
    #[test]
    fn test_registry_file_is_reused_while_fresh() {
        let server = RegistryServer::start();
        let answer = server.registry_file("Cache-Control: max-age=300\r\n");
        for expected_requests in [1, 0] {
            let (success, stderr, requests) = server.deps_add(&[answer.clone()]);
            assert!(success, "{}", stderr);
            assert_eq!(requests.len(), expected_requests, "{:?}", requests);
        }
    }

    /// Once the time the server allows has passed, `fix` asks whether the registry file it has is
    /// still the current one, and goes on with it when it is.
    #[test]
    fn test_registry_file_is_kept_when_not_modified() {
        let server = RegistryServer::start();
        let headers = "Cache-Control: max-age=0\r\nETag: \"v1\"\r\n";
        let (success, stderr, _) = server.deps_add(&[server.registry_file(headers)]);
        assert!(success, "{}", stderr);

        let not_modified = Answer {
            status: "304 Not Modified",
            headers: "Cache-Control: max-age=300\r\n",
            body: String::new(),
        };
        let (success, stderr, requests) = server.deps_add(&[not_modified]);
        assert!(success && !stderr.contains("warning"), "{}", stderr);
        assert!(
            requests.len() == 1 && requests[0].contains("if-none-match: \"v1\""),
            "{:?}",
            requests
        );

        // The answer above makes the registry file fresh again.
        let (success, stderr, requests) = server.deps_add(&[refusal("404 Not Found")]);
        assert!(success && requests.is_empty(), "{}\n{:?}", stderr, requests);
    }

    /// Where the registry file cannot be fetched, the one fetched before is used with a warning,
    /// and stays in place for the next run. An answer that is not a registry file counts as such a
    /// failure, as the sign-in page of a wireless network does.
    #[test]
    fn test_registry_file_fetched_before_stands_in_for_a_failed_fetch() {
        let server = RegistryServer::start();
        let (success, stderr, _) = server.deps_add(&[server.registry_file("")]);
        assert!(success, "{}", stderr);

        for (answer, reason) in [
            (refusal("200 OK"), "cannot be parsed as a registry file"),
            (refusal("429 Too Many Requests"), "429 Too Many Requests"),
            // An answer that is not HTTP, as when the exchange breaks.
            (refusal(""), "error sending request"),
        ] {
            let (success, stderr, _) = server.deps_add(&[answer]);
            assert!(success, "{}", stderr);
            assert!(
                stderr.contains(reason) && stderr.contains("Using the saved copy"),
                "{}",
                stderr
            );
        }
    }

    /// A registry file that has changed replaces the one fetched before, so that a newly registered
    /// project is found, also by a later run that cannot fetch the file.
    #[test]
    fn test_registry_file_that_changed_replaces_the_one_fetched_before() {
        let server = RegistryServer::start();
        let before = Answer {
            status: "200 OK",
            headers: "ETag: \"v1\"\r\n",
            body: registry_listing("other", "https://example.com/other.git"),
        };
        let (success, stderr, _) = server.deps_add(&[before]);
        assert!(!success, "{}", stderr);

        let changed = server.registry_file("ETag: \"v2\"\r\n");
        for answer in [changed, refusal("404 Not Found")] {
            let (success, stderr, requests) = server.deps_add(&[answer]);
            assert!(success, "{}", stderr);
            assert_eq!(requests.len(), 1, "{:?}", requests);
        }
    }

    /// `fix deps list` also uses the registry file fetched before where it cannot be fetched.
    #[test]
    fn test_deps_list_uses_the_registry_file_fetched_before() {
        let server = RegistryServer::start();
        let (success, stderr, _) = server.deps_add(&[server.registry_file("")]);
        assert!(success, "{}", stderr);

        *server.answers.lock().unwrap() = vec![refusal("404 Not Found")];
        let output = fix_command_in_home(&server.temp_dir.path().join("home"))
            .args(["deps", "list"])
            .current_dir(server.temp_dir.path())
            .env("HTTPS_PROXY", MISSING_PROXY)
            .output()
            .expect("Failed to execute fix deps list");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("- served ("), "{:?}", output);
    }

    /// An answer that lost its body reads as a registry file listing no project. It leaves the
    /// registry file fetched before in place, which then serves the next run.
    #[test]
    fn test_registry_answer_without_projects_keeps_the_file_fetched_before() {
        let server = RegistryServer::start();
        let (success, stderr, _) = server.deps_add(&[server.registry_file("")]);
        assert!(success, "{}", stderr);

        let empty = Answer {
            status: "200 OK",
            headers: "Cache-Control: max-age=300\r\n",
            body: String::new(),
        };
        // The registry after the server's is the user's own as well, so that the project the server
        // lost is looked for on this machine alone.
        server.add_registry_file("project.toml");
        let (success, stderr, _) = server.deps_add(&[empty]);
        assert!(success, "{}", stderr);

        fs::remove_file(server.temp_dir.path().join("project.toml")).unwrap();
        let (success, stderr, _) = server.deps_add(&[refusal("404 Not Found")]);
        assert!(
            success && stderr.contains("Using the saved copy"),
            "{}",
            stderr
        );
    }

    /// `fix deps add` leaves alone the registries after the one that lists the last project it
    /// adds.
    #[test]
    fn test_deps_add_stops_at_the_registry_listing_the_project() {
        let server = RegistryServer::start();
        server.add_registry_file("missing.toml");
        fs::remove_file(server.temp_dir.path().join("missing.toml")).unwrap();
        let (success, stderr, _) = server.deps_add(&[server.registry_file("")]);
        assert!(success, "{}", stderr);
    }

    /// A project whose `fix_version` rejects the running compiler does not build, also when its
    /// lock file is up to date and so no resolution runs.
    #[test]
    fn test_a_root_rejecting_the_compiler_does_not_build() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let project_dir = temp_dir.path();
        let project_file = |fix_version: &str| {
            format!(
                "[general]\nname = \"fix-version-root\"\nversion = \"0.1.0\"\n\
                 fix_version = \"{}\"\n\n[build]\nfiles = [\"main.fix\"]\n",
                fix_version
            )
        };
        fs::write(
            project_dir.join("main.fix"),
            "module Main;\n\nmain : IO ();\nmain = pure();\n",
        )
        .expect("Failed to write the source of the root project");
        fs::write(project_dir.join("fixproj.toml"), project_file("*"))
            .expect("Failed to write the project file of the root project");
        assert_succeeded(
            &run_fix(project_dir, &["build"]),
            "fix build builds a project that accepts the compiler",
        );

        fs::write(project_dir.join("fixproj.toml"), project_file(">=99.0.0"))
            .expect("Failed to write the project file of the root project");
        let output = run_fix(project_dir, &["build"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(">=99.0.0"),
            "the build fails, naming the compiler versions the project requires:\n{}",
            stderr
        );
    }

    /// A lock file pinning a version of a dependency whose `fix_version` rejects the running
    /// compiler, as a lock file written by a newer compiler can, fails the build.
    #[test]
    fn test_a_locked_version_rejecting_the_compiler_does_not_build() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let lib_repo = temp_dir.path().join("lib");
        create_upstream_repo(&lib_repo, "locked-for-fix", "1.0.0", "LockedForFix");

        let project_dir = temp_dir.path().join("root");
        let mut lock = update_root_project(
            &project_dir,
            "locked-for-fix-root",
            &git_dependency_entry("locked-for-fix", "*", &lib_repo),
        );
        fs::write(
            project_dir.join("main.fix"),
            "module Main;\n\nimport LockedForFix;\n\nmain : IO ();\n\
             main = println(LockedForFix::upstream_value.to_string);\n",
        )
        .expect("Failed to write the source of the root project");

        // Pin the lock file to a newer release that requires a newer compiler.
        release_upstream_version(&lib_repo, "locked-for-fix", "2.0.0", ">=99.0.0", "");
        let rev = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&lib_repo)
            .output()
            .expect("Failed to run `git rev-parse`");
        let rev = String::from_utf8(rev.stdout).unwrap().trim().to_string();
        let entry = &mut lock["dependencies"][0];
        entry["version"] = toml::Value::String("2.0.0".to_string());
        entry["path"] =
            toml::Value::String(entry["path"].as_str().unwrap().replace("1.0.0", "2.0.0"));
        entry["git"]["rev"] = toml::Value::String(rev);
        fs::write(
            project_dir.join(LOCK_FILE_PATH),
            toml::to_string(&lock).unwrap(),
        )
        .expect("Failed to write the lock file");

        let output = run_fix(&project_dir, &["build"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success() && stderr.contains(">=99.0.0"),
            "the build fails, naming the compiler versions the locked version requires:\n{}",
            stderr
        );
    }

    /// A project published through a git repository is declared by its url, so that is what the
    /// entry the warning carries has to write. The root project declares a path dependency, which
    /// declares the git project, and the root imports the git project's module.
    #[test]
    fn test_the_entry_for_a_git_project_names_its_repository() {
        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let upstream = temp_dir.path().join("upstream");
        create_upstream_repo(&upstream, "undeclared-gdepb", "0.1.0", "GDepB");

        let middle = temp_dir.path().join("middle");
        fs::create_dir_all(&middle).expect("Failed to create the middle project");
        fs::write(
            middle.join("fixproj.toml"),
            format!(
                "[general]\nname = \"undeclared-gdepa\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
                 [build]\nfiles = [\"lib.fix\"]\n\n\
                 [[dependencies]]\nname = \"undeclared-gdepb\"\nversion = \"0.1.0\"\n\
                 git = {{ url = \"{}\" }}\n",
                upstream.to_string_lossy()
            ),
        )
        .expect("Failed to write the project file of the middle project");
        fs::write(
            middle.join("lib.fix"),
            "module GDepA;\n\nimport GDepB;\n\nga : I64;\nga = GDepB::upstream_value + 1;\n",
        )
        .expect("Failed to write the source of the middle project");

        let project_dir = temp_dir.path().join("root");
        fs::create_dir_all(&project_dir).expect("Failed to create the root project");
        fs::write(
            project_dir.join("fixproj.toml"),
            "[general]\nname = \"undeclared-groot\"\nversion = \"0.1.0\"\nfix_version = \"*\"\n\n\
             [build]\nfiles = [\"main.fix\"]\n\n\
             [[dependencies]]\nname = \"undeclared-gdepa\"\npath = \"../middle\"\n",
        )
        .expect("Failed to write the project file of the root project");
        fs::write(
            project_dir.join("main.fix"),
            "module Main;\n\nimport GDepA;\nimport GDepB;\n\nmain : IO ();\n\
             main = println((GDepA::ga + GDepB::upstream_value).to_string);\n",
        )
        .expect("Failed to write the source of the root project");

        let output = fix_command()
            .arg("build")
            .current_dir(&project_dir)
            .output()
            .expect("Failed to execute fix build");
        assert!(
            output.status.success(),
            "fix build failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);

        assert!(
            stderr.contains(&format!(
                "[[dependencies]]\nname = \"undeclared-gdepb\"\nversion = \"0.1.0\"\n\
                 git = {{ url = \"{}\" }}",
                upstream.to_string_lossy()
            )),
            "the entry names the repository the project is published through:\n{}",
            stderr
        );
    }

    /// A clone that a remote cuts off is attempted again after each of the waits, and the failure
    /// of the last attempt is what `fix` reports.
    ///
    /// The remote is a local server that answers every request with the start of a git response and
    /// then closes the connection, as a network that breaks partway through a clone does.
    #[test]
    fn test_a_clone_the_remote_cuts_off_is_attempted_again() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("Failed to bind a local port");
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut request = [0u8; 4096];
                let _ = stream.read(&mut request);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\n\
                      Content-Type: application/x-git-upload-pack-advertisement\r\n\
                      Content-Length: 100000\r\n\r\n\
                      001e# service=git-upload-pack\n0000",
                );
            }
        });

        let temp_dir = TempDir::new().expect("Failed to create temp directory");
        let project_dir = temp_dir.path();
        fs::write(
            project_dir.join("fixproj.toml"),
            format!(
                "[general]\nname = \"root\"\nversion = \"0.1.0\"\n\n\
                 [build]\nfiles = [\"main.fix\"]\n\n\
                 [[dependencies]]\nname = \"dep\"\nversion = \"*\"\n\
                 git = {{ url = \"http://127.0.0.1:{}/dep.git\" }}\n",
                port
            ),
        )
        .expect("Failed to write the project file");
        fs::write(
            project_dir.join("main.fix"),
            "module Main;\n\nmain : IO ();\nmain = pure();\n",
        )
        .expect("Failed to write the source of the project");

        let output = fix_command()
            .args(["deps", "update"])
            .current_dir(project_dir)
            .output()
            .expect("Failed to execute fix deps update");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !output.status.success(),
            "the clone cannot succeed:\n{}",
            stderr
        );
        assert_eq!(
            stderr.matches("trying again").count(),
            4,
            "four attempts after the first:\n{}",
            stderr
        );
        assert!(
            stderr.contains("error: Failed to clone the repository"),
            "the last attempt's failure is reported:\n{}",
            stderr
        );
    }
}
