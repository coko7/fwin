use crate::catalog::Package;
use crate::manifest::{self, Kind, Plan};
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
pub struct Receipt {
    pub version: String,
    /// Relative to the app folder
    pub path: Vec<PathBuf>,
}

/// The receipt of the app installed in `dir`
pub fn receipt(dir: &Path) -> Result<Receipt, String> {
    let file = dir.join(RECEIPT);
    let json = fs::read_to_string(&file).ctx(format!("{} has no {RECEIPT}", dir.display()))?;
    serde_json::from_str(&json).ctx(file.display())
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
    get(http, url)?.body_mut().read_to_string().ctx(url)
}

/// GET that waits and retries when the server rate limits (HTTP 429), as raw.githubusercontent.com does
// shortcut: ignores Retry-After (ureq drops the response on error statuses), read it if fixed waits fall short
fn get(http: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    for wait in [1, 2, 4, 8] {
        match http.get(url).call() {
            Err(ureq::Error::StatusCode(429)) => {
                eprintln!("  {url} is rate limited, retrying in {wait}s");
                thread::sleep(Duration::from_secs(wait));
            }
            result => return result.ctx(url),
        }
    }
    http.get(url).call().ctx(url)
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
        return Ok(receipt(&dir)?.path.iter().map(|p| join(&dir, p)).collect());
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
    let (content, path) = stage(http, apps, pkg, plan)?;
    put_in_place(apps, pkg, &content)?;
    Ok(path.iter().map(|p| join(&dir, p)).collect())
}

/// The installed version and the plan of the manifest's version, if they differ
pub fn check(
    http: &ureq::Agent,
    apps: &Path,
    pkg: &Package,
) -> Result<Option<(String, Plan)>, String> {
    let installed = receipt(&apps.join(pkg.app())).map_or("?".into(), |r| r.version);
    let plan = manifest::parse(&get_string(http, &manifest::url(&pkg.manifest)?)?)?;
    // Scoop manifests only move forward, so any other version is newer
    Ok((plan.version != installed).then_some((installed, plan)))
}

/// Replaces apps\<app> with the version in `plan`. Returns the PATH folders of the old and the new version.
pub fn upgrade(
    http: &ureq::Agent,
    apps: &Path,
    pkg: &Package,
    plan: Plan,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let dir = apps.join(pkg.app());
    // Checked before downloading: the old folder cannot be deleted while a program in it runs, see uninstall
    if let Some(file) = in_use(&dir) {
        return Err(format!("{} is in use, close it and retry", file.display()));
    }
    let old = path_dirs(&dir);
    println!("Upgrading {} to {}...", pkg.name, plan.version);
    let (content, path) = stage(http, apps, pkg, plan)?;
    put_in_place(apps, pkg, &content)?;
    Ok((old, path.iter().map(|p| join(&dir, p)).collect()))
}

/// Downloads and unpacks `plan` into apps\<app>.tmp, with its receipt.
/// Returns the folder to move into place, and the PATH folders relative to it.
fn stage(
    http: &ureq::Agent,
    apps: &Path,
    pkg: &Package,
    plan: Plan,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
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
    Ok((content, receipt.path))
}

/// Moves the staged `content` to apps\<app>, swapping out the version already there, if any
fn put_in_place(apps: &Path, pkg: &Package, content: &Path) -> Result<(), String> {
    let dir = apps.join(pkg.app());
    let old = apps.join(format!("{}.old", pkg.app()));
    let replace = dir.exists();
    if replace {
        remove_dir(&old)?;
        rename(&dir, &old).ctx(format!("move {}", dir.display()))?;
    }
    if let Err(e) = rename(content, &dir) {
        // Put the old version back, so a failed upgrade leaves a working app
        if replace {
            let _ = rename(&old, &dir);
        }
        return Err(format!(
            "move {} to {}: {e}",
            content.display(),
            dir.display()
        ));
    }
    if replace && let Err(e) = remove_dir(&old) {
        eprintln!("warning: could not delete {e}");
    }
    remove_dir(&apps.join(format!("{}.tmp", pkg.app())))
}

