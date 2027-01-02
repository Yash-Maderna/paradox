# Install Paradox for this user on Windows. No administrator rights needed.
#   PARADOX_INSTALL_DIR  where to put it (default: %LOCALAPPDATA%\Programs\Paradox)
#   PARADOX_DOWNLOAD     where to get it (default: this exact version)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try {
$from = if ($env:PARADOX_DOWNLOAD) { $env:PARADOX_DOWNLOAD } else { 'https://github.com/Yash-Maderna/paradox/releases/download/v0.1.0-test.1' }
$into = if ($env:PARADOX_INSTALL_DIR) { $env:PARADOX_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\Paradox' }
if (-not (Get-Command git -ErrorAction SilentlyContinue)) { throw 'Git is needed first: https://git-scm.com/downloads' }

$file = 'paradox-windows-x64.zip'
$work = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
try {
  foreach ($name in $file, 'SHA256SUMS') {
    try { Invoke-WebRequest -UseBasicParsing "$from/$name" -OutFile "$work\$name" }
    catch { throw "Could not download $from/$name; nothing was installed." }
  }
  $line = Get-Content "$work\SHA256SUMS" | Where-Object { ($_ -split '\s+')[1] -eq $file }
  $got = (Get-FileHash "$work\$file" -Algorithm SHA256).Hash
  if (-not $line -or ($line -split '\s+')[0] -ne $got) { throw 'The download is damaged or was changed; nothing was installed.' }
  Expand-Archive "$work\$file" $work
  New-Item -ItemType Directory -Force $into | Out-Null
  try { Copy-Item "$work\paradox\*" $into -Force }
  catch { throw "Paradox is running. Close its page, run 'paradox watch --stop' in your projects, then try again. ($_)" }
} finally { Remove-Item -Recurse -Force $work }

& (Join-Path $into 'paradox.exe') --help | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'Installed, but the program does not start on this computer.' }
$path = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($path -split ';') -notcontains $into) {
  [Environment]::SetEnvironmentVariable('Path', (@($path, $into) | Where-Object { $_ }) -join ';', 'User')
}
if (($env:Path -split ';') -notcontains $into) { $env:Path += ";$into" }
Write-Host "Paradox is installed: $into\paradox.exe"
Write-Host 'Open a new terminal. Then, in your project: paradox init'
} catch {
  Write-Host "paradox install: $($_.Exception.Message)" -ForegroundColor Red
  # Pasted into a window, `exit` would close it.
  if ($MyInvocation.MyCommand.Path) { exit 1 }
}
