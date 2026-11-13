$ErrorActionPreference = 'Stop'
$commandDirectory = [System.IO.Path]::GetFullPath($PSScriptRoot)
$shim = Join-Path $commandDirectory 'dsh.cmd'
if (!(Test-Path -LiteralPath $shim -PathType Leaf)) { throw 'dsh.cmd is missing' }
$existing = Get-Command dsh -ErrorAction SilentlyContinue
if ($existing -and $existing.Source -and [System.IO.Path]::GetFullPath($existing.Source) -ne $shim) {
  throw "Another dsh command already exists at $($existing.Source). No PATH change was made."
}
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$segments = @($userPath -split ';' | Where-Object { $_ })
if (!($segments | Where-Object { $_.TrimEnd('\') -ieq $commandDirectory.TrimEnd('\') })) {
  [Environment]::SetEnvironmentVariable('Path', (@($commandDirectory) + $segments -join ';'), 'User')
}
$env:Path = "$commandDirectory;$env:Path"
Write-Output 'Installed dsh for your Windows user. Open a new terminal, then run: dsh'
