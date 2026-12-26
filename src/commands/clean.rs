use crate::constants::{DOT_FIXLANG, PROJECT_FILE_PATH};
use crate::error::Errors;
use crate::metafiles::project_file::ProjectFile;
use crate::project_fs::remove_inside_dot_fixlang;
use std::path::Path;

/// Removes the project's `.fixlang` directory, which holds the build artifacts, the caches and
/// the installed git dependencies, and then runs the `cleanup_commands` of the project file.
///
/// `.fixlang` is removed first, so that it goes even when the project file cannot be read. A
/// directory without a project file has no cleanup commands.
pub fn clean_command() -> Result<(), Errors> {
    let _ = remove_inside_dot_fixlang(Path::new(DOT_FIXLANG));
    let proj_file_path = Path::new(PROJECT_FILE_PATH);
    if !proj_file_path.exists() {
        return Ok(());
    }
    for command in ProjectFile::read_file(proj_file_path)?.cleanup_commands()? {
        command.run()?;
    }
    Ok(())
}
