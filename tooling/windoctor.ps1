# Runs windoctor.rs with the given arguments (`help` lists them). First installs, each after asking,
# what it needs to start: the Visual Studio C++ Build Tools, rustup and rust-script. Windows only.
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') {
    [Console]::Error.WriteLine('windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)')
    exit 2
}
$env:DCL_ONE_ROOT = Split-Path -Parent $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:PATH = "$(Join-Path $cargoHome 'bin');$env:PATH"

# Prints the command, runs it after a yes, and stops the script on a no or a failure.
function Install-Missing([string] $What, [string] $Command) {
    Write-Host "windoctor needs $What, which is not installed.`n  Command: $Command"
    if ((Read-Host 'Run it? [y/N]') -notmatch '^(y|yes)$') {
        [Console]::Error.WriteLine("windoctor: $What not installed")
        exit 1
    }
    Invoke-Expression $Command
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}

if (-not (Get-Command rust-script -ErrorAction SilentlyContinue)) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not ((Test-Path $vswhere) -and (& $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion))) {
        Install-Missing 'the Visual Studio C++ Build Tools (Rust links with them)' 'winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Install-Missing 'rustup' 'winget install --id Rustlang.Rustup -e'
    }
    # The rust-script version tooling/versions.toml pins.
    $version = [regex]::Match((Get-Content -Raw "$PSScriptRoot\versions.toml"), '(?ms)^\[tools\.rust-script\]\r?$.*?^version = "([^"]+)"').Groups[1].Value
    Install-Missing 'rust-script' "cargo install rust-script --version $version --locked"
}

& rust-script "$PSScriptRoot\windoctor.rs" @args
exit $LASTEXITCODE
