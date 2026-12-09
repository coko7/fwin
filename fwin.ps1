#  _____           _     __        ___           _
# |  ___|   _  ___| | __ \ \      / (_)_ __   __| | _____      _____
# | |_ | | | |/ __| |/ /  \ \ /\ / /| | '_ \ / _` |/ _ \ \ /\ / / __|
# |  _|| |_| | (__|   <    \ V  V / | | | | | (_| | (_) \ V  V /\__ \
# |_|   \__,_|\___|_|\_\    \_/\_/  |_|_| |_|\__,_|\___/ \_/\_/ |___/
#
# "Windows sucks ass, lets fix it for good." ~ @me
#
# Bootstrap: downloads the fwin executable of its GitHub release into %LOCALAPPDATA%\fwin\bin,
# checks its hash and runs it. Afterwards, `fwin` works from any new shell.
#
#   irm https://fwin.lazyfreax.dev | iex
#
# With arguments (see fwin --help):
#
#   & ([scriptblock]::Create((irm https://fwin.lazyfreax.dev))) install --yes ripgrep fd
#
# Author: @coko7

# Own scope, so nothing set here leaks into the shell that runs this through iex.
# Errors are thrown rather than exiting: exit would close that shell.
& {
  $ErrorActionPreference = 'Stop'
  # Windows PowerShell 5.1 downloads many times slower while it draws a progress bar
  $ProgressPreference = 'SilentlyContinue'

  # AppLocker/WDAC force Constrained Language Mode, and would block fwin and the tools it installs anyway
  if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage')
  {
    throw 'This machine is locked down (PowerShell runs in Constrained Language Mode), fwin cannot install anything here.'
  }

  # Older Windows PowerShell defaults to TLS 1.0, which GitHub rejects. 3072 is Tls12.
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072

  # This script's own release, so the exe and its hash always come from the same release.
  # release-please bumps it.
  $version = '3.3.0' # x-release-please-version
  $base = "https://github.com/coko7/fwin/releases/download/v$version"
  $name = 'fwin-x86_64-pc-windows-msvc.exe'
  # fwin stays installed here and adds this folder to the user PATH itself. Running the one-liner again updates it.
  $bin = Join-Path $env:LOCALAPPDATA 'fwin\bin'
  $exe = Join-Path $bin 'fwin.exe'
  $download = "$exe.download"
  New-Item -ItemType Directory -Force -Path $bin | Out-Null
  try
  {
    Invoke-WebRequest -Uri "$base/$name" -OutFile $download -UseBasicParsing
    Invoke-WebRequest -Uri "$base/$name.sha256" -OutFile "$download.sha256" -UseBasicParsing
    $expected = (Get-Content -Raw -Path "$download.sha256").Trim().Split()[0]
    if ((Get-FileHash -Path $download -Algorithm SHA256).Hash -ne $expected)
    {
      throw "The downloaded $name does not match its published SHA256, not running it."
    }
    # The installed fwin is only replaced once the new one is verified
    Move-Item -Path $download -Destination $exe -Force
  } finally
  {
    Remove-Item -Path $download, "$download.sha256" -Force -ErrorAction SilentlyContinue
  }
  # Windows PowerShell 5.1 turns fwin's stderr into errors when the caller redirects it, which Stop makes fatal
  $ErrorActionPreference = 'Continue'
  # Without arguments, open the package picker
  if ($args.Count -eq 0) { & $exe install } else { & $exe @args }

  # Let this shell use the new tools right away: add the user PATH entries it is missing
  foreach ($dir in [Environment]::GetEnvironmentVariable('Path', 'User') -split ';')
  {
    $dir = [Environment]::ExpandEnvironmentVariables($dir)
    if ($dir -and ($env:Path -split ';') -notcontains $dir) { $env:Path += ";$dir" }
  }
} @args
