# Runs windoctor.rs with the given arguments (`help` lists them). First installs, each after asking,
# what it needs to start: the Visual Studio C++ Build Tools, rustup and the rust-script version
# tooling/versions.toml pins. Windows only.
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') {
    [Console]::Error.WriteLine('windoctor is for Windows; on Linux and macOS use nix develop (docs/development.md)')
    exit 2
}
$env:DCL_ONE_ROOT = Split-Path -Parent $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$env:PATH = "$(Join-Path $cargoHome 'bin');$env:PATH"
$manifest = Get-Content -Raw "$PSScriptRoot\versions.toml"

# One string of a [tools.<name>] table, unescaped; the match stops at the table's end.
function Get-ManifestString([string] $Tool, [string] $Key) {
    $pattern = '(?m)^\[tools\.' + [regex]::Escape($Tool) + '\]\r?\n(?:(?!\[)[^\n]*\n)*?' + $Key + ' = "((?:[^"\\]|\\.)*)"'
    $value = [regex]::Match($manifest, $pattern).Groups[1].Value
    if (-not $value) {
        [Console]::Error.WriteLine("windoctor: tooling/versions.toml has no $Key in [tools.$Tool]")
        exit 2
    }
    return [regex]::Replace($value, '\\(.)', '$1')
}

# `install --yes` with tools named also answers these; with no tool named, windoctor installs
# nothing, so neither does the wrapper without asking.
$namedTools = @($args | Select-Object -Skip 1 | Where-Object { $_ -ne '--yes' })
$assumeYes = $args.Count -gt 0 -and $args[0] -eq 'install' -and $args -contains '--yes' -and $namedTools.Count -gt 0

function Install-Missing([string] $What, [string] $Command) {
    Write-Host "windoctor needs $What, which is not installed.`n  Command: $Command"
    if (-not $assumeYes -and (Read-Host 'Run it? [y/N]') -notmatch '^(y|yes)$') {
        [Console]::Error.WriteLine("windoctor: $What not installed")
        exit 1
    }
    Invoke-Expression $Command
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
}

$rustScriptVersion = Get-ManifestString 'rust-script' 'version'
$installedRustScript = if (Get-Command rust-script -ErrorAction SilentlyContinue) { (rust-script --version) -split '\s+' | Select-Object -Last 1 }
if ($installedRustScript -ne $rustScriptVersion) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $component = Get-ManifestString 'msvc-build-tools' 'requires'
    if (-not ((Test-Path $vswhere) -and (& $vswhere -latest -products * -requires $component -property installationVersion))) {
        if ((Test-Path $vswhere) -and (& $vswhere -latest -products * -property installationVersion)) {
            [Console]::Error.WriteLine('windoctor: Visual Studio is installed without the C++ build tools; add Desktop development with C++ in the Visual Studio Installer')
            exit 1
        }
        Install-Missing 'the Visual Studio C++ Build Tools (Rust links with them)' (Get-ManifestString 'msvc-build-tools' 'install')
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Install-Missing 'rustup' (Get-ManifestString 'rustup' 'install')
    }
    Install-Missing "rust-script $rustScriptVersion" "cargo install rust-script --version $rustScriptVersion --locked"
}

& rust-script "$PSScriptRoot\windoctor.rs" @args
exit $LASTEXITCODE
