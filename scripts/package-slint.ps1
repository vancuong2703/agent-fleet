param(
    [switch]$SkipBuild,
    [switch]$Fast
)
$ErrorActionPreference = 'Stop'
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
if (!$SkipBuild) {
    & (Join-Path $PSScriptRoot 'slint-preview.ps1') -Action build -Release -Workspace
}
$manifest = Join-Path $repo 'native-slint\Cargo.toml'
$targetRoot = if ($env:CARGO_TARGET_DIR) {
    if ([IO.Path]::IsPathRooted($env:CARGO_TARGET_DIR)) { $env:CARGO_TARGET_DIR } else { Join-Path $repo $env:CARGO_TARGET_DIR }
} else {
    Join-Path $repo 'native-slint\target'
}
$binary = Join-Path $targetRoot 'release\agent-fleet-slint.exe'
$coreBinary = Join-Path $targetRoot 'release\agent-fleet-core.exe'
$fleetBinary = Join-Path $targetRoot 'release\fleet.exe'
if (!(Test-Path -LiteralPath $binary)) { throw "Build the Slint release first ($binary missing)" }
if (!(Test-Path -LiteralPath $coreBinary)) { throw "Build agent-fleet-core release first ($coreBinary missing)" }
if (!(Test-Path -LiteralPath $fleetBinary)) { throw "Build fleet CLI release first ($fleetBinary missing)" }
$toolchainRoot = $repo
if (!(Test-Path -LiteralPath (Join-Path $toolchainRoot '.tmp\rust-portable\toolchain\bin\cargo.exe'))) {
    if ($env:FLEET_RUST_ROOT -and (Test-Path -LiteralPath (Join-Path $env:FLEET_RUST_ROOT '.tmp\rust-portable\toolchain\bin\cargo.exe'))) {
        $toolchainRoot = $env:FLEET_RUST_ROOT
    } else {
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
    }
}
$oldPath = $env:PATH
$oldCargo = $env:CARGO_HOME
try {
    $portableBin = Join-Path $toolchainRoot '.tmp\rust-portable\toolchain\bin'
    if (Test-Path -LiteralPath (Join-Path $portableBin 'cargo.exe')) { $env:PATH = "$portableBin;$env:PATH" }
    if (!$env:CARGO_HOME -and (Test-Path -LiteralPath (Join-Path $toolchainRoot '.tmp\rust-portable\cargo-home'))) {
        $env:CARGO_HOME = Join-Path $toolchainRoot '.tmp\rust-portable\cargo-home'
    }
    $metadataText = & cargo metadata --manifest-path $manifest --format-version 1 --filter-platform x86_64-pc-windows-msvc --locked --offline
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed' }
    $metadata = $metadataText | ConvertFrom-Json
    $package = $metadata.packages | Where-Object name -eq 'agent-fleet-slint' | Select-Object -First 1
    if (!$package) { throw 'agent-fleet-slint package not found in cargo metadata' }
    $output = Join-Path $repo "dist\AgentFleetSlint-$($package.version)"
    New-Item -ItemType Directory -Force -Path $output | Out-Null
    Copy-Item -LiteralPath $binary -Destination (Join-Path $output 'AgentFleetSlint.exe') -Force
    Copy-Item -LiteralPath $coreBinary -Destination (Join-Path $output 'agent-fleet-core.exe') -Force
    Copy-Item -LiteralPath $fleetBinary -Destination (Join-Path $output 'fleet.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repo 'native-slint\README.md') -Destination $output -Force
    Set-Content -LiteralPath (Join-Path $output 'Demo.cmd') -Encoding Ascii -Value '@echo off', '"%~dp0AgentFleetSlint.exe" --demo'
    $tree = & cargo tree --manifest-path $manifest --workspace --locked --offline --target x86_64-pc-windows-msvc --edges normal --prefix none --format '{p}'
    if ($LASTEXITCODE -ne 0) { throw 'Cargo dependency tree failed' }
    $used = @{}
    foreach ($entry in $tree) {
        if ($entry -match '^(\S+) v(\S+)') { $used["$($Matches[1])@$($Matches[2])"] = $true }
    }
    $workspaceIds = @{}
    foreach ($memberId in $metadata.workspace_members) { $workspaceIds[$memberId] = $true }
    $localNames = @('agent-fleet-slint', 'agent-fleet-core', 'fleet-cli', 'fleet-slint-ui')
    $licensesRoot = Join-Path $output 'licenses'
    $licensesRootExists = Test-Path -LiteralPath $licensesRoot
    $fallbackNotice = Join-Path $repo 'README.md'
    if (!(Test-Path -LiteralPath $fallbackNotice)) { $fallbackNotice = Join-Path $repo 'native-slint\README.md' }
    $inventory = @()
    foreach ($dependency in $metadata.packages) {
        if (!$used.ContainsKey("$($dependency.name)@$($dependency.version)")) { continue }
        $isLocal = $workspaceIds.ContainsKey($dependency.id) -or ($localNames -contains $dependency.name)
        $license = if ($dependency.license) { $dependency.license } elseif ($isLocal) { 'ISC' } else { $dependency.license }
        $inventory += [PSCustomObject]@{ name = $dependency.name; version = $dependency.version; license = $license; repository = $dependency.repository }
        $destination = Join-Path $licensesRoot "$($dependency.name)-$($dependency.version)"
        if ($Fast -and $licensesRootExists -and (Test-Path -LiteralPath $destination)) { continue }
        $source = Split-Path $dependency.manifest_path
        $notices = @(Get-ChildItem -LiteralPath $source -Force | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|AUTHORS)' })
        New-Item -ItemType Directory -Force -Path $destination | Out-Null
        if ($notices.Count -gt 0) {
            foreach ($notice in $notices) { Copy-Item -LiteralPath $notice.FullName -Destination $destination -Recurse -Force }
        } elseif ($isLocal -and (Test-Path -LiteralPath $fallbackNotice)) {
            Copy-Item -LiteralPath $fallbackNotice -Destination $destination -Force
        }
    }
    $utf8NoBom = New-Object System.Text.UTF8Encoding $false
    [IO.File]::WriteAllText((Join-Path $output 'dependencies.json'), (ConvertTo-Json -InputObject @($inventory) -Depth 5), $utf8NoBom)
    if ($Fast) {
        Get-Item -LiteralPath (Join-Path $output 'AgentFleetSlint.exe'), (Join-Path $output 'agent-fleet-core.exe'), (Join-Path $output 'fleet.exe') | Select-Object FullName, Length
    } else {
        # Registry archives can use Unix epoch timestamps, outside ZIP's 1980+ range.
        Get-ChildItem -LiteralPath $output -Recurse -File | Where-Object { $_.LastWriteTime.Year -lt 1980 } |
            ForEach-Object { $_.LastWriteTime = [datetime]'1980-01-01' }
        $zip = "$output-win-x64.zip"
        Compress-Archive -LiteralPath $output -DestinationPath $zip -Force
        Get-Item -LiteralPath (Join-Path $output 'AgentFleetSlint.exe'), (Join-Path $output 'agent-fleet-core.exe'), (Join-Path $output 'fleet.exe'), $zip | Select-Object FullName, Length
    }
} finally {
    $env:PATH = $oldPath
    $env:CARGO_HOME = $oldCargo
}
