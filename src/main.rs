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
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs, io};

const HELP: &str = r"fwin: installs decent CLI tools on Windows, no package manager needed.

Usage:
  fwin install [NAME...]    install the named packages, or pick them in a list
  fwin uninstall [NAME...]  uninstall the named packages, or pick them in a list
  fwin upgrade [NAME...]    upgrade the named packages, or all of them, if outdated
  fwin list                 show the available packages
  fwin -h, --help           show this help
  fwin -V, --version        show the version

Aliases: i and ins for install, rm and remove for uninstall, up for upgrade, l and ls for list.

Install, uninstall and upgrade options:
  --all      install every package (install only)
  -y, --yes  do not ask for confirmation (required without a terminal)

List options:
  -i, --installed  show only the packages fwin installed, with their version
  -o, --outdated   show only the packages fwin installed that have a new version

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
        Command::List {
            installed: false,
            outdated: false,
        } => {
            // Sorted here, not in packages.jsonc: its order is the order of the profile snippets
            let mut catalog = catalog::load();
            catalog.sort_by_key(|p| p.app().to_lowercase());
            catalog
                .iter()
                .for_each(|p| println!("{:<15} {}", p.app(), p.description));
            return Ok(ExitCode::SUCCESS);
        }
        Command::List { outdated: true, .. } => {
            let apps = root.ok_or("LOCALAPPDATA is not set")?.join("apps");
            let mut catalog = catalog::load();
            catalog.sort_by_key(|p| p.app().to_lowercase());
            let installed: Vec<&Package> = catalog
                .iter()
                .filter(|p| apps.join(p.app()).is_dir())
                .collect();
            let (found, failed) = outdated(&install::http_agent(), &apps, &installed);
            if installed.is_empty() {
                println!("No package installed by fwin.");
            } else if found.is_empty() && failed.is_empty() {
                println!("Everything is up to date.");
            }
            for (p, old, plan) in &found {
                println!("{:<15} {old} -> {}", p.app(), plan.version);
            }
            return Ok(if failed.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            });
        }
        Command::List {
            installed: true, ..
        } => {
            let apps = root.ok_or("LOCALAPPDATA is not set")?.join("apps");
            let mut catalog = catalog::load();
            catalog.sort_by_key(|p| p.app().to_lowercase());
            let installed: Vec<&Package> = catalog
                .iter()
                .filter(|p| apps.join(p.app()).is_dir())
                .collect();
            if installed.is_empty() {
                println!("No package installed by fwin.");
            }
            for p in installed {
                let version =
                    install::receipt(&apps.join(p.app())).map_or("?".into(), |r| r.version);
                println!("{:<15} {version}", p.app());
            }
            return Ok(ExitCode::SUCCESS);
        }
        Command::Uninstall { yes, names } => {
            return uninstall(&root.ok_or("LOCALAPPDATA is not set")?, yes, &names);
        }
        Command::Upgrade { yes, names } => {
            return upgrade(&root.ok_or("LOCALAPPDATA is not set")?, yes, &names);
        }
        Command::Install { yes, all, names } => (yes, all, names),
    };
    let root = root.ok_or("LOCALAPPDATA is not set")?;
    let apps = root.join("apps");

    let catalog = catalog::load();
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let selected: Vec<&Package> = if all {
        if !names.is_empty() {
            return Err("pass either --all or package names, not both".into());
        }
        catalog.iter().collect()
    } else if !names.is_empty() {
        by_name(&catalog, &names)?
    } else if interactive {
        // Picking an installed package only skips it, but it stays listed so the catalog looks complete
        let label = |p: &Package| match install::receipt(&apps.join(p.app())) {
            Ok(r) => format!("{p} (installed {})", r.version),
            Err(_) if apps.join(p.app()).is_dir() => format!("{p} (installed)"),
            Err(_) => p.to_string(),
        };
        pick(
            "Select packages to install:",
            catalog.iter().collect(),
            label,
        )?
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

    if !approve("install", &names_of(&selected), yes, interactive)? {
        println!("Aborted.");
        return Ok(ExitCode::SUCCESS);
    }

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

fn uninstall(root: &Path, yes: bool, names: &[String]) -> Result<ExitCode, String> {
    let apps = root.join("apps");
    let catalog = catalog::load();
    let installed = |p: &&Package| apps.join(p.app()).is_dir();
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let selected: Vec<&Package> = if !names.is_empty() {
        let (selected, others): (Vec<&Package>, _) =
            by_name(&catalog, names)?.into_iter().partition(installed);
        // Installed some other way (scoop, winget, by hand) or not at all: not fwin's to remove
        others
            .iter()
            .for_each(|p| println!("{} was not installed by fwin, leaving it alone.", p.name));
        selected
    } else if interactive {
        pick(
            "Select packages to uninstall:",
            catalog.iter().filter(installed).collect(),
            Package::to_string,
        )?
    } else {
        return Err(
            "no terminal to pick packages in: pass package names (see fwin list --installed), with --yes"
                .into(),
        );
    };

    if selected.is_empty() {
        println!("Nothing to uninstall.");
        return Ok(ExitCode::SUCCESS);
    }
    if !approve("uninstall", &names_of(&selected), yes, interactive)? {
        println!("Aborted.");
        return Ok(ExitCode::SUCCESS);
    }

    let mut path_dirs = Vec::new();
    let mut failed = Vec::new();
    for pkg in &selected {
        match install::uninstall(&apps, pkg) {
            Ok(dirs) => {
                println!("Uninstalled {}.", pkg.name);
                path_dirs.extend(dirs);
            }
            Err(e) => {
                eprintln!("error: could not uninstall {}: {e}", pkg.name);
                failed.push(pkg.name.as_str());
            }
        }
    }

    let removed = sys::remove_from_user_path(&path_dirs).ctx("update user PATH")?;
    if !removed.is_empty() {
        println!("\nRemoved from your user PATH:");
        removed.iter().for_each(|d| println!("  {d}"));
    }

    if !failed.is_empty() {
        eprintln!("\nFailed: {}", failed.join(", "));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn upgrade(root: &Path, yes: bool, names: &[String]) -> Result<ExitCode, String> {
    let apps = root.join("apps");
    let catalog = catalog::load();
    let installed = |p: &&Package| apps.join(p.app()).is_dir();
    let candidates: Vec<&Package> = if names.is_empty() {
        catalog.iter().filter(installed).collect()
    } else {
        let (selected, others): (Vec<&Package>, _) =
            by_name(&catalog, names)?.into_iter().partition(installed);
        others
            .iter()
            .for_each(|p| println!("{} was not installed by fwin, leaving it alone.", p.name));
        selected
    };
    if candidates.is_empty() {
        println!("Nothing to upgrade.");
        return Ok(ExitCode::SUCCESS);
    }

    let http = install::http_agent();
    let (found, mut failed) = outdated(&http, &apps, &candidates);
    if found.is_empty() && failed.is_empty() {
        println!("Everything is up to date.");
        return Ok(ExitCode::SUCCESS);
    }
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    let lines: Vec<String> = found
        .iter()
        .map(|(p, old, plan)| format!("{} {old} -> {}", p.name, plan.version))
        .collect();
    if !found.is_empty() && !approve("upgrade", &lines, yes, interactive)? {
        println!("Aborted.");
        return Ok(ExitCode::SUCCESS);
    }

    let mut stale = Vec::new();
    let mut path_dirs = Vec::new();
    for (pkg, _, plan) in found {
        match install::upgrade(&http, &apps, pkg, plan) {
            Ok((old, new)) => {
                stale.extend(old.into_iter().filter(|d| !new.contains(d)));
                path_dirs.extend(new);
            }
            Err(e) => {
                eprintln!("error: could not upgrade {}: {e}", pkg.name);
                failed.push(pkg.name.as_str());
            }
        }
    }

    // A new version can put other folders on PATH than the old one
    let removed = sys::remove_from_user_path(&stale).ctx("update user PATH")?;
    if !removed.is_empty() {
        println!("\nRemoved from your user PATH:");
        removed.iter().for_each(|d| println!("  {d}"));
    }
    let added = sys::add_to_user_path(&path_dirs).ctx("update user PATH")?;
    if !added.is_empty() {
        println!("\nAdded to your user PATH:");
        added.iter().for_each(|d| println!("  {d}"));
    }

    if !failed.is_empty() {
        eprintln!("\nFailed: {}", failed.join(", "));
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

/// The packages whose manifest has another version than the installed one, with the installed version and
/// the new plan. Also returns the packages that could not be checked.
fn outdated<'a>(
    http: &ureq::Agent,
    apps: &Path,
    pkgs: &[&'a Package],
) -> (Vec<(&'a Package, String, manifest::Plan)>, Vec<&'a str>) {
    let mut found = Vec::new();
    let mut failed = Vec::new();
    for pkg in pkgs {
        match install::check(http, apps, pkg) {
            Ok(Some((old, plan))) => found.push((*pkg, old, plan)),
            Ok(None) => {}
            Err(e) => {
                eprintln!("error: could not check {}: {e}", pkg.name);
                failed.push(pkg.name.as_str());
            }
        }
    }
    (found, failed)
}

fn names_of(pkgs: &[&Package]) -> Vec<String> {
    pkgs.iter().map(|p| p.name.clone()).collect()
}

/// The catalog packages matching `names`, in catalog order
fn by_name<'a>(catalog: &'a [Package], names: &[String]) -> Result<Vec<&'a Package>, String> {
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
    Ok(catalog
        .iter()
        .filter(|p| names.iter().any(|n| p.matches(n)))
        .collect())
}

/// Lets the user pick among `options`, each shown as `label` gives it
fn pick<'a>(
    prompt: &str,
    mut options: Vec<&'a Package>,
    label: impl Fn(&Package) -> String,
) -> Result<Vec<&'a Package>, String> {
    if options.is_empty() {
        return Ok(options);
    }
    options.sort_by_key(|p| p.name.to_lowercase());
    let labels = options.iter().map(|p| label(p)).collect();
    match inquire::MultiSelect::new(prompt, labels)
        .with_page_size(15)
        .raw_prompt()
    {
        Ok(picked) => Ok(picked.iter().map(|o| options[o.index]).collect()),
        Err(InquireError::OperationCanceled) => Ok(vec![]),
        Err(e) => prompt_error(e),
    }
}

/// Shows what is about to happen and asks, unless --yes
fn approve(verb: &str, items: &[String], yes: bool, interactive: bool) -> Result<bool, String> {
    if yes {
        return Ok(true);
    }
    if !interactive {
        return Err("no terminal to confirm in: pass --yes".into());
    }
    println!("\nAbout to {verb}:");
    items.iter().for_each(|i| println!("  - {i}"));
    confirm("Proceed?")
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
    List {
        installed: bool,
        outdated: bool,
    },
    Install {
        yes: bool,
        all: bool,
        names: Vec<String>,
    },
    Uninstall {
        yes: bool,
        names: Vec<String>,
    },
    Upgrade {
        yes: bool,
        names: Vec<String>,
    },
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut command = match args.next().as_deref() {
        None | Some("-h" | "--help") => return Ok(Command::Help),
        Some("-V" | "--version") => return Ok(Command::Version),
        Some("l" | "ls" | "list") => Command::List {
            installed: false,
            outdated: false,
        },
        Some("i" | "ins" | "install") => Command::Install {
            yes: false,
            all: false,
            names: Vec::new(),
        },
        Some("rm" | "remove" | "uninstall") => Command::Uninstall {
            yes: false,
            names: Vec::new(),
        },
        Some("up" | "upgrade") => Command::Upgrade {
            yes: false,
            names: Vec::new(),
        },
        Some(other) => return Err(format!("unknown command {other}, see fwin --help")),
    };
    for arg in args {
        match (&mut command, arg.as_str()) {
            (_, "-h" | "--help") => return Ok(Command::Help),
            (
                Command::Install { yes, .. }
                | Command::Uninstall { yes, .. }
                | Command::Upgrade { yes, .. },
                "-y" | "--yes",
            ) => *yes = true,
            (Command::Install { all, .. }, "--all") => *all = true,
            (Command::List { installed, .. }, "-i" | "--installed") => *installed = true,
            (Command::List { outdated, .. }, "-o" | "--outdated") => *outdated = true,
            (
                Command::Install { names, .. }
                | Command::Uninstall { names, .. }
                | Command::Upgrade { names, .. },
                name,
            ) if !name.starts_with('-') => names.push(name.to_string()),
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
        let list = |installed, outdated| {
            Ok(Command::List {
                installed,
                outdated,
            })
        };
        for cmd in ["l", "ls", "list"] {
            assert_eq!(parse_str(cmd), list(false, false));
        }
        for flag in ["-i", "--installed"] {
            assert_eq!(parse_str(&format!("ls {flag}")), list(true, false));
        }
        for flag in ["-o", "--outdated"] {
            assert_eq!(parse_str(&format!("ls {flag}")), list(false, true));
        }
        let rg_fd = || vec!["rg".to_string(), "fd".to_string()];
        for cmd in ["rm", "remove", "uninstall"] {
            assert_eq!(
                parse_str(&format!("{cmd} -y rg fd")),
                Ok(Command::Uninstall {
                    yes: true,
                    names: rg_fd()
                })
            );
        }
        for cmd in ["up", "upgrade"] {
            assert_eq!(
                parse_str(cmd),
                Ok(Command::Upgrade {
                    yes: false,
                    names: vec![]
                })
            );
            assert_eq!(
                parse_str(&format!("{cmd} rg fd --yes")),
                Ok(Command::Upgrade {
                    yes: true,
                    names: rg_fd()
                })
            );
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
            "list --installed rg",
            "install --nope",
            "uninstall --all",
            "upgrade --all",
            "install --installed",
            "upgrade --outdated",
        ] {
            assert!(parse_str(args).is_err(), "{args} should be rejected");
        }
    }
}
