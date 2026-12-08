use serde::Deserialize;
use std::fmt;

const CATALOG: &str = include_str!("../packages.jsonc");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Package {
    pub name: String,
    #[allow(dead_code)] // for humans reading the catalog
    pub source_url: String,
    /// Scoop manifest as bucket/app
    pub manifest: String,
    pub description: String,
    pub shell_init: Option<ShellInit>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellInit {
    /// Executable the snippet needs, without .exe
    pub command: String,
    pub powershell: Vec<String>,
}

impl Package {
    /// The scoop app name: install folder and the name users type on the command line
    pub fn app(&self) -> &str {
        self.manifest
            .split_once('/')
            .map_or(&self.manifest, |(_, app)| app)
    }

    pub fn matches(&self, query: &str) -> bool {
        self.app().eq_ignore_ascii_case(query) || self.name.eq_ignore_ascii_case(query)
    }
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:<15} {}", self.name, self.description)
    }
}

pub fn load() -> Vec<Package> {
    // serde_json does not read comments, so drop the full-line // ones
    let json: Vec<&str> = CATALOG
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    serde_json::from_str(&json.join("\n")).expect("packages.jsonc is checked by the catalog tests")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_is_valid() {
        let catalog = load();
        assert!(!catalog.is_empty());

        let mut apps = HashSet::new();
        for p in &catalog {
            let (bucket, app) = p.manifest.split_once('/').expect("manifest is bucket/app");
            assert!(
                crate::manifest::url(&p.manifest).is_ok(),
                "{bucket} bucket is not supported"
            );
            assert!(apps.insert(app.to_lowercase()), "{app} is listed twice");
        }
    }

    #[test]
    fn matches_app_or_name() {
        let catalog = load();
        let nvim = catalog.iter().find(|p| p.app() == "neovim").unwrap();
        assert!(nvim.matches("NEOVIM"));
        assert!(nvim.matches("neovim"));
        assert!(!nvim.matches("nvim"));
    }
}
