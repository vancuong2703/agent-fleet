param(
    [ValidateSet('build', 'test', 'run', 'check')][string]$Action = 'run',
    [string]$DataDirectory = '',
    [switch]$Demo,
    [switch]$Release,
    [ValidateRange(0, 1024)][int]$Jobs = 0,
    [string]$Package = '',
    [string]$Bin = '',
    [switch]$Workspace,
    [switch]$UseLld
)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$toolchainRoot = $repo
if (!(Test-Path -LiteralPath (Join-Path $toolchainRoot '.tmp\rust-portable\toolchain\bin\cargo.exe'))) {
    if ($env:FLEET_RUST_ROOT -and (Test-Path -LiteralPath (Join-Path $env:FLEET_RUST_ROOT '.tmp\rust-portable\toolchain\bin\cargo.exe'))) {
        $toolchainRoot = $env:FLEET_RUST_ROOT
    } else {
        # Linked worktrees store a `.git` file (`gitdir: <main>/.git/worktrees/<id>`).
        # Parse it directly so headless runners without `git` on PATH still resolve `.tmp/rust-portable`.
        $dotGit = Join-Path $repo '.git'
        if (Test-Path -LiteralPath $dotGit -PathType Leaf) {
            $gitLine = Get-Content -LiteralPath $dotGit -TotalCount 1 -ErrorAction SilentlyContinue
            if ($gitLine -match '^\s*gitdir:\s*(.+?)\s*$') {
                $gitDir = $matches[1].Trim()
                if (![IO.Path]::IsPathRooted($gitDir)) { $gitDir = Join-Path $repo $gitDir }
                $gitDir = [IO.Path]::GetFullPath($gitDir)
                $parentDir = Split-Path -Parent $gitDir
                if ((Split-Path -Leaf $parentDir) -eq 'worktrees') {
                    $candidate = Split-Path -Parent (Split-Path -Parent $parentDir)
                    if (Test-Path -LiteralPath (Join-Path $candidate '.tmp\rust-portable\toolchain\bin\cargo.exe')) {
                        $toolchainRoot = $candidate
                    }
                }
            }
        }
        if ($toolchainRoot -eq $repo -and (Get-Command git -ErrorAction SilentlyContinue)) {
            $commonDir = (& git -C $repo rev-parse --git-common-dir 2>$null | Select-Object -First 1)
            if ($LASTEXITCODE -eq 0 -and $commonDir) {
                $resolvedCommon = if ([IO.Path]::IsPathRooted($commonDir)) { $commonDir } else { Join-Path $repo $commonDir }
                $candidate = [IO.Path]::GetFullPath((Join-Path ([IO.Path]::GetFullPath($resolvedCommon)) '..'))
                if (Test-Path -LiteralPath (Join-Path $candidate '.tmp\rust-portable\toolchain\bin\cargo.exe')) {
                    $toolchainRoot = $candidate
                }
            }
        }
    }
}
$portableBin = Join-Path $toolchainRoot '.tmp\rust-portable\toolchain\bin'
$oldPath = $env:PATH
$oldCargo = $env:CARGO_HOME
$oldLib = $env:LIB
$oldLinker = $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
try {
    if (Test-Path -LiteralPath (Join-Path $portableBin 'cargo.exe')) { $env:PATH = "$portableBin;$env:PATH" }
    if (!(Get-Command cargo -ErrorAction SilentlyContinue)) { throw 'Rust/Cargo is missing. See native-slint/README.md.' }
    if (!$env:CARGO_HOME -and (Test-Path -LiteralPath (Join-Path $toolchainRoot '.tmp\rust-portable\cargo-home'))) {
        $env:CARGO_HOME = Join-Path $toolchainRoot '.tmp\rust-portable\cargo-home'
    }
    if ($UseLld) {
        $lldPath = Join-Path $toolchainRoot '.tmp\rust-portable\toolchain\lib\rustlib\x86_64-pc-windows-msvc\bin\rust-lld.exe'
        if (!(Test-Path -LiteralPath $lldPath)) {
            $sysroot = (& rustc --print sysroot 2>$null | Select-Object -First 1)
            if ($sysroot) {
                $lldPath = Join-Path $sysroot.Trim() 'lib\rustlib\x86_64-pc-windows-msvc\bin\rust-lld.exe'
            }
        }
        if (!(Test-Path -LiteralPath $lldPath)) {
            throw "rust-lld.exe not found ($lldPath); cannot use -UseLld."
        }
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $lldPath
    }
    if (!$env:LIB) {
        # Some VS installations ship only the OneCore CRT. Scope discovery to this process.
        $crt = Get-ChildItem "${env:ProgramFiles}\Microsoft Visual Studio" -Filter msvcrt.lib -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.Directory.Name -eq 'x64' } | Select-Object -First 1
        $sdkRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\Lib"
        $sdk = Get-ChildItem $sdkRoot -Directory -ErrorAction SilentlyContinue | Sort-Object Name -Descending | Select-Object -First 1
        if ($crt -and $sdk) { $env:LIB = "$($crt.DirectoryName);$($sdk.FullName)\ucrt\x64;$($sdk.FullName)\um\x64" }
    }
    $cargoArgs = @($Action, '--manifest-path', (Join-Path $repo 'native-slint\Cargo.toml'), '--locked')
    if ($Jobs -gt 0) { $cargoArgs += @('--jobs', "$Jobs") }
    if ($Release) { $cargoArgs += '--release' }

    $hasPackage = -not [string]::IsNullOrWhiteSpace($Package)
    $hasBin = -not [string]::IsNullOrWhiteSpace($Bin)
    if ($Action -eq 'run') {
        if ($Workspace) { throw 'Cannot combine -Workspace with -Action run.' }
        if ($hasPackage) {
            $cargoArgs += @('-p', $Package)
        } elseif ($hasBin) {
            $binPackages = @{
                'agent-fleet-slint' = 'agent-fleet-slint'
                'agent-fleet-core'  = 'agent-fleet-core'
                'fleet'             = 'fleet-cli'
            }
            if ($binPackages.ContainsKey($Bin)) {
                $cargoArgs += @('-p', $binPackages[$Bin])
            }
        }
        if ($hasBin) { $cargoArgs += @('--bin', $Bin) }
        $cargoArgs += '--'
        if ($Demo) { $cargoArgs += '--demo' }
        if ($DataDirectory) { $cargoArgs += @('--data-dir', $DataDirectory) }
    } else {
        if ($Workspace -or (-not $hasPackage -and -not $hasBin)) {
            $cargoArgs += '--workspace'
            if ($Action -eq 'build' -and -not $hasPackage -and -not $hasBin) {
                $cargoArgs += '--bins'
            }
        }
        if ($hasPackage) { $cargoArgs += @('-p', $Package) }
        if ($hasBin) {
            if (-not $hasPackage -and -not $Workspace) {
                $cargoArgs += '--workspace'
            }
            $cargoArgs += @('--bin', $Bin)
        }
    }
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo $Action failed ($LASTEXITCODE)" }
} finally {
    $env:PATH = $oldPath
    $env:CARGO_HOME = $oldCargo
    $env:LIB = $oldLib
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $oldLinker
}
