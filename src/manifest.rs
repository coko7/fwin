//! Reads the part of the scoop manifest format fwin supports: one 64-bit zip or exe download with a sha256 hash,
//! executables (with aliases) and extra PATH folders. Install scripts, shortcuts and persist are never run.

use serde_json::Value;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Kind {
    Zip,
    Exe,
}

#[derive(Debug, PartialEq)]
pub struct Bin {
    /// Relative to the app folder
    pub exe: PathBuf,
    /// Extra name to call the executable by, without .exe
    pub alias: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct Plan {
    pub version: String,
    pub url: String,
    /// Name to save the download as
    pub file_name: String,
    pub kind: Kind,
    /// Lowercase hex
    pub sha256: String,
    /// Folder inside the archive that holds the app
    pub extract_dir: Option<PathBuf>,
    pub bins: Vec<Bin>,
    /// Folders to put on PATH, relative to the app folder (empty = the app folder itself)
    pub path_dirs: Vec<PathBuf>,
}

pub fn url(manifest: &str) -> Result<String, String> {
    let (bucket, app) = manifest
        .split_once('/')
        .ok_or(format!("manifest '{manifest}' is not bucket/app"))?;
    let repo = match bucket {
        "main" => "Main",
        "extras" => "Extras",
        _ => return Err(format!("scoop bucket '{bucket}' is not supported")),
    };
    Ok(format!(
        "https://raw.githubusercontent.com/ScoopInstaller/{repo}/master/bucket/{app}.json"
    ))
}

pub fn parse(json: &str) -> Result<Plan, String> {
    let m: Value = serde_json::from_str(json).map_err(|e| format!("invalid manifest: {e}"))?;
    let arch = &m["architecture"]["64bit"];
    // architecture.64bit overrides the top-level field
    let field = |k: &str| if arch[k].is_null() { &m[k] } else { &arch[k] };

    let version = m["version"]
        .as_str()
        .ok_or("manifest has no version")?
        .to_string();

    let raw_url = one(field("url"), "url")?.ok_or("manifest has no url")?;
    if !raw_url.starts_with("https://") {
        return Err(format!("refusing non-https url {raw_url}"));
    }
    // scoop's url#/name.exe syntax renames the download
    let (url, file_name) = match raw_url.split_once("#/") {
        Some((url, name)) => (url, name),
        None => (
            raw_url,
            raw_url
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .split('?')
                .next()
                .unwrap_or_default(),
        ),
    };
    let file_name = plain_name(file_name)?;
    let lower = file_name.to_ascii_lowercase();
    let kind = if lower.ends_with(".zip") {
        Kind::Zip
    } else if lower.ends_with(".exe") {
        Kind::Exe
    } else {
        return Err(format!("download {file_name} is not a .zip or .exe"));
    };

    let hash = one(field("hash"), "hash")?.ok_or("manifest has no hash")?;
    let sha256 = hash
        .strip_prefix("sha256:")
        .unwrap_or(hash)
        .to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("hash {hash} is not a sha256"));
    }

    let extract_dir = one(field("extract_dir"), "extract_dir")?
        .map(rel_path)
        .transpose()?;

    let bins = strings_or_lists(field("bin"), "bin")?
        .into_iter()
        .map(|entry| match entry.as_slice() {
            [exe] => Ok(Bin {
                exe: rel_path(exe)?,
                alias: None,
            }),
            [exe, alias] => Ok(Bin {
                exe: rel_path(exe)?,
                alias: Some(plain_name(alias)?.to_string()),
            }),
            _ => Err(format!(
                "bin entry {entry:?} passes arguments, which is not supported"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut path_dirs: Vec<PathBuf> = Vec::new();
    let bin_dirs = bins
        .iter()
        .map(|b| Ok(b.exe.parent().unwrap_or(Path::new("")).to_path_buf()));
    let env_dirs = strings_or_lists(field("env_add_path"), "env_add_path")?
        .into_iter()
        .map(|e| match e.as_slice() {
            [dir] => rel_path(dir),
            _ => Err("env_add_path entries must be strings".to_string()),
        });
    for dir in bin_dirs.chain(env_dirs) {
        let dir = dir?;
        if !path_dirs.contains(&dir) {
            path_dirs.push(dir);
        }
    }

    Ok(Plan {
        version,
        url: url.to_string(),
        file_name: file_name.to_string(),
        kind,
        sha256,
        extract_dir,
        bins,
        path_dirs,
    })
}

/// A string, or an array holding exactly one string
fn one<'a>(v: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s)),
        Value::Array(a) if a.len() == 1 && a[0].is_string() => Ok(a[0].as_str()),
        _ => Err(format!("{name} must be a single string, got {v}")),
    }
}

/// bin and env_add_path: a string, or an array of strings and string arrays
fn strings_or_lists(v: &Value, name: &str) -> Result<Vec<Vec<String>>, String> {
    let as_list = |v: &Value| match v {
        Value::String(s) => Some(vec![s.clone()]),
        Value::Array(a) => a.iter().map(|s| s.as_str().map(String::from)).collect(),
        _ => None,
    };
    match v {
        Value::Null => Ok(vec![]),
        Value::String(s) => Ok(vec![vec![s.clone()]]),
        Value::Array(items) => items
            .iter()
            .map(|i| as_list(i).ok_or(format!("unexpected {name} entry {i}")))
            .collect(),
        _ => Err(format!("unexpected {name} {v}")),
    }
}

/// Manifests are remote data: keep every path they give inside the app folder
fn rel_path(s: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    // Manifests use Windows separators: reading \ as / gives the same result on every platform
    for c in Path::new(&s.replace('\\', "/")).components() {
        match c {
            // A : would be a drive or an NTFS alternate data stream
            Component::Normal(part) if !part.to_string_lossy().contains(':') => out.push(part),
            Component::CurDir => {}
            _ => return Err(format!("path '{s}' leaves the app folder")),
        }
    }
    Ok(out)
}

fn plain_name(s: &str) -> Result<&str, String> {
    if s.is_empty() || s == "." || s == ".." || s.contains(['/', '\\', ':']) {
        return Err(format!("'{s}' is not a plain file name"));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

    #[test]
    fn zip_with_arch_extract_dir_and_aliases() {
        let plan = parse(&format!(
            r#"{{
                "version": "1.2.3",
                "bin": ["bin\\tool.exe", ["bin\\tool.exe", "tl"], "other.exe"],
                "env_add_path": ".",
                "architecture": {{ "64bit": {{
                    "url": "https://example.com/tool-1.2.3-x64.zip",
                    "hash": "sha256:{HASH}",
                    "extract_dir": "tool-1.2.3"
                }} }}
            }}"#
        ))
        .unwrap();
        assert_eq!(plan.version, "1.2.3");
        assert_eq!(plan.kind, Kind::Zip);
        assert_eq!(plan.file_name, "tool-1.2.3-x64.zip");
        assert_eq!(plan.sha256, HASH.to_lowercase());
        assert_eq!(plan.extract_dir, Some(PathBuf::from("tool-1.2.3")));
        assert_eq!(
            plan.bins[1],
            Bin {
                exe: PathBuf::from("bin").join("tool.exe"),
                alias: Some("tl".into())
            }
        );
        assert_eq!(plan.path_dirs, vec![PathBuf::from("bin"), PathBuf::new()]);
    }

    #[test]
    fn exe_renamed_by_fragment() {
        let plan = parse(&format!(
            r#"{{ "version": "1.8", "url": ["https://example.com/jq-windows-amd64.exe#/jq.exe"], "hash": "{HASH}", "bin": "jq.exe" }}"#
        ))
        .unwrap();
        assert_eq!(plan.kind, Kind::Exe);
        assert_eq!(plan.url, "https://example.com/jq-windows-amd64.exe");
        assert_eq!(plan.file_name, "jq.exe");
        assert_eq!(plan.path_dirs, vec![PathBuf::new()]);
    }

    #[test]
    fn rejects_what_fwin_cannot_install_safely() {
        let with = |extra: &str| {
            parse(&format!(
                r#"{{ "version": "1", "url": "https://example.com/a.zip", "hash": "{HASH}" {extra} }}"#
            ))
        };
        assert!(with("").is_ok());
        assert!(with(r#", "bin": "..\\evil.exe""#).is_err());
        assert!(with(r#", "bin": "C:\\evil.exe""#).is_err());
        assert!(with(r#", "bin": "a.exe:hidden""#).is_err());
        assert!(with(r#", "bin": [["a.exe", "..\\evil"]]"#).is_err());
        assert!(with(r#", "bin": [["a.exe", "a", "--flag"]]"#).is_err());
        assert!(with(r#", "extract_dir": "../up""#).is_err());
        assert!(
            parse(r#"{ "version": "1", "url": "https://example.com/a.7z", "hash": "00" }"#)
                .is_err()
        );
        assert!(
            parse(&format!(
                r#"{{ "version": "1", "url": "http://example.com/a.zip", "hash": "{HASH}" }}"#
            ))
            .is_err()
        );
        assert!(
            parse(
                r#"{ "version": "1", "url": "https://example.com/a.zip", "hash": "sha512:abcd" }"#
            )
            .is_err()
        );
    }

    /// Resolves every catalog entry against the live scoop buckets. Run with: cargo test -- --ignored
    #[test]
    #[ignore = "needs network"]
    fn every_catalog_manifest_is_supported() {
        let http = crate::install::http_agent();
        let failures: Vec<String> = crate::catalog::load()
            .iter()
            .filter_map(|p| {
                let json = crate::install::get_string(&http, &url(&p.manifest).unwrap());
                json.and_then(|j| parse(&j))
                    .err()
                    .map(|e| format!("{}: {e}", p.manifest))
            })
            .collect();
        assert!(failures.is_empty(), "{failures:#?}");
    }
}
