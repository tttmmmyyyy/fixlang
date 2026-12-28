use crate::{error::Errors, metafiles::registry_fetch::fetch_registry_file};
use colored::Colorize;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct RegistryFile {
    #[serde(default)]
    pub projects: Vec<RegistryProject>,
}

impl RegistryFile {
    /// Reads the registry file at `loc`.
    ///
    /// # Arguments
    ///
    /// * `loc` - A URL the file is fetched over HTTP from (`fetch_registry_file`), or a path it is
    ///   read from. A location that parses as a URL is treated as one.
    pub fn retrieve(loc: &str) -> Result<RegistryFile, Errors> {
        if Url::parse(loc).is_ok() {
            return fetch_registry_file(loc);
        }
        let content = fs::read_to_string(loc).map_err(|e| {
            Errors::from_msg(format!("Failed to read registry file \"{}\": {}", loc, e))
        })?;
        RegistryFile::parse(&content).map_err(|e| {
            Errors::from_msg(format!("Failed to parse registry file \"{}\": {}", loc, e))
        })
    }

    /// Parses `content` as a registry file. The error is one line, which says where `content` is
    /// wrong and how.
    pub fn parse(content: &str) -> Result<RegistryFile, String> {
        toml::from_str(content).map_err(|e| {
            let message = e.message().replace('\n', ", ");
            match e.span() {
                Some(span) => {
                    let line = content.as_bytes()[..span.start]
                        .iter()
                        .filter(|byte| **byte == b'\n')
                        .count()
                        + 1;
                    format!("line {}: {}", line, message)
                }
                None => message,
            }
        })
    }

    pub fn print_projects(&self) {
        let mut projects = self.projects.clone();
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        for project in &projects {
            project.print();
        }
    }
}

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(deny_unknown_fields)]
pub struct RegistryProject {
    pub name: String,
    pub git: String,
    #[serde(default)]
    pub description: String,
}

impl RegistryProject {
    pub fn print(&self) {
        println!("- {} ({})", self.name.bright_cyan(), self.git);
        if !self.description.is_empty() {
            println!("    - {}", self.description);
        }
    }
}
