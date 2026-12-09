use crate::{
    constants::{DEFAULT_REGISTRY, FIX_CONFIG_FILE_NAME},
    error::Errors,
};
use serde::Deserialize;
use std::path::PathBuf;

/// The settings of the user's configuration file, `.fixconfig.toml` in the home directory.
#[derive(Deserialize)]
pub struct ConfigFile {
    /// The locations, each a URL or a path, of the registries dependencies are looked up in, the
    /// earlier ones first.
    #[serde(default)]
    pub registries: Vec<String>,
    /// The directory of the project `fix repl` loads when it is started outside a project. A
    /// relative path is read from the home directory, where the file is.
    #[serde(default)]
    pub repl_project: Option<PathBuf>,
}

impl Default for ConfigFile {
    fn default() -> Self {
        Self {
            registries: vec![DEFAULT_REGISTRY.to_string()],
            repl_project: None,
        }
    }
}

impl ConfigFile {
    /// The settings of the file `FIX_CONFIG_FILE_NAME` in the home directory, over the defaults, or
    /// the defaults where there is no such file.
    // TODO: Should we consider the same file in the current directory?
    pub fn load() -> Result<ConfigFile, Errors> {
        let home_dir = dirs::home_dir();
        if home_dir.is_none() {
            return Err(Errors::from_msg("Cannot get home directory.".to_string()));
        }
        let home_dir = home_dir.unwrap();
        let config_file_path = home_dir.join(FIX_CONFIG_FILE_NAME);

        // If the config file does not exist, return a default `ConfigFile`.
        if !config_file_path.exists() {
            return Ok(ConfigFile::default());
        }

        let config_file_content = std::fs::read_to_string(&config_file_path).map_err(|e| {
            Errors::from_msg(format!(
                "Failed to read \"{}\": {:?}",
                config_file_path.to_string_lossy(),
                e
            ))
        })?;
        let mut config_file: ConfigFile = toml::from_str(&config_file_content).map_err(|e| {
            Errors::from_msg(format!(
                "Failed to parse \"{}\": {:?}",
                config_file_path.to_string_lossy(),
                e
            ))
        })?;

        config_file.repl_project = config_file
            .repl_project
            .map(|project| home_dir.join(project));

        // Merge with the default config file.
        config_file.merge(ConfigFile::default());
        Ok(config_file)
    }

    /// Adds to `self` the settings of `other` that `self` leaves open: the registries `self` does
    /// not list, after its own, and `repl_project` where `self` names none.
    pub fn merge(&mut self, other: ConfigFile) {
        for reg in other.registries.iter() {
            if !self.registries.contains(reg) {
                self.registries.push(reg.clone());
            }
        }
        if self.repl_project.is_none() {
            self.repl_project = other.repl_project;
        }
    }
}
