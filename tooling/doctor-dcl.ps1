# Runs doctor-dcl.rs with the given arguments (`help` lists them). When rust-script is missing,
# installs it after asking, and installs rustup and cargo first when they are missing too.
# Windows PowerShell 5.1 and PowerShell 7 on Windows, macOS and Linux.
$ErrorActionPreference = 'Stop'

$here = $PSScriptRoot
$env:DCL_ONE_ROOT = Split-Path -Parent $here
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$cargoBin = Join-Path $cargoHome 'bin'
$separator = [System.IO.Path]::PathSeparator

function Confirm-Step([string] $Reason, [string] $Command) {
    Write-Host $Reason
    Write-Host "  Command: $Command"
    $answer = Read-Host 'Run it? [y/N]'
    return $answer -match '^(y|yes)$'
}

function Test-Command([string] $Name) {
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}

if ((Test-Path $cargoBin) -and -not (($env:PATH -split [regex]::Escape($separator)) -contains $cargoBin)) {
    $env:PATH = "$cargoBin$separator$env:PATH"
}

# The rust-script version tooling/versions.toml pins.
$manifest = Get-Content -Raw (Join-Path $here 'versions.toml')
$rustScriptVersion = [regex]::Match($manifest, '(?ms)^\[tools\.rust-script\]\r?$.*?^version = "([^"]+)"').Groups[1].Value
if (-not $rustScriptVersion) {
    [Console]::Error.WriteLine('doctor-dcl: tooling/versions.toml names no rust-script version')
    exit 1
}

if (-not (Test-Command 'rust-script')) {
    if (-not (Test-Command 'cargo')) {
        $onWindows = [System.Environment]::OSVersion.Platform -eq 'Win32NT'
        $rustupInstall = if ($onWindows) {
            'winget install --id Rustlang.Rustup -e'
        } else {
            "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y"
        }
        if ($onWindows) {
            Write-Host 'Rust on Windows links with the Visual Studio C++ Build Tools; without them, install them first:'
            Write-Host '  winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
        }
        if (-not (Confirm-Step 'doctor-dcl needs rust-script, which needs cargo; rustup and cargo are not installed.' $rustupInstall)) {
            [Console]::Error.WriteLine('doctor-dcl: rustup not installed; see https://rustup.rs')
            exit 1
        }
        if ($onWindows) {
            winget install --id Rustlang.Rustup -e
        } else {
            sh -c $rustupInstall
        }
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $env:PATH = "$cargoBin$separator$env:PATH"
        if (-not (Test-Command 'cargo')) {
            [Console]::Error.WriteLine('doctor-dcl: cargo is still not on PATH; open a new shell and run this again')
            exit 1
        }
    }
    if (-not (Confirm-Step 'doctor-dcl needs rust-script, which is not installed.' "cargo install rust-script --version $rustScriptVersion --locked")) {
        [Console]::Error.WriteLine('doctor-dcl: rust-script not installed')
        exit 1
    }
    cargo install rust-script --version $rustScriptVersion --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

& rust-script (Join-Path $here 'doctor-dcl.rs') @args
exit $LASTEXITCODE
