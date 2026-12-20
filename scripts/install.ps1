<#
.SYNOPSIS
Install atelier on this machine, then run `atelier setup`.

.DESCRIPTION
Installs the five binaries (ledger, issues, gates, atelier, atelier-view)
with cargo, from this checkout when the script is run from one, else from
the git repository. Then runs `atelier setup`, which installs jj, git-bug
and gitleaks with mise and saves the machine id and default harness
(docs/atelier-spec.md, "setup").

Before that it makes sure mise is there: if it is missing it is installed
with winget, and mise's shims directory is added to your user PATH, so
the tools it installs can be found. -NoInstall skips both, and setup's
own installs.

Needs: Rust (https://rustup.rs) with a C compiler (the MSVC build tools),
and git. Works in Windows PowerShell 5.1 and PowerShell 7.

.EXAMPLE
scripts\install.ps1 -MachineId desk -Harness claude-code-default

.EXAMPLE
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/davidmarcombes/atelier/main/scripts/install.ps1))) -MachineId desk -Harness claude-code-default

.EXAMPLE
scripts\install.ps1 -DryRun
#>
[CmdletBinding()]
param(
    # This machine's ledger id ([a-z0-9-]), saved for `atelier init`.
    [string]$MachineId,
    # Default harness profile for `atelier run`.
    [string]$Harness,
    # Default model, used with that harness.
    [string]$Model,
    # Install nothing but atelier's own binaries; only report the rest.
    [switch]$NoInstall,
    # Print what would run and change nothing.
    [switch]$DryRun,
    # Where to install from when not run from a checkout.
    [string]$Repository = 'https://github.com/davidmarcombes/atelier'
)

$ErrorActionPreference = 'Stop'
$Crates = @('ledger', 'issues', 'gates', 'atelier', 'viewer')

function Write-Step([string]$Text) { Write-Host "== $Text" }

function Invoke-Native([string]$Program, [string[]]$Arguments) {
    $shown = (@($Program) + $Arguments) -join ' '
    if ($DryRun) { Write-Host "would run: $shown"; return }
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "``$shown`` failed with exit code $LASTEXITCODE" }
}

function Test-Program([string]$Name) {
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}

# Put a directory at the front of this session's PATH, and of the user's
# PATH when -Persist is given; nothing if it is already there.
function Add-ToPath([string]$Dir, [switch]$Persist) {
    if (-not (($env:PATH -split ';') -contains $Dir)) { $env:PATH = "$Dir;$env:PATH" }
    if (-not $Persist) { return }
    $user = [Environment]::GetEnvironmentVariable('PATH', 'User')
    if ($null -eq $user) { $user = '' }
    if (($user -split ';') -contains $Dir) { return }
    if ($DryRun) { Write-Host "would add $Dir to your user PATH"; return }
    [Environment]::SetEnvironmentVariable('PATH', (@($Dir, $user) | Where-Object { $_ }) -join ';', 'User')
    Write-Host "added $Dir to your user PATH (new terminals pick it up)"
}

# 1. What has to be there already.
$missing = @()
if (-not (Test-Program 'cargo')) { $missing += 'cargo: install Rust from https://rustup.rs (with the MSVC build tools)' }
if (-not (Test-Program 'git')) { $missing += 'git: https://git-scm.com/downloads (or: winget install Git.Git)' }
if ($missing.Count -gt 0) {
    Write-Error ("missing prerequisites:`n  " + ($missing -join "`n  "))
    exit 1
}

# 2. mise, and its shims on PATH.
if (-not (Test-Program 'mise')) {
    if ($NoInstall) {
        Write-Warning 'mise is not installed; atelier setup will report what it would have installed with it'
    } elseif (Test-Program 'winget') {
        Write-Step 'winget install jdx.mise'
        Invoke-Native 'winget' @('install', '--id', 'jdx.mise', '-e', '--accept-source-agreements', '--accept-package-agreements', '--disable-interactivity')
        # winget changed the user PATH; this session needs it too.
        $env:PATH = [Environment]::GetEnvironmentVariable('PATH', 'User') + ';' + [Environment]::GetEnvironmentVariable('PATH', 'Machine')
    } else {
        Write-Warning 'mise is not installed and winget is not available: install mise (https://mise.jdx.dev/getting-started.html), then re-run'
    }
}
if (-not $NoInstall) {
    $data = $env:MISE_DATA_DIR
    if (-not $data) { $data = Join-Path $env:LOCALAPPDATA 'mise' }
    Add-ToPath (Join-Path $data 'shims') -Persist
}

# 3. atelier's binaries.
$checkout = $null
if ($PSScriptRoot) {
    $root = Split-Path -Parent $PSScriptRoot
    if (Test-Path (Join-Path $root 'crates\atelier\Cargo.toml')) { $checkout = $root }
}
if ($checkout) {
    foreach ($crate in $Crates) {
        Write-Step "cargo install $crate (from $checkout)"
        Invoke-Native 'cargo' @('install', '--locked', '--quiet', '--path', (Join-Path $checkout "crates\$crate"))
    }
} else {
    Write-Step "cargo install from $Repository"
    Invoke-Native 'cargo' (@('install', '--locked', '--quiet', '--git', $Repository) + $Crates)
}
$cargoHome = $env:CARGO_HOME
if (-not $cargoHome) { $cargoHome = Join-Path $env:USERPROFILE '.cargo' }
Add-ToPath (Join-Path $cargoHome 'bin')
if (-not $DryRun -and -not (Test-Program 'atelier')) {
    Write-Error "installed, but atelier isn't on PATH: add $cargoHome\bin to PATH, then run atelier setup"
    exit 1
}

# 4. atelier setup does the rest.
$setup = @('setup', '--format', 'human')
if ($DryRun) { $setup += '--dry-run' }
if ($NoInstall) { $setup += '--no-install' }
if ($MachineId) { $setup += @('--machine-id', $MachineId) }
if ($Harness) { $setup += @('--harness', $Harness) }
if ($Model) { $setup += @('--model', $Model) }
Write-Step ('atelier ' + ($setup -join ' '))
if ($DryRun -and -not (Test-Program 'atelier')) {
    Write-Host 'would run it after installing'
    exit 0
}
& atelier @setup
exit $LASTEXITCODE
