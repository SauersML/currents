# 8787 is held for all addresses by a program that lets nobody else have any of them: Windows then says "forbidden", not "in use".
$ErrorActionPreference = "Continue"
./install.ps1 -From dist
$p = Start-Process python -PassThru -ArgumentList '-c', '"import socket,time; s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1); s.bind((chr(48)+chr(46)+chr(48)+chr(46)+chr(48)+chr(46)+chr(48), 8787)); s.listen(5); time.sleep(600)"'
Start-Sleep 3
currents start moss
"exit code $LASTEXITCODE"
currents start moss --api 127.0.0.1:8788
"exit code $LASTEXITCODE"
currents whoami
currents check
Stop-Process -Id $p.Id
taskkill /F /IM currents-node.exe
Remove-Item -Recurse -Force "$HOME\.currents"
exit 0