/// The PATH folders of the app in `dir`, from its receipt.
/// Without a readable receipt, the app folder itself is the only one fwin can know of.
fn path_dirs(dir: &Path) -> Vec<PathBuf> {
    match receipt(dir) {
        Ok(r) => r.path.iter().map(|p| join(dir, p)).collect(),
        Err(_) => vec![dir.to_path_buf()],
    }
}

/// Removes apps\<app>. Returns the folders to take off PATH.
pub fn uninstall(apps: &Path, pkg: &Package) -> Result<Vec<PathBuf>, String> {
    let dir = apps.join(pkg.app());
    let path_dirs = path_dirs(&dir);
    // Windows lets a folder be moved while a program in it runs, but not deleted: check first, so nothing is half deleted
    if let Some(file) = in_use(&dir) {
        return Err(format!("{} is in use, close it and retry", file.display()));
    }
    // Moved aside first, so a file opened in the meantime cannot leave a half deleted app in place
    let trash = apps.join(format!("{}.rm", pkg.app()));
    remove_dir(&trash)?;
    rename(&dir, &trash).ctx(format!("move {}", dir.display()))?;
    if let Err(e) = remove_dir(&trash) {
        eprintln!("warning: could not delete {e}");
    }
    Ok(path_dirs)
}

/// The first file under `dir` that a running program holds, such as its exe or a loaded DLL
fn in_use(dir: &Path) -> Option<PathBuf> {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return in_use(&path);
        }
        let err = fs::OpenOptions::new().write(true).open(&path).err()?;
        // Read-only files fail with access denied instead, which is no sign of use
        (err.raw_os_error() == Some(ERROR_SHARING_VIOLATION)).then_some(path)
    })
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
    let mut body = get(http, url)?.into_body().into_reader();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uninstall_returns_receipt_path_dirs_and_removes_the_folder() {
        let apps = env::temp_dir().join(format!("fwin-test-uninstall-{}", std::process::id()));
        let catalog = crate::catalog::load();
        let (with, without) = (&catalog[0], &catalog[1]);
        for pkg in [with, without] {
            fs::create_dir_all(apps.join(pkg.app()).join("bin")).unwrap();
        }
        fs::write(
            apps.join(with.app()).join(RECEIPT),
            r#"{"version": "1.0", "path": ["bin"]}"#,
        )
        .unwrap();

        assert_eq!(
            uninstall(&apps, with),
            Ok(vec![apps.join(with.app()).join("bin")])
        );
        assert_eq!(
            uninstall(&apps, without),
            Ok(vec![apps.join(without.app())])
        );
        assert_eq!(fs::read_dir(&apps).unwrap().count(), 0);
        fs::remove_dir(&apps).unwrap();
    }

    #[test]
    fn get_retries_when_rate_limited() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for status in ["429 Too Many Requests", "200 OK"] {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]);
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                )
                .unwrap();
            }
        });
        assert_eq!(get_string(&http_agent(), &url), Ok("ok".to_string()));
        server.join().unwrap();
    }

    #[test]
    fn put_in_place_swaps_out_the_old_version() {
        let apps = env::temp_dir().join(format!("fwin-test-swap-{}", std::process::id()));
        let pkg = &crate::catalog::load()[0];
        let content = apps.join(format!("{}.tmp", pkg.app())).join("extracted");
        fs::create_dir_all(apps.join(pkg.app())).unwrap();
        fs::write(apps.join(pkg.app()).join("old.txt"), "").unwrap();
        fs::create_dir_all(&content).unwrap();
        fs::write(content.join("new.txt"), "").unwrap();

        put_in_place(&apps, pkg, &content).unwrap();
        let left: Vec<_> = fs::read_dir(apps.join(pkg.app()))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["new.txt"]);
        assert_eq!(
            fs::read_dir(&apps).unwrap().count(),
            1,
            "no .old or .tmp left"
        );
        fs::remove_dir_all(&apps).unwrap();
    }
}
