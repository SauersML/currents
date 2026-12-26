# Runs tests/hunt_windows/SCRIPT with Python as a new user of this throwaway computer: no admin, a real profile and registry of their own.
param([string]$Script, [string]$Name = "Zo$([char]0xEB) Test", [switch]$NoLauncher, [switch]$NoGit)
$ErrorActionPreference = "Stop"
$dir = "C:\hunt"
New-Item -ItemType Directory -Force $dir | Out-Null
icacls $dir /grant "*S-1-1-0:(OI)(CI)F" | Out-Null
Copy-Item "$PSScriptRoot\*" $dir -Force
if (Test-Path "$PSScriptRoot\..\..\dist") { New-Item -ItemType Directory -Force "$dir\dist" | Out-Null; Copy-Item "$PSScriptRoot\..\..\dist\*", "$PSScriptRoot\..\..\install.ps1" "$dir\dist" -Force }
if ($NoLauncher -and (Test-Path C:\Windows\py.exe)) { Move-Item C:\Windows\py.exe C:\Windows\py-aside.exe }
if ($NoGit) { Rename-Item "C:\Program Files\Git" Git-aside }
$word = "Aa1!" + [guid]::NewGuid().ToString("N")
$sec = ConvertTo-SecureString $word -AsPlainText -Force
if (-not (Get-LocalUser -Name $Name -ErrorAction SilentlyContinue)) {
    New-LocalUser -Name $Name -Password $sec -PasswordNeverExpires | Out-Null
    Add-LocalGroupMember -SID "S-1-5-32-545" -Member $Name -ErrorAction SilentlyContinue
} else { Set-LocalUser -Name $Name -Password $sec }
$py = (Get-Command python).Source
Write-Host "python: $py; windows: $([Environment]::OSVersion.Version) $env:PROCESSOR_ARCHITECTURE"
$cred = [pscredential]::new($Name, $sec)
$log = "$dir\out.txt"
"" | Set-Content $log
$p = Start-Process -FilePath $py -ArgumentList "-u", "$dir\$Script", $log -Credential $cred -LoadUserProfile -WorkingDirectory $dir -PassThru -WindowStyle Hidden
$null = $p.Handle
$end = (Get-Date).AddMinutes(35)
while (-not $p.HasExited -and (Get-Date) -lt $end) { Start-Sleep 2 }
Get-Content $log -Encoding utf8 | Write-Host
if (-not $p.HasExited) { throw "still running" }
"exit code $($p.ExitCode)"
exit $p.ExitCode
