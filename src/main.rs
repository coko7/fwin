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
// Outside Windows (development and tests), the registry PATH and Documents folder are stand-ins
#[cfg_attr(not(windows), path = "sys_dev.rs")]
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
  fwin install [NAME...]  install the named packages, or pick them in a list
  fwin list               show the available packages
  fwin -h, --help         show this help
  fwin -V, --version      show the version

Aliases: i and ins for install, l and ls for list.

Install options:
  --all      install every package
  -y, --yes  do not ask for confirmation (required without a terminal)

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
    // Always set on Windows. Outside Windows, only install needs it, so --help and list still work.
    let root = env::var_os("LOCALAPPDATA").map(|local| PathBuf::from(local).join("fwin"));
    // fwin.ps1 installs fwin here: keep it on PATH so `fwin` works in new shells.
    // Before parsing arguments, so a first run with only --help or --version does it too.
    let bin = root.as_ref().map(|root| root.join("bin"));
    if let Some(bin) = bin.filter(|bin| bin.join("fwin.exe").is_file()) {
        match sys::add_to_user_path(&[bin]) {
            Ok(added) => added
                .iter()
                .for_each(|d| eprintln!("Added {d} to your user PATH")),
            Err(e) => eprintln!("warning: could not add fwin to your user PATH: {e}"),
        }
    }

    let (yes, all, names) = match parse(env::args().skip(1))? {
        Command::Help => {
            print!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
        Command::Version => {
            println!("fwin {}", env!("CARGO_PKG_VERSION"));
            return Ok(ExitCode::SUCCESS);
        }
        Command::List => {
            // Sorted here, not in packages.jsonc: its order is the order of the profile snippets
            let mut catalog = catalog::load();
            catalog.sort_by_key(|p| p.app().to_lowercase());
            catalog
                .iter()
                .for_each(|p| println!("{:<15} {}", p.app(), p.description));
            return Ok(ExitCode::SUCCESS);
        }
        Command::Install { yes, all, names } => (yes, all, names),
    };
    let root = root.ok_or("LOCALAPPDATA is not set")?;

    let catalog = catalog::load();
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
                "unknown package(s): {}, see fwin list",
                unknown.join(", ")
            ));
        }
        catalog
            .iter()
            .filter(|p| names.iter().any(|n| p.matches(n)))
            .collect()
    } else if interactive {
        let mut options: Vec<&Package> = catalog.iter().collect();
        options.sort_by_key(|p| p.name.to_lowercase());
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
            "no terminal to pick packages in: pass package names (see fwin list) or --all, with --yes"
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

#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    List,
    Install {
        yes: bool,
        all: bool,
        names: Vec<String>,
    },
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut command = match args.next().as_deref() {
        None | Some("-h" | "--help") => return Ok(Command::Help),
        Some("-V" | "--version") => return Ok(Command::Version),
        Some("l" | "ls" | "list") => Command::List,
        Some("i" | "ins" | "install") => Command::Install {
            yes: false,
            all: false,
            names: Vec::new(),
        },
        Some(other) => return Err(format!("unknown command {other}, see fwin --help")),
    };
    for arg in args {
        match (&mut command, arg.as_str()) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            (Command::Install { yes, .. }, "-y" | "--yes") => *yes = true,
            (Command::Install { all, .. }, "--all") => *all = true,
            (Command::Install { names, .. }, name) if !name.starts_with('-') => {
                names.push(name.to_string())
            }
            _ => return Err(format!("unexpected argument {arg}, see fwin --help")),
        }
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_str(args: &str) -> Result<Command, String> {
        parse(args.split_whitespace().map(String::from))
    }

    fn install(yes: bool, all: bool, names: &[&str]) -> Result<Command, String> {
        let names = names.iter().map(|n| n.to_string()).collect();
        Ok(Command::Install { yes, all, names })
    }

    #[test]
    fn parses_commands_and_aliases() {
        assert_eq!(parse_str(""), Ok(Command::Help));
        assert_eq!(parse_str("-V"), Ok(Command::Version));
        for list in ["l", "ls", "list"] {
            assert_eq!(parse_str(list), Ok(Command::List));
        }
        for cmd in ["i", "ins", "install"] {
            assert_eq!(parse_str(cmd), install(false, false, &[]));
            assert_eq!(
                parse_str(&format!("{cmd} -y rg fd")),
                install(true, false, &["rg", "fd"])
            );
        }
        assert_eq!(parse_str("install --all --yes"), install(true, true, &[]));
        assert_eq!(parse_str("install --help"), Ok(Command::Help));
    }

    #[test]
    fn rejects_what_it_does_not_know() {
        for args in [
            "rg",
            "--yes install",
            "list rg",
            "list --yes",
            "install --nope",
        ] {
            assert!(parse_str(args).is_err(), "{args} should be rejected");
        }
    }
}
