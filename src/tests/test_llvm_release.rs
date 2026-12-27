//! The LLVM release the compiler links, and the places that tell someone how to obtain it.
//!
//! The project file pins the release through inkwell's feature. The other places that name it —
//! the environment variable the build reads, the workflows that install it, the fuzzing tools that
//! take LLVM's own tools from it, and the installation instructions of both manuals — are each
//! followed by someone who then builds or runs the compiler. A release named in one of them and not
//! in the project file sends that person after an LLVM this compiler cannot link.

#[cfg(test)]
mod tests {
    use regex::Regex;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::LazyLock;

    /// An LLVM release as the places naming it write one: a major version, and the minor version
    /// where the place spells one out.
    type Release = (u32, Option<u32>);

    /// The path of the file at `relative_path`, a path relative to the root of the repository.
    fn repository_path(relative_path: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(relative_path)
    }

    /// The text of the file at `relative_path`, a path relative to the root of the repository.
    fn text_of(relative_path: &str) -> String {
        let path = repository_path(relative_path);
        fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("Failed to read {}: {}", path.display(), e))
    }

    /// The six ways this repository writes an LLVM release.
    static RELEASE_SHAPES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        // The order of the alternatives decides nothing: the shapes do not overlap.
        [
            // inkwell's feature, as the project file writes it.
            r"llvm(?<major>\d+)-(?<minor>\d+)",
            // The prefix `llvm-sys` reads, whose digits are the major version and one minor digit.
            r"LLVM_SYS_(?<major>\d+)(?<minor>\d)_PREFIX",
            // The tag of a release, and the name of the archive it carries.
            r"llvmorg-(?<major>\d+)\.(?<minor>\d+)\.\d+",
            r"LLVM-(?<major>\d+)\.(?<minor>\d+)\.\d+",
            // The manuals, which name the release the compiler requires.
            r"LLVM (?<major>\d+)\.(?<minor>\d+)\.x",
            // The Homebrew formula, which is named after the major version alone.
            r"llvm@(?<major>\d+)",
        ]
        .iter()
        .map(|shape| Regex::new(shape).expect("the shapes are written here"))
        .collect()
    });

    /// Every LLVM release `text` names, in the shapes of `RELEASE_SHAPES`.
    ///
    /// # Examples
    /// The feature `llvm22-1`, the tag `llvmorg-22.1.8` and the prose `LLVM 22.1.x` each yield
    /// `(22, Some(1))`; the Homebrew formula `llvm@22` yields `(22, None)`, since it names no minor
    /// version.
    fn releases_named_in(text: &str) -> Vec<Release> {
        let mut releases = vec![];
        for shape in RELEASE_SHAPES.iter() {
            for captures in shape.captures_iter(text) {
                let major = captures["major"].parse().expect("the shape matches digits");
                let minor = captures
                    .name("minor")
                    .map(|m| m.as_str().parse().expect("the shape matches digits"));
                releases.push((major, minor));
            }
        }
        releases
    }

    /// The release the project file pins, which is the one the compiler links.
    fn pinned_release() -> Release {
        let project_file_text = text_of("Cargo.toml");
        let regex =
            Regex::new(r#"inkwell = \{[^}]*"llvm(\d+)-(\d+)""#).expect("the shape is written here");
        let captures = regex
            .captures(&project_file_text)
            .expect("`Cargo.toml` should pin inkwell at an LLVM feature");
        (
            captures[1].parse().expect("the shape matches digits"),
            Some(captures[2].parse().expect("the shape matches digits")),
        )
    }

    /// The files whose mention of an LLVM release records the past rather than directing anyone:
    /// the changelog and the development documents, which name the release a change was made
    /// against, and this file, whose examples name releases to illustrate the shapes.
    fn records_the_past(relative_path: &str) -> bool {
        relative_path == "CHANGELOG.md"
            || relative_path.starts_with("dev-docs/")
            || relative_path == "src/tests/test_llvm_release.rs"
    }

    /// The files git tracks, as paths relative to the root of the repository.
    fn tracked_files() -> Vec<String> {
        let output = Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("Failed to run `git ls-files`");
        assert!(
            output.status.success(),
            "`git ls-files` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout)
            .expect("git prints the paths of this repository in UTF-8")
            .split_terminator('\0')
            .map(str::to_string)
            .collect()
    }

    /// Every place that tells someone which LLVM to obtain names the release the project file pins.
    /// A place left behind at the previous release hands whoever follows it an LLVM the compiler
    /// cannot link, and the build fails where they have no reason to look.
    ///
    /// The places are every tracked file naming a release, outside the records of the past, so a
    /// workflow or a tool added later is checked without being listed here.
    #[test]
    fn test_every_place_naming_llvm_names_the_release_the_project_file_pins() {
        let (major, minor) = pinned_release();
        let mut places = vec![];
        for relative_path in tracked_files() {
            if records_the_past(&relative_path) {
                continue;
            }
            let text = match fs::read_to_string(repository_path(&relative_path)) {
                Ok(text) => text,
                // A file that is not text names no release.
                Err(e) if e.kind() == ErrorKind::InvalidData => continue,
                Err(e) => panic!("Failed to read {}: {}", relative_path, e),
            };
            let named_releases = releases_named_in(&text);
            if named_releases.is_empty() {
                continue;
            }
            places.push(relative_path.clone());
            for release in named_releases {
                assert_eq!(
                    release.0, major,
                    "{} names LLVM {}, where `Cargo.toml` pins LLVM {}",
                    relative_path, release.0, major
                );
                if let Some(named_minor) = release.1 {
                    assert_eq!(
                        Some(named_minor),
                        minor,
                        "{} names LLVM {}.{}, where `Cargo.toml` pins LLVM {}.{}",
                        relative_path,
                        release.0,
                        named_minor,
                        major,
                        minor.expect("the project file spells out a minor version")
                    );
                }
            }
        }
        // A shape that stops matching would leave these places silently unchecked.
        for expected in [
            "Cargo.toml",
            "src/build/build.rs",
            ".github/workflows/test.yml",
            ".github/workflows/release.yml",
            "Document.md",
            "Document-ja.md",
        ] {
            assert!(
                places.iter().any(|place| place == expected),
                "{} names no LLVM release, so nothing here reads it",
                expected
            );
        }
    }
}
