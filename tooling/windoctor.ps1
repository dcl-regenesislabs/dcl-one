# Runs windoctor.rs with the given arguments (`help` lists them). When rust-script is missing,
# installs it after asking, with the Visual Studio C++ Build Tools and rustup first when they are
# missing too. Windows only: Linux and macOS use the Nix development shells (nix develop).
$ErrorActionPreference = 'Stop'

if ([System.Environment]::OSVersion.Platform -ne 'Win32NT') {
    [Console]::Error.WriteLine('windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)')
    exit 2
}

$here = $PSScriptRoot
$env:DCL_ONE_ROOT = Split-Path -Parent $here
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$cargoBin = Join-Path $cargoHome 'bin'

function Confirm-Step([string] $Reason, [string] $Command) {
    Write-Host $Reason
    Write-Host "  Command: $Command"
    $answer = Read-Host 'Run it? [y/N]'
    return $answer -match '^(y|yes)$'
}

function Test-Command([string] $Name) {
    return [bool](Get-Command $Name -ErrorAction SilentlyContinue)
}

# Whether a Visual Studio installation (Build Tools included) has the C++ tools Rust links with.
function Test-BuildTools {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path $vswhere)) { return $false }
    $found = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion
    return [bool]$found
}

if ((Test-Path $cargoBin) -and -not (($env:PATH -split ';') -contains $cargoBin)) {
    $env:PATH = "$cargoBin;$env:PATH"
}

# The rust-script version tooling/versions.toml pins.
$manifest = Get-Content -Raw (Join-Path $here 'versions.toml')
$rustScriptVersion = [regex]::Match($manifest, '(?ms)^\[tools\.rust-script\]\r?$.*?^version = "([^"]+)"').Groups[1].Value
if (-not $rustScriptVersion) {
    [Console]::Error.WriteLine('windoctor: tooling/versions.toml names no rust-script version')
    exit 1
}

if (-not (Test-Command 'rust-script')) {
    if (-not (Test-BuildTools)) {
        $buildTools = 'winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"'
        if (-not (Confirm-Step 'windoctor needs rust-script, which Rust builds with the Visual Studio C++ Build Tools; they are not installed.' $buildTools)) {
            [Console]::Error.WriteLine('windoctor: the C++ Build Tools are not installed')
            exit 1
        }
        winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override '--quiet --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended'
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
    if (-not (Test-Command 'cargo')) {
        $rustupInstall = 'winget install --id Rustlang.Rustup -e'
        if (-not (Confirm-Step 'windoctor needs rust-script, which needs cargo; rustup and cargo are not installed.' $rustupInstall)) {
            [Console]::Error.WriteLine('windoctor: rustup not installed; see https://rustup.rs')
            exit 1
        }
        winget install --id Rustlang.Rustup -e
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        $env:PATH = "$cargoBin;$env:PATH"
        if (-not (Test-Command 'cargo')) {
            [Console]::Error.WriteLine('windoctor: cargo is still not on PATH; open a new shell and run this again')
            exit 1
        }
    }
    if (-not (Confirm-Step 'windoctor needs rust-script, which is not installed.' "cargo install rust-script --version $rustScriptVersion --locked")) {
        [Console]::Error.WriteLine('windoctor: rust-script not installed')
        exit 1
    }
    cargo install rust-script --version $rustScriptVersion --locked
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

& rust-script (Join-Path $here 'windoctor.rs') @args
exit $LASTEXITCODE
