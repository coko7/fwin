//  _____           _     __        ___           _
// |  ___|   _  ___| | __ \ \      / (_)_ __   __| | _____      _____
// | |_ | | | |/ __| |/ /  \ \ /\ / /| | '_ \ / _` |/ _ \ \ /\ / / __|
// |  _|| |_| | (__|   <    \ V  V / | | | | | (_| | (_) \ V  V /\__ \
// |_|   \__,_|\___|_|\_\    \_/\_/  |_|_| |_|\__,_|\___/ \_/\_/ |___/
//
// "Windows sucks ass, lets fix it for good." ~ @me
//
// Author: @coko7

mod catalog;
mod install;
mod manifest;
mod profile;
mod sys;

use catalog::Package;
use inquire::InquireError;
use install::Context;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::{env, fs, io};

const HELP: &str = r"fwin: installs decent CLI tools on Windows, no package manager needed.

Usage:
  fwin                  pick packages interactively
  fwin [--yes] NAME...  install the named packages (see --list)
  fwin --all [--yes]    install every package
  fwin --list           show the available packages

Options:
  -y, --yes      do not ask for confirmation (required without a terminal)
  -h, --help     show this help
  -V, --version  show the version

Tools go to %LOCALAPPDATA%\fwin\apps, and each one gets an entry in your user PATH.
";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode, String> {
    let local = env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    let root = PathBuf::from(local).join("fwin");
    // fwin.ps1 installs fwin here: keep it on PATH so `fwin` works in new shells.
    // Before parsing arguments, so a first run with only --help or --version does it too.
    let bin = root.join("bin");
    if bin.join("fwin.exe").is_file() {
        match sys::add_to_user_path(&[bin]) {
            Ok(added) => added
                .iter()
                .for_each(|d| eprintln!("Added {d} to your user PATH")),
            Err(e) => eprintln!("warning: could not add fwin to your user PATH: {e}"),
        }
    }

    let (mut yes, mut all, mut list, mut names) = (false, false, false, Vec::new());
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "-y" | "--yes" => yes = true,
            "--all" => all = true,
            "--list" => list = true,
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            "-V" | "--version" => {
                println!("fwin {}", env!("CARGO_PKG_VERSION"));
                return Ok(ExitCode::SUCCESS);
            }
            s if s.starts_with('-') => return Err(format!("unknown option {s}, see --help")),
            _ => names.push(arg),
        }
    }

    let catalog = catalog::load();
    if list {
        catalog
            .iter()
            .for_each(|p| println!("{:<15} {}", p.app(), p.description));
        return Ok(ExitCode::SUCCESS);
    }

    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let selected: Vec<&Package> = if all {
        if !names.is_empty() {
            return Err("pass either --all or package names, not both".into());
        }
        catalog.iter().collect()
    } else if !names.is_empty() {
        let unknown: Vec<&str> = names
            .iter()
            .filter(|n| !catalog.iter().any(|p| p.matches(n)))
            .map(|n| n.as_str())
            .collect();
        if !unknown.is_empty() {
            return Err(format!(
                "unknown package(s): {}, see --list",
                unknown.join(", ")
            ));
        }
        catalog
            .iter()
            .filter(|p| names.iter().any(|n| p.matches(n)))
            .collect()
    } else if interactive {
        let options = catalog.iter().collect();
        match inquire::MultiSelect::new("Select packages to install:", options)
            .with_page_size(15)
            .prompt()
        {
            Ok(picked) => picked,
            Err(InquireError::OperationCanceled) => vec![],
            Err(e) => return prompt_error(e),
        }
    } else {
        return Err(
            "no terminal to pick packages in: pass package names (see --list) or --all, with --yes"
                .into(),
        );
    };

    if selected.is_empty() {
        println!("No package selected, nothing to do.");
        return Ok(ExitCode::SUCCESS);
    }

    if !yes {
        if !interactive {
            return Err("no terminal to confirm in: pass --yes".into());
        }
        println!("\nAbout to install:");
        selected.iter().for_each(|p| println!("  - {}", p.name));
        if !confirm("Proceed?")? {
            println!("Aborted.");
            return Ok(ExitCode::SUCCESS);
        }
    }

    let apps = root.join("apps");
    fs::create_dir_all(&apps).ctx(apps.display())?;

    let http = install::http_agent();
    let mut path_dirs = Vec::new();
    let mut failed = Vec::new();
    for pkg in &selected {
        match install::install(&http, &apps, pkg) {
            Ok(dirs) => path_dirs.extend(dirs),
            Err(e) => {
                eprintln!("error: could not install {}: {e}", pkg.name);
                failed.push(pkg.name.as_str());
            }
        }
    }

    let added = sys::add_to_user_path(&path_dirs).ctx("update user PATH")?;
    if !added.is_empty() {
        println!("\nAdded to your user PATH:");
        added.iter().for_each(|d| println!("  {d}"));
    }

    // The whole catalog, so integrations of tools installed earlier (by fwin or not) are kept
    let with_init: Vec<&Package> = catalog
        .iter()
        .filter(|p| {
            p.shell_init.as_ref().is_some_and(|i| {
                apps.join(p.app()).is_dir()
                    || install::find_on_path(&format!("{}.exe", i.command)).is_some()
            })
        })
        .collect();
    if !with_init.is_empty()
        && (yes
            || confirm(
                "Set up shell integrations (starship, zoxide, ...) in your PowerShell profiles?",
            )?)
    {
        profile::update(
            &sys::documents_dir().ctx("PowerShell profiles")?,
            &profile::block(&with_init),
        )?;
    }

    if !failed.is_empty() {
        eprintln!("\nFailed: {}", failed.join(", "));
        return Ok(ExitCode::FAILURE);
    }
    println!("\nOpen a new shell to use them.");
    println!("🚀 Congratulations. Your Windows dev setup is now a tiny bit better ✨");
    println!("🐧 Don't forget to switch over to Linux when you get a chance 👋");
    Ok(ExitCode::SUCCESS)
}

fn confirm(question: &str) -> Result<bool, String> {
    match inquire::Confirm::new(question).with_default(true).prompt() {
        Ok(answer) => Ok(answer),
        Err(InquireError::OperationCanceled) => Ok(false),
        Err(e) => prompt_error(e),
    }
}

fn prompt_error<T>(e: InquireError) -> Result<T, String> {
    if let InquireError::OperationInterrupted = e {
        // Ctrl+C
        std::process::exit(130);
    }
    Err(e.to_string())
}
