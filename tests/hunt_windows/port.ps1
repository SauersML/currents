# 8787 in a range that Windows keeps for itself, as Hyper-V, WSL and Docker make it take them.
$ErrorActionPreference = "Continue"
netsh int ipv4 add excludedportrange protocol=tcp startport=8787 numberofports=1
./install.ps1 -From dist
currents start moss
"exit code $LASTEXITCODE"
currents check
currents start moss --api 127.0.0.1:8788
"exit code $LASTEXITCODE"
currents check
currents restart
currents welcome | Select-Object -First 1
netsh int ipv4 delete excludedportrange protocol=tcp startport=8787 numberofports=1
taskkill /F /IM currents-node.exe
Remove-Item -Recurse -Force "$HOME\.currents"
exit 0
