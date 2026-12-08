use crate::catalog::Package;
use crate::manifest::{self, Kind};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, thread};
use ureq::tls::{RootCerts, TlsConfig};

/// Written inside each app folder, so re-runs know its PATH folders without fetching the manifest again
const RECEIPT: &str = "fwin.json";

#[derive(Serialize, Deserialize)]
struct Receipt {
    version: String,
    /// Relative to the app folder
    path: Vec<PathBuf>,
}

pub trait Context<T> {
    fn ctx(self, what: impl Display) -> Result<T, String>;
}

impl<T, E: Display> Context<T> for Result<T, E> {
    fn ctx(self, what: impl Display) -> Result<T, String> {
        self.map_err(|e| format!("{what}: {e}"))
    }
}

pub fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        // Windows certificate store, so TLS-inspecting corporate proxies keep working
        .tls_config(
            TlsConfig::builder()
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .timeout_connect(Some(Duration::from_secs(30)))
        .user_agent(concat!("fwin/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

pub fn get_string(http: &ureq::Agent, url: &str) -> Result<String, String> {
    http.get(url)
        .call()
        .and_then(|mut r| r.body_mut().read_to_string())
        .ctx(url)
}

pub fn find_on_path(exe: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(exe))
        .find(|p| p.is_file())
}

/// Installs pkg into apps\<app> unless it is already there or on PATH. Returns the folders to put on PATH.
pub fn install(http: &ureq::Agent, apps: &Path, pkg: &Package) -> Result<Vec<PathBuf>, String> {
    let dir = apps.join(pkg.app());
    if dir.exists() {
        println!("{} is already installed, skipping.", pkg.name);
        let receipt = fs::read_to_string(dir.join(RECEIPT))
            .ctx(format!("{} has no {RECEIPT}", dir.display()))?;
        let receipt: Receipt = serde_json::from_str(&receipt).ctx(dir.join(RECEIPT).display())?;
        return Ok(receipt.path.iter().map(|p| join(&dir, p)).collect());
    }

    let plan = manifest::parse(&get_string(http, &manifest::url(&pkg.manifest)?)?)?;

    let exe = plan
        .bins
        .first()
        .and_then(|b| b.exe.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let exe = exe.or_else(|| {
        pkg.shell_init
            .as_ref()
            .map(|i| format!("{}.exe", i.command))
    });
    // shortcut: only searches this process's PATH, a stale session misses tools installed since it started
    if let Some(found) = exe.and_then(|e| find_on_path(&e)) {
        println!(
            "{} is already on PATH ({}), skipping.",
            pkg.name,
            found.display()
        );
        return Ok(vec![]);
    }

    println!("Installing {} {}...", pkg.name, plan.version);
    // Everything happens in a staging folder that is renamed into place at the end,
    // so a failed or interrupted install never leaves a half-installed app behind
    let staging = apps.join(format!("{}.tmp", pkg.app()));
    remove_dir(&staging)?;
    fs::create_dir_all(&staging).ctx(staging.display())?;

    let content = match plan.kind {
        Kind::Exe => {
            download(
                http,
                &plan.url,
                &plan.sha256,
                &staging.join(&plan.file_name),
            )?;
            staging.clone()
        }
        Kind::Zip => {
            let archive = apps.join(format!("{}.download", pkg.app()));
            let extracted = download(http, &plan.url, &plan.sha256, &archive)
                .and_then(|()| extract(&archive, &staging));
            let _ = fs::remove_file(&archive);
            extracted?;
            let content = plan
                .extract_dir
                .as_ref()
                .map_or(staging.clone(), |d| staging.join(d));
            if !content.is_dir() {
                return Err(format!(
                    "archive has no folder {}",
                    plan.extract_dir.unwrap_or_default().display()
                ));
            }
            content
        }
    };

    for bin in &plan.bins {
        let exe = content.join(&bin.exe);
        if !exe.is_file() {
            eprintln!(
                "warning: {} has no {}, skipping it",
                pkg.name,
                bin.exe.display()
            );
            continue;
        }
        if let Some(alias) = &bin.alias {
            let link = exe.with_file_name(format!("{alias}.exe"));
            if !link.exists() {
                fs::hard_link(&exe, &link).ctx(link.display())?;
            }
        }
    }

    let receipt = Receipt {
        version: plan.version,
        path: plan.path_dirs,
    };
    fs::write(
        content.join(RECEIPT),
        serde_json::to_string_pretty(&receipt).unwrap(),
    )
    .ctx(content.display())?;
    rename(&content, &dir).ctx(format!("move {} to {}", content.display(), dir.display()))?;
    remove_dir(&staging)?;

    Ok(receipt.path.iter().map(|p| join(&dir, p)).collect())
}

/// Joins without adding a trailing \ for the app folder itself
fn join(dir: &Path, rel: &Path) -> PathBuf {
    if rel.as_os_str().is_empty() {
        dir.to_path_buf()
    } else {
        dir.join(rel)
    }
}

fn download(http: &ureq::Agent, url: &str, sha256: &str, to: &Path) -> Result<(), String> {
    println!("  Downloading {url}");
    let mut body = http.get(url).call().ctx(url)?.into_body().into_reader();
    let mut file = File::create(to).ctx(to.display())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = body.read(&mut buf).ctx(url)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).ctx(to.display())?;
    }
    drop(file);

    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != sha256 {
        let _ = fs::remove_file(to);
        return Err(format!(
            "{url} does not match its manifest hash (expected {sha256}, got {actual})"
        ));
    }
    Ok(())
}

fn extract(archive: &Path, to: &Path) -> Result<(), String> {
    let file = File::open(archive).ctx(archive.display())?;
    // extract() keeps every entry inside `to`, see ZipFile::enclosed_name
    zip::ZipArchive::new(BufReader::new(file))
        .and_then(|mut z| z.extract(to))
        .ctx(format!("extract {}", archive.display()))
}

fn remove_dir(dir: &Path) -> Result<(), String> {
    match fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", dir.display())),
        _ => Ok(()),
    }
}

/// Antivirus scanners briefly lock freshly extracted files, which makes the rename fail with access denied
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    for attempt in 1.. {
        match fs::rename(from, to) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && attempt < 10 => {
                thread::sleep(Duration::from_millis(200 * attempt))
            }
            result => return result,
        }
    }
    unreachable!()
}
