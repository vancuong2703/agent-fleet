param(
  [string]$OutputDir = ''
)
$ErrorActionPreference = 'Stop'
$workspacePath = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot '..'))
$targetDir = if ([string]::IsNullOrWhiteSpace($OutputDir)) {
  [System.IO.Path]::GetFullPath((Join-Path $workspacePath 'dist\AgyAccountManager'))
} else {
  [System.IO.Path]::GetFullPath($OutputDir)
}

if (!$targetDir.StartsWith($workspacePath + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
  throw "Output directory outside workspace: $targetDir"
}

$bridgeProj = Join-Path $workspacePath 'tools\AgyBridge\AgyBridge.csproj'
$managerProj = Join-Path $workspacePath 'tools\AgyAccountManager\AgyAccountManager.csproj'
if (!(Test-Path -LiteralPath $bridgeProj)) { throw "Missing project: $bridgeProj" }
if (!(Test-Path -LiteralPath $managerProj)) { throw "Missing project: $managerProj" }

$bridgeStage = Join-Path $workspacePath '.tmp\agy-bridge-publish'
$managerStage = Join-Path $workspacePath '.tmp\agy-manager-publish'

Push-Location -LiteralPath $workspacePath
try {
  if (Test-Path -LiteralPath $bridgeStage) { Remove-Item -LiteralPath $bridgeStage -Recurse -Force }
  if (Test-Path -LiteralPath $managerStage) { Remove-Item -LiteralPath $managerStage -Recurse -Force }
  New-Item -ItemType Directory -Path $targetDir -Force | Out-Null

  & dotnet publish $bridgeProj -c Release -r win-x64 --self-contained false -p:PublishSingleFile=true -p:DebugType=None -p:DebugSymbols=false -o $bridgeStage
  if ($LASTEXITCODE -ne 0) { throw 'AgyBridge publish failed' }

  & dotnet publish $managerProj -c Release -r win-x64 --self-contained false -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true -p:DebugType=None -p:DebugSymbols=false -o $managerStage
  if ($LASTEXITCODE -ne 0) { throw 'AgyAccountManager publish failed' }

  function Copy-BinarySafe([string]$src, [string]$dst) {
    $dir = Split-Path -Parent $dst
    $base = [System.IO.Path]::GetFileName($dst)
    Get-ChildItem -LiteralPath $dir -Filter "$base.old.*" -ErrorAction SilentlyContinue | ForEach-Object {
      try { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction Stop } catch {}
    }
    try {
      Copy-Item -LiteralPath $src -Destination $dst -Force -ErrorAction Stop
    } catch {
      if (Test-Path -LiteralPath $dst) {
        $backup = "$dst.old.$([DateTime]::UtcNow.Ticks)"
        Move-Item -LiteralPath $dst -Destination $backup -Force
      }
      Copy-Item -LiteralPath $src -Destination $dst -Force
    }
  }

  Copy-BinarySafe (Join-Path $bridgeStage 'AgyBridge.exe') (Join-Path $targetDir 'AgyBridge.exe')
  Copy-BinarySafe (Join-Path $managerStage 'AgyAccountManager.exe') (Join-Path $targetDir 'AgyAccountManager.exe')

  Get-Item -LiteralPath (Join-Path $targetDir 'AgyBridge.exe'), (Join-Path $targetDir 'AgyAccountManager.exe') | Select-Object FullName, Length
} finally {
  Pop-Location
}
