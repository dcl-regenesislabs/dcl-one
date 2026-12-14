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
# nothing, so neither does the wrapper without asking. Like windoctor's own parser, the match is
# case-sensitive, and every argument after `install --yes` must be a [tools.<name>] key or `all`,
# so a typo or another flag asks first instead of installing and then failing on the name.
$toolNames = @([regex]::Matches($manifest, '(?m)^\[tools\.([^\]]+)\]') | ForEach-Object { $_.Groups[1].Value })
$installArgs = @($args | Select-Object -Skip 1)
$namedTools = @($installArgs | Where-Object { $_ -cne '--yes' })
$unknownTools = @($namedTools | Where-Object { $_ -cne 'all' -and $toolNames -cnotcontains $_ })
$assumeYes = $args.Count -gt 0 -and $args[0] -ceq 'install' -and $installArgs -ccontains '--yes' -and $namedTools.Count -gt 0 -and $unknownTools.Count -eq 0

# Whether an answer typed in a terminal reaches Read-Host: a console, or the pipe of an MSYS or
# Cygwin pseudo-terminal (Git Bash's MinTTY). This is the test windoctor.rs's confirmation makes
# (Rust's IsTerminal), so a piped answer is refused here too.
function Test-TerminalInput {
    if (-not [Console]::IsInputRedirected) { return $true }
    Add-Type -Namespace Windoctor -Name StandardInput -MemberDefinition @'
[DllImport("kernel32.dll")] static extern IntPtr GetStdHandle(int handle);
[DllImport("kernel32.dll")] static extern int GetFileType(IntPtr file);
[DllImport("kernel32.dll")] static extern bool GetFileInformationByHandleEx(IntPtr file, int infoClass, byte[] info, int size);
public static string PipeName() {
    IntPtr handle = GetStdHandle(-10);
    if (GetFileType(handle) != 3) return "";
    byte[] info = new byte[4 + 2 * 260];
    if (!GetFileInformationByHandleEx(handle, 2, info, info.Length)) return "";
    int length = Math.Min(BitConverter.ToInt32(info, 0), info.Length - 4);
    return length > 0 ? System.Text.Encoding.Unicode.GetString(info, 4, length) : "";
}
'@
    $name = ([Windoctor.StandardInput]::PipeName() -split '\\')[-1]
    return ($name.StartsWith('msys-') -or $name.StartsWith('cygwin-')) -and $name.Contains('-pty')
}

# What windoctor installed or changed, which `windoctor uninstall` undoes (windoctor.rs, Record).
$recordPath = Join-Path $env:LOCALAPPDATA 'dcl-one\windoctor-changes.txt'

# Installers save PATH for new processes only; this one takes the saved entries it lacks too.
function Update-ProcessPath {
    $entries = @($env:PATH -split ';' | Where-Object { $_ } | ForEach-Object { $_.TrimEnd('\') })
    foreach ($scope in 'Machine', 'User') {
        foreach ($entry in ([Environment]::GetEnvironmentVariable('Path', $scope) -split ';')) {
            if ($entry -and $entries -notcontains $entry.TrimEnd('\')) {
                $env:PATH = "$env:PATH;$entry"
                $entries += $entry.TrimEnd('\')
            }
        }
    }
}

function Add-Record([string] $Line) {
    New-Item -ItemType Directory -Force (Split-Path -Parent $recordPath) | Out-Null
    $text = if (Test-Path $recordPath) { '' } else { "# What windoctor installed or changed on this machine, oldest first; ``windoctor uninstall`` undoes it.`n" }
    [IO.File]::AppendAllText($recordPath, "$text$Line`n", (New-Object Text.UTF8Encoding $false))
}

function Install-Missing([string] $Tool, [string] $What, [string] $Command) {
    Write-Host "windoctor needs $What, which is not installed.`n  Command: $Command"
    if (-not $assumeYes) {
        if (-not (Test-TerminalInput)) {
            Write-Host '  Run it? no: stdin is not a terminal; with the command approved, run `make windoctor-install DEPS=rust-script YES=1` (tooling\windoctor.ps1 install rust-script --yes)'
            exit 1
        }
        if ((Read-Host 'Run it? [y/N]') -notmatch '^(y|yes)$') {
            [Console]::Error.WriteLine("windoctor: $What not installed")
            exit 1
        }
    }
    cmd /d /c $Command
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
    Add-Record "$Tool`tinstalled`t$(Get-ManifestString $Tool 'uninstall')"
    Update-ProcessPath
}

$rustScriptVersion = Get-ManifestString 'rust-script' 'version'
$installedRustScript = if (Get-Command rust-script -ErrorAction SilentlyContinue) { (rust-script --version) -split '\s+' | Select-Object -Last 1 }
if ($installedRustScript -ne $rustScriptVersion -and $args.Count -gt 0 -and $args[0] -ceq 'uninstall') {
    [Console]::Error.WriteLine("windoctor: uninstall runs on rust-script $rustScriptVersion, which is not installed; $recordPath lists what windoctor installed or changed")
    exit 1
}
if ($installedRustScript -ne $rustScriptVersion) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $component = Get-ManifestString 'msvc-build-tools' 'requires'
    if (-not ((Test-Path $vswhere) -and (& $vswhere -latest -products * -requires $component -property installationVersion))) {
        if ((Test-Path $vswhere) -and (& $vswhere -latest -products * -property installationVersion)) {
            [Console]::Error.WriteLine('windoctor: Visual Studio is installed without the C++ build tools; add Desktop development with C++ in the Visual Studio Installer')
            exit 1
        }
        Install-Missing 'msvc-build-tools' 'the Visual Studio C++ Build Tools (Rust links with them)' (Get-ManifestString 'msvc-build-tools' 'install')
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Install-Missing 'rustup' 'rustup' (Get-ManifestString 'rustup' 'install')
    }
    Install-Missing 'rust-script' "rust-script $rustScriptVersion" "cargo install rust-script --version $rustScriptVersion --locked"
}

& rust-script "$PSScriptRoot\windoctor.rs" @args
$exitCode = $LASTEXITCODE

# `uninstall` leaves the removal of rust-script and rustup, which it runs on, to this point: it
# confirmed them and wrote their commands here. One that fails goes back into the record.
$pendingPath = [IO.Path]::ChangeExtension($recordPath, 'pending')
if ($args.Count -gt 0 -and $args[0] -ceq 'uninstall' -and (Test-Path $pendingPath)) {
    foreach ($line in Get-Content $pendingPath) {
        if (-not $line -or $line.StartsWith('#')) { continue }
        $tool, $kind, $command = $line -split "`t", 3
        Write-Host "${tool}: $command"
        cmd /d /c $command
        if ($LASTEXITCODE) {
            [Console]::Error.WriteLine("windoctor: removing $tool failed; it stays in $recordPath")
            Add-Record $line
            $exitCode = 1
        }
    }
    Remove-Item $pendingPath
}
exit $exitCode
