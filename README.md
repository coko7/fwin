<div align="center">

# 🤬 f-win

A handy script to "*fix*" Windows by installing decent CLIs and apps.

</div>

![](./tux-smashing-with-the-foss-wrench.png)

<p align="center">
    <img src="https://img.shields.io/badge/Patience_when_using_Windows-0%25-orange" alt="My amount of patience with Windows (0%)">
    <img src="https://img.shields.io/badge/Owns_a_MS_punching_bag-YES-green" alt="I own a MS punching bag">
    <img src="https://img.shields.io/badge/Favorite_Windows_feature-Uninstall-blue" alt="Uninstalling Windows is my favorite feature">
</p>

## 🤔 Why?

> Because I love **Windows** from the bottom of my heart 🩵.
>
> *~said nobody*

## 🛠️  Setup / Usage

Run it with one command:

```ps1
irm "https://fwin.lazyfreax.dev" | iex
```

> [!NOTE]
> [fwin.lazyfreax.dev](https://fwin.lazyfreax.dev) is just a redirect to the `fwin.ps1` of the latest release.
> If you do not trust it, feel free to use the command below instead:

```ps1
irm "https://github.com/coko7/fwin/releases/latest/download/fwin.ps1" | iex
```

That script is a small bootstrap: it downloads the `fwin` executable from the latest release into
`%LOCALAPPDATA%\fwin\bin`, checks its SHA256 and runs it. Pick your tools in the list (type to filter, space to select,
enter to confirm). Run the same command again to update `fwin`.

`fwin` stays on your `PATH` afterwards. No terminal (e.g. a remote command) or no time for questions? Pass arguments,
see `fwin --help` and `fwin list`:

```ps1
fwin install --yes ripgrep fd bat
# or, before fwin is installed:
& ([scriptblock]::Create((irm "https://fwin.lazyfreax.dev"))) install --yes ripgrep fd bat
```

### What it does

- Needs **Windows 10 / Windows Server 2016** or newer ([older?](#windows-older-than-10--server-2016)), no admin rights, and **no package manager**: no winget, no scoop.
- Download URLs and hashes come from [scoop's manifests](https://github.com/ScoopInstaller/Main), so they stay up to date,
  but fwin downloads, verifies and unpacks everything itself.
- Tools go to `%LOCALAPPDATA%\fwin\apps\<tool>`, and each one gets an entry in your user `PATH`.
- Tools already on your `PATH` are skipped, so nothing gets installed twice.
- Optionally sets up shell integrations (starship, zoxide, ...) in a managed block of your PowerShell profiles.

`fwin list --installed` (or `-i`) shows the tools fwin installed, and `fwin uninstall <tool>` removes one (folder and `PATH` entry).
`fwin list --outdated` (or `-o`) shows which of them have a new version, and `fwin upgrade` upgrades them.
Tools fwin skipped because they were already on your `PATH` are left alone.
To uninstall fwin itself, delete `%LOCALAPPDATA%\fwin` and its entries in your user `PATH`.

## 🐛 Issues

### Windows older than 10 / Server 2016

`fwin` does not run there. The last PowerShell version of fwin (which installs through winget or scoop) is frozen
under the `pwsh-final` tag and still works on older machines:

```ps1
irm "https://raw.githubusercontent.com/coko7/fwin/pwsh-final/fwin.ps1" | iex
```

It is no longer maintained.

### Could not create SSL/TLS secure channel

Older Windows PowerShell (e.g. on Windows Server) does not enable TLS 1.2 by default, which GitHub requires.
The script enables it for its own downloads, but the command fetching the script itself runs before that.
In this case, enable TLS 1.2 in the same command:

```ps1
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072; irm "https://fwin.lazyfreax.dev" | iex
```

### Behind a proxy

fwin uses the proxy from `HTTPS_PROXY` / `ALL_PROXY`, or else the system proxy (Internet Options).
It trusts the Windows certificate store, so TLS-inspecting corporate proxies work too.

### Constrained Language Mode

The bootstrap refuses to run when PowerShell is locked down by AppLocker/WDAC: those policies would block fwin and every tool it installs anyway.

## 🧑‍💻 Development

`packages.jsonc` is the catalog, embedded in the executable at build time. Each entry points to a scoop manifest (`main/<app>`).

```sh
cargo test -- --include-ignored  # also checks every catalog entry against the live scoop manifests
```

fwin also builds on Linux, for development. There it writes nothing outside `$LOCALAPPDATA`, which has to be set:
apps go to `$LOCALAPPDATA/fwin/apps`, PowerShell profiles to `$LOCALAPPDATA/Documents`, and no `PATH` is changed.

```sh
LOCALAPPDATA=/tmp/fwin-test cargo run -- install --yes ripgrep neovim
```

Releases are automated with [release-please](https://github.com/googleapis/release-please): conventional commits
merged into `main` update a release PR, and merging that PR builds and publishes the release (`fwin.ps1`, the
executable and its SHA256). The one-liner always runs the `fwin.ps1` of the latest release, so merging into `main`
alone changes nothing for users.

## 🚀 Better alternatives

For a more complete solution in the same spirit, check out: [ctt/winutil](https://github.com/ChrisTitusTech/winutil).
It's way better and has many customizations options beyond just installing apps and CLIs.

`fwin` is **my personal** installation script to setup all the tools I need in one command.
