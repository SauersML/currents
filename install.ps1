# Currents installer for Windows: the node binary and the client into ~\.local\bin, no admin rights, no Rust.
#
# The command to run it: https://github.com/SauersML/currents#install
#
# Saved as a file: install.ps1 [-Tag TAG] [-From DIR]
#   -Tag TAG   install that release (default: the latest one, or this script's own if that can't be found out; a prerelease
#              only this way)
#   -From DIR  install from a directory holding the release files (CI's own build); no GitHub lookups. Its signature is
#              checked if it has one (release.sigstore.json); with -Tag it must be that release's
# Before anything is installed, the files' signature is checked: built by this repository's build.yml from that release's tag.
# Re-running upgrades in place. The commands and paths of an install under the old name, islandmail, lead to this one, and
# `currents restart` brings its folder over. macOS and Linux: install.sh.
param([string]$Tag = "", [string]$From = "")

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"  # Windows PowerShell's progress bar slows downloads many times over
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

# The release this file came with; the release job in build.yml writes it in. Empty in a clone.
$Release = ""
$Repo = $(if ($env:CURRENTS_REPO) { $env:CURRENTS_REPO } else { "SauersML/currents" })
$BinDir = Join-Path $HOME ".local\bin"
$Share = Join-Path $HOME ".local\share\currents"

function Die([string]$msg) { Write-Host "currents install: $msg" -ForegroundColor Red; throw "currents install: $msg" }
# A native command's exit code; the last line it wrote is kept in $LastLine. Windows PowerShell turns native stderr into errors, which
# "Stop" would throw on, so this runs with "Continue".
function Quiet([string]$exe, [string[]]$rest) {
    $eap = $ErrorActionPreference; $ErrorActionPreference = "Continue"
    try { $out = @(& $exe @rest 2>&1 | ForEach-Object { "$_".Trim() } | Where-Object { $_ }) } finally { $ErrorActionPreference = $eap }
    $script:LastLine = $(if ($out.Count) { $out[-1] } else { "it doesn't say why" })
    $LASTEXITCODE
}

# The folder on whose disk there is no room, or nothing: by the error that was met, as what was cut off can be gone again, or by what is free now.
function Full-Disk($met = $null) {
    $least = $null
    foreach ($folder in [IO.Path]::GetTempPath(), $Share) {
        try { $free = ([IO.DriveInfo][IO.Path]::GetPathRoot($folder)).AvailableFreeSpace } catch { continue }   # none for a folder on another computer
        if ($null -eq $least -or $free -lt $least) { $least = $free; $where = $folder }
    }
    $full = $null -ne $least -and $least -lt 1MB
    for ($e = $met; $e; $e = $e.InnerException) {
        if ($e.HResult -in -2147024784, -2147024857 -or $e.Message -match "No space left on device|os error 112") { $full = $true }
    }
    if ($full) { if ($null -ne $least) { $where } else { $Share } }
}
# Stops here; what is said is at the end of this script.
function No-Room { throw (New-Object IO.IOException("there is no room left on the disk", -2147024784)) }

# Does it, for half a minute if need be: a virus scanner, a backup or a sync program may have a file open for a moment.
function Again([scriptblock]$do) {
    $until = (Get-Date).AddSeconds(30)
    while ($true) {
        try { & $do; return } catch {
            for ($e = $_.Exception; $e; $e = $e.InnerException) { if ($e.HResult -in -2147024784, -2147024857) { No-Room } }
            if ((Get-Date) -gt $until) { Die "$("$_".Trim()) Run the same line again when no other program has that file open" }
            Start-Sleep -Milliseconds 500
        }
    }
}

# A download that goes on by itself, until Wait-Download asks for it. WebClient, because every PowerShell has it.
[Net.ServicePointManager]::DefaultConnectionLimit = 16   # Windows PowerShell's .NET would make all but two wait
function Start-Download([string]$url, [string]$to) {
    # Under a name of its own until it is whole: PowerShell 7 may keep the file of a try that was given up open.
    $client = New-Object Net.WebClient; $part = "$to.$([guid]::NewGuid().ToString('N'))"
    @{ Url = $url; To = $to; Part = $part; Client = $client; Began = [Diagnostics.Stopwatch]::StartNew(); Task = $client.OpenReadTaskAsync([Uri]$url); In = $null; File = $null; Copy = $null; Failed = $null }
}
# Once the answer is there, it goes into the file. Not DownloadFileTaskAsync: on a full disk that can end Windows PowerShell without a word, as it
# closes its file where nothing catches an error, and closing writes what is left in the file's buffer. This file has none (1).
function Step-Download($d) {
    if ($d.Here -or $d.Copy -or $d.Failed -or "$($d.Task.Status)" -ne "RanToCompletion") { return }
    try {
        $d.In = $d.Task.Result
        $d.File = New-Object IO.FileStream($d.Part, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::ReadWrite, 1)
        $d.Copy = $d.In.CopyToAsync($d.File)   # from here on it goes on by itself
        $d.Began.Restart()
    } catch { $d.Failed = $_.Exception }
}
# For all that are on their way. With $seconds it waits so long for their answers: before something during which nobody asks for them.
function Step-Downloads([double]$seconds = 0) {
    for ($since = [Diagnostics.Stopwatch]::StartNew(); ; Start-Sleep -Milliseconds 50) {
        $open = @($coming.Values | Where-Object { $_.Client })
        foreach ($one in $open) { Step-Download $one }
        if ($since.Elapsed.TotalSeconds -ge $seconds -or -not @($open | Where-Object { -not $_.Task.IsCompleted }).Count) { return }
    }
}
# Ends it if it still runs, and closes its file: one that is open can't be moved or deleted.
function Close-Download($d) {
    foreach ($task in $d.Task, $d.Copy) { if ($task -and -not $task.IsCompleted) { $d.Client.CancelAsync(); try { [void]$task.Wait(2000) } catch { } } }
    if (-not $d.In -and "$($d.Task.Status)" -eq "RanToCompletion") { $d.In = $d.Task.Result }   # an answer that nobody has taken
    foreach ($open in $d.In, $d.File) { if ($open) { try { $open.Dispose() } catch { } } }
}
$Began = [Diagnostics.Stopwatch]::StartNew()
$SaidAt = 0
$Quiet = 30  # seconds without a byte, after which a download begins anew: on a slow line that is full a connection can end without a word
# How much of a file that is being written is there. What the folder says of it can be old.
function Get-Size([string]$file) {
    try { $f = [IO.File]::Open($file, 'Open', 'Read', 'ReadWrite'); try { $f.Length } finally { $f.Dispose() } } catch { -1 }
}
# True when the file has arrived, false when there is none at that address. After ten seconds it says what it waits for.
function Wait-Download($d, [string]$what) {
    if ($d.Here) { return $true }
    for ($try = 1; ; $try++) {
        $why = $null
        $size, $grew = -1, [Diagnostics.Stopwatch]::StartNew()
        try {
            while ($true) {
                Step-Download $d
                Step-Downloads   # the others go on meanwhile
                if ($d.Failed) { throw $d.Failed }
                if ($d.Copy) { if ($d.Copy.Wait(200)) { break } } elseif ($d.Task.Wait(200)) { continue }
                $now = Get-Size $d.Part
                if ($now -ne $size) { $size = $now; $grew.Restart() } elseif ($grew.Elapsed.TotalSeconds -ge $Quiet) { throw "nothing came for $Quiet seconds" }
                if ($d.Began.Elapsed.TotalSeconds -ge 300) { $try = 3; throw "it took longer than five minutes" }
                $s = [int]$Began.Elapsed.TotalSeconds
                if ($s -ge 10 -and $s -ge $script:SaidAt + 10) {
                    $script:SaidAt = $s
                    $mb = $(if ($size -ge 0) { ", {0:n1} MB so far" -f ($size / 1e6) })
                    Write-Host "  still downloading $what after $s seconds$mb"
                }
            }
            Close-Download $d
            Move-Item -Force -LiteralPath $d.Part -Destination $d.To
            $d.Here = $true
            return $true
        } catch { $why = $_.Exception }
        $full = Full-Disk $why
        Close-Download $d
        while ($why.InnerException -and -not ($why -is [Net.WebException] -and $why.Response)) { $why = $why.InnerException }
        Remove-Item -Force -LiteralPath $d.Part -ErrorAction SilentlyContinue
        if ($why -is [Net.WebException] -and $why.Response -and [int]$why.Response.StatusCode -eq 404) { return $false }
        if ($full) { No-Room }
        if ($try -eq 3) { Die "could not download $($d.Url): $($why.Message). Does github.com open in a browser here? Nothing was changed" }
        Write-Host "  trying again to download $($d.Url): $($why.Message)"
        Start-Sleep -Seconds 1
        $new = Start-Download $d.Url $d.To
        foreach ($k in $new.Keys) { $d[$k] = $new[$k] }   # whoever asks for this file again gets the new try
    }
}
# A release file on its way into $tmp. With -From it is copied at once.
function Start-ReleaseFile([string]$f) {
    if ($From) {
        if (Test-Path (Join-Path $From $f)) { Copy-Item (Join-Path $From $f) (Join-Path $tmp $f) }
    } else { Start-Download "https://github.com/$Repo/releases/download/$Tag/$f" (Join-Path $tmp $f) }
}
function Wait-ReleaseFile([string]$f, [string]$what = $f) {
    if ($From) { Test-Path (Join-Path $tmp $f) } else { Wait-Download $coming[$f] $what }
}
function Get-ReleaseFile([string]$f) {
    $coming[$f] = Start-ReleaseFile $f
    if (-not (Wait-ReleaseFile $f)) { Die "$(if ($From) { $From } else { $Tag }) has no $f" }
}

$WhatFor = ""  # added to what is said when there's no Python or package for it
function No-Package([string]$python) {  # $python: the one it was to be for
    $why = $LastLine
    $v = try { "$(& $python -I -B -c "import sys; print('%d.%d.%d' % sys.version_info[:3])" 2>$null)".Trim() } catch { "" }
    if ($v -in "3.9.0", "3.9.1") {
        Die "the Python here is $v, and the package 'cryptography' exists for 3.9.2 and newer only. ${WhatFor}This installs a newer one without admin rights: winget install --scope user Python.Python.3.12   (or take it from https://www.python.org). Then open a new PowerShell and run the same line again"
    }
    Die "could not get the Python package 'cryptography' from pypi.org: $why. ${WhatFor}Behind a company proxy: set `$env:HTTPS_PROXY to it and run the same line again, or ask those who run the network for the address of its own package index (`$env:PIP_INDEX_URL, for uv `$env:UV_INDEX_URL)"
}
# The program of that name in a folder of PATH: no function or alias.
function Find-Program([string]$name) {
    Get-Command $name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Path
}
# The Python here: a command and its first words, or nothing. python.exe may be the Microsoft Store stub, which runs nothing: try each.
function Find-Python {
    foreach ($cand in @(@("py", "-3"), @("python"), @("python3"))) {
        $program = Find-Program $cand[0]
        if (-not $program) { continue }
        $pargs = @($cand | Select-Object -Skip 1)
        if ((Quiet $program ($pargs + @("-I", "-B", "-c", "import sys; sys.exit(sys.version_info < (3, 9))"))) -eq 0) { return @($program) + $pargs }
    }
}
function No-Python {
    Die "Currents needs Python 3.9 or newer, and there is none here. ${WhatFor}This installs it without admin rights: winget install --scope user Python.Python.3.12   (or take it from https://www.python.org). Then open a new PowerShell and run the same line again"
}
# The environment made for the check goes on as the client's: its python finds what is beside it, wherever it is. Not over one that is
# there. $false: nothing was moved, as when the temporary folder is on another drive.
function Move-Venv([string]$from, [string]$to) {
    if (Test-Path -LiteralPath $to) { return $false }
    try { Move-Item -LiteralPath $from -Destination $to -ErrorAction Stop } catch { return $false }
    try { if ((Quiet (Join-Path $to "Scripts\python.exe") @("-I", "-B", "-c", "pass")) -eq 0) { return $true } } catch { }  # it isn't there, or is no program
    Remove-Item -Recurse -Force -LiteralPath $to -ErrorAction SilentlyContinue
    $false
}
# A Python environment in $venv, where nothing is yet, with what pip is told in $what (uv when present: much faster than venv + pip). Never a
# cryptography that would have to be compiled: an older version with a ready-made package instead. $base: the Python it has to be of.
function New-Venv([string]$venv, [string[]]$what, [string[]]$base) {
    $vpy = Join-Path $venv "Scripts\python.exe"
    $uv = Find-Program "uv"
    if ($uv) {
        # The user's or the system's settings for uv, by name: else it looks for others in every folder above this one, too.
        $conf = @("--no-config")
        if (-not $env:UV_NO_CONFIG) {
            foreach ($f in "$env:ProgramData\uv\uv.toml", "$env:APPDATA\uv\uv.toml", $env:UV_CONFIG_FILE) {
                if ($f -and (Test-Path -LiteralPath $f)) { $conf = @("--config-file", $f) }
            }
        }
        $python = $(if ($base) { $base[0] } elseif ($env:UV_PYTHON) { $env:UV_PYTHON } else { "~=3.9" })
        # Whatever those say. Releases before v0.5.3 have no hashes in their list.
        $hashes = @(if (Select-String -Quiet -SimpleMatch -Pattern "--hash=" -LiteralPath $what[-1]) { "--require-hashes" })
        if ((Quiet $uv (@("venv", "-q") + $conf + @("--python", $python, $venv))) -ne 0) { Die "uv venv $venv failed: $LastLine. $WhatFor" }
        if ((Quiet $uv (@("pip", "install", "-q") + $conf + @("--python", $vpy, "--only-binary", "cryptography") + $hashes + $what)) -ne 0) { No-Package $vpy }
    } else {
        $python = @(if ($base) { $base } else { Find-Python })
        if (-not $python) { No-Python }
        if ((Quiet $python[0] (@($python | Select-Object -Skip 1) + @("-I", "-B", "-m", "venv", $venv))) -ne 0) { Die "$($python[0]) can't make an environment of its own: $LastLine. $WhatFor" }
        if ((Quiet $vpy (@("-I", "-B", "-m", "pip", "install", "-q", "--disable-pip-version-check", "--cache-dir", (Join-Path $tmp "pip"), "--only-binary", "cryptography") + $what)) -ne 0) { No-Package $vpy }
    }
}
# A program that runs beside this script; its exit code comes from Wait-Beside. Its words go to files in $tmp.
function Start-Beside([string]$exe, [string[]]$rest, [string]$name) {
    $p = Start-Process -FilePath $exe -ArgumentList (($rest | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }) -join " ") -NoNewWindow -PassThru `
        -RedirectStandardOutput (Join-Path $tmp "$name.out") -RedirectStandardError (Join-Path $tmp "$name.err")
    $null = $p.Handle   # else it forgets the exit code
    $p
}
function Wait-Beside($p) { while (-not $p.WaitForExit(100)) { Step-Downloads }; $p.WaitForExit(); $p.ExitCode }   # the downloads go on meanwhile

# True once $do has run; false when it failed for three seconds, as while a virus scanner has a new file open.
function Try-Again([scriptblock]$do) {
    for ($tries = 0; ; $tries++) {
        try { [void](& $do); return $true } catch { if ($tries -ge 9) { return $false } }
        Start-Sleep -Milliseconds 300
    }
}
# The packages in the folder $from into the environment at $lib, in place of those there. Windows deletes no file that a program has open, as
# `currents update` has, but lets it be moved: all that was there goes into a folder in $Share\old, and comes back if anything fails or
# $right isn't true. What can't come back stays there, and the error names it. Clear-Old deletes that folder, Undo-Venv takes it all back.
function Put-Packages([string]$from, [string]$lib, [scriptblock]$right = { $true }) {
    $aside = Join-Path (Join-Path $Share "old") ([guid]::NewGuid())
    New-Item -ItemType Directory -Force -Path $aside | Out-Null
    $new = @(Get-ChildItem -LiteralPath $from)
    $was = @($new | ForEach-Object { if ($_.Name -match '^(.+)-[^-]+\.dist-info$') { "$($Matches[1])-*.dist-info" } else { $_.Name } })
    $moved = New-Object System.Collections.ArrayList   # each with where it is now and where it was
    try {
        foreach ($one in @(Get-ChildItem -LiteralPath $lib | Where-Object { $n = $_.Name; @($was | Where-Object { $n -like $_ }).Count })) {
            foreach ($f in @(if ($one.PSIsContainer) { Get-ChildItem -LiteralPath $one.FullName -Recurse -Force | Where-Object { -not $_.PSIsContainer } } else { $one })) {
                $to = Join-Path $aside ([guid]::NewGuid())
                [IO.File]::Move($f.FullName, $to)
                [void]$moved.Add(@($to, $f.FullName))
            }
            if ($one.PSIsContainer) { Remove-Item -Recurse -Force -LiteralPath $one.FullName }
        }
        foreach ($one in $new) {
            $to = Join-Path $lib $one.Name
            Move-Item -LiteralPath $one.FullName -Destination $to -ErrorAction Stop
            [void]$moved.Add(@($to, $one.FullName))
        }
        if (-not (& $right)) { throw "the new Python packages do not run" }
    } catch {
        $why = "$_".Trim()
        $left = @(Move-Back $moved)
        if ($left) { throw "$why. And these could not be put back, so Currents may not start until you run the same line again: $($left -join ', ')" }
        throw $why
    }
    $script:Exchanged = @{ Packages = $moved }
}
# $moved, each with where it is now and where it was: back to there, the last first. Out comes what couldn't be moved.
function Move-Back($moved) {
    for ($i = $moved.Count - 1; $i -ge 0; $i--) {
        $now, $before = $moved[$i]
        $done = Try-Again {
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $before) | Out-Null
            Move-Item -LiteralPath $now -Destination $before -Force -ErrorAction Stop
        }
        if (-not $done) { "$now (it was $before)" }
    }
}
# The environment $new takes the place of $venv. Windows moves no folder in which a program has a file open: then only the packages change
# places, which fit, as $new is of the same Python. The old one is kept, for Undo-Venv, until Clear-Old.
function Set-Venv([string]$new, [string]$venv, [scriptblock]$right) {
    $old = "$venv.old"
    $script:Exchanged = $null   # what Undo-Venv has to take back
    $was = Test-Path -LiteralPath $venv
    if ($was) {
        Remove-Item -Recurse -Force -LiteralPath $old -ErrorAction SilentlyContinue
        try { [IO.Directory]::Move($venv, $old) } catch {
            Put-Packages (Join-Path $new "Lib\site-packages") (Join-Path $venv "Lib\site-packages") $right
            return
        }
    }
    try {
        [IO.Directory]::Move($new, $venv)
        if (-not (& $right)) { throw "the new Python environment does not run" }
    } catch {
        $why = "$_".Trim()
        if (Test-Path -LiteralPath $old) {   # moved aside, as a file that a program has open can't be deleted
            if (-not (Try-Again { if (Test-Path -LiteralPath $venv) { [IO.Directory]::Move($venv, $new) }; [IO.Directory]::Move($old, $venv) })) {
                throw "$why. And the old one could not be put back, so Currents may not start until you run the same line again: it is $old"
            }
        }
        throw $why
    }
    if ($was) { $script:Exchanged = @{ Folder = $old } }
}
# After Set-Venv, when the programs could not be exchanged: the environment from before. Out comes what couldn't be put back.
function Undo-Venv([string]$new, [string]$venv) {
    if (-not $script:Exchanged) { return }
    if ($script:Exchanged.Packages) { Move-Back $script:Exchanged.Packages; return }
    $old = $script:Exchanged.Folder
    if (-not (Try-Again { if (Test-Path -LiteralPath $venv) { [IO.Directory]::Move($venv, $new) }; [IO.Directory]::Move($old, $venv) })) { "$old (it was $venv)" }
}
# What Set-Venv has kept, also in an installation that was cut off. What a program still runs from stays for the next time.
function Clear-Old([string]$venv) {
    foreach ($gone in "$venv.old", (Join-Path $Share "old")) { Remove-Item -Recurse -Force -LiteralPath $gone -ErrorAction SilentlyContinue }
}

# The packages' own files, fetched without pip.
$GetPackages = @'
"""The client's Python packages, straight from the files of the Python package index, without pip.

    python get_packages.py list              the address of each file that this Python needs, a line each
    python get_packages.py unpack FROM TO    those files, downloaded into the folder FROM, checked and unpacked into TO
    python get_packages.py fetch TO          both: downloads them itself, for Windows
    python get_packages.py there             whether this Python has these versions already, each file as it was published
    python get_packages.py whole             the same for whatever versions it has

Exit code 3: there is no file here for this Python or system, so pip or uv has to find one. install.sh and install.ps1 carry a
copy of this file; .github/pin_requirements.py writes FILES from clients/requirements.txt. Each line there is a file's name and
its BLAKE2b-256, which is also its address, so that what is unpacked is exactly the file that was written down here.
pycparser is left out: cffi needs it for reading C, which the client doesn't do.
"""
import base64
import csv
import hashlib
import io
import os
import platform
import re
import sys
import sysconfig
import zipfile

FILES = """
cffi-2.0.0-cp39-cp39-macosx_10_13_x86_64.whl c0cc08ed5a43f2996a16b462f64a7055c6e962803534924b9b2f1371d8c00b7b
cffi-2.0.0-cp39-cp39-macosx_11_0_arm64.whl 3dde38d9726324e127f727b4ecc376bc85e505bfe61ef130eaf3f290c6847dd4
cffi-2.0.0-cp39-cp39-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 1512a7a79bd0df4c3bff744b2d7e52cc1b68d5e7e427b384252c42366dc1ecbc
cffi-2.0.0-cp39-cp39-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 1f74cc4096ce66f5939042ae094e2e96f53426a979864aa1f96a621ad128be27
cffi-2.0.0-cp39-cp39-win_amd64.whl 548fa1e836f82d8e32a97e6b29cc8f641779181ac7363734f12df27db803ebda
cffi-2.1.1-cp310-cp310-macosx_10_15_x86_64.whl b6d22cde336b375f55c76ca670f0be3978cc048e31e24f3b4d7ce8473150a388
cffi-2.1.1-cp310-cp310-macosx_11_0_arm64.whl 941a4b2f7c92293ba05cbd4a9a1b28faaf0326272d9488e6354657571c48a7aa
cffi-2.1.1-cp310-cp310-manylinux2014_aarch64.manylinux_2_17_aarch64.whl a3b90f2e58b2cefa33255bff36935d42b13180fe559bba82596540eb404bde7d
cffi-2.1.1-cp310-cp310-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 757760bebf6f818bec84210ac5b6979ce4eeadce6fbbaabc9c7ab23e506d1ce5
cffi-2.1.1-cp310-cp310-win_amd64.whl ba0b644a2ec1a4eaba49c2939410bb1eb1d25b09d6d0582f5d2f95c537043725
cffi-2.1.1-cp311-cp311-macosx_10_15_x86_64.whl 70d216d99a0c4948febc0ebd133a13b2f688ff7f8cb04da971e1128872ce0c03
cffi-2.1.1-cp311-cp311-macosx_11_0_arm64.whl cd9531b535a9f0220ae9f357de4a08d57ce89cb417653c2fd9f075f50822a388
cffi-2.1.1-cp311-cp311-manylinux2014_aarch64.manylinux_2_17_aarch64.whl ad66c19feabb28485b6e0bbaaafa90837a1ef5d302e90f2178bd33f17a49879b
cffi-2.1.1-cp311-cp311-manylinux2014_x86_64.manylinux_2_17_x86_64.whl f7a44399daaf8f7dfee9d7c3327fdb0426ee041cc63edc358b93911ceb2bfc7a
cffi-2.1.1-cp311-cp311-win_amd64.whl 73c077ba02423c2f7d7091143c45cd49e0e6575c4c1967394bb542bd923a9b74
cffi-2.1.1-cp311-cp311-win_arm64.whl 7c479f1f85f9672ceda4984dc6c4f8824e8558992a2972c3d3c81fb8eb28d4ba
cffi-2.1.1-cp312-cp312-macosx_10_15_x86_64.whl 106943965eccfdead3b9220015fd1320e117be8c6ed01a62ffab76eeb752f5d5
cffi-2.1.1-cp312-cp312-macosx_11_0_arm64.whl 547d16e5a096677b5e313ca80cd5e5170efa3ea44624a82bb111925522da64b1
cffi-2.1.1-cp312-cp312-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 44def98430906df1545ffde0d543dd124a7a439bc2cd32b36b9c53f805df7333
cffi-2.1.1-cp312-cp312-manylinux2014_x86_64.manylinux_2_17_x86_64.whl b1dbdceb9dd5b231e1da801793f8acc9f3c52a7e1afe40bb1aae37e02b0faad5
cffi-2.1.1-cp312-cp312-win_amd64.whl d979615cc094e2fb508cade7de88d3b4f6c4ec2bab695c97bce9153dc65aadf5
cffi-2.1.1-cp312-cp312-win_arm64.whl 70c6d0ea84713fe46b243a436a18fcd47d639732747e21635c8a27191b06dc30
cffi-2.1.1-cp313-cp313-macosx_10_15_x86_64.whl a7462e5fdde8555706dd98139a910ca11be02809f3f605ce956f655d0214e100
cffi-2.1.1-cp313-cp313-macosx_11_0_arm64.whl 55414c7042f317b9217502988f0873af87e16ad606dc20f84e546e3e6ce9764c
cffi-2.1.1-cp313-cp313-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 376f3b5ce4c3b2192d250f04908f2bfd91ef34552ec8f7716a5d4abdb8d67bb2
cffi-2.1.1-cp313-cp313-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 959586342356ff5953b3fb06f7ef7c5bee212d45e770abc7218d451b9148313c
cffi-2.1.1-cp313-cp313-win_amd64.whl 60a68b149b2c3f2e11aaa1618ef64500b45f50f22c57a977a4dff1aff1f91042
cffi-2.1.1-cp313-cp313-win_arm64.whl 019a11f687cb39d6a3504060d5242f04f48c735afb4d3d533958a20594890cb2
cffi-2.1.1-cp314-cp314-macosx_10_15_x86_64.whl d999c4b0c17cacdc9c3b8f280026286a9826d6a208c0f047591a3c3ce99b91fd
cffi-2.1.1-cp314-cp314-macosx_11_0_arm64.whl b3a99db617d05d7367c1ad0ab00b3aa6e6f9281edd689b4ee9ea0e5a84e89c97
cffi-2.1.1-cp314-cp314-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 67b8b42132ca113dc567d37684437b46ca1dafc885902b02a110a02d5b511857
cffi-2.1.1-cp314-cp314-manylinux2014_x86_64.manylinux_2_17_x86_64.whl e9024e7d553a7ac4b4238b38b3c1b80d486e9d4436f8d2acbf87a0997fe3f402
cffi-2.1.1-cp314-cp314-win_amd64.whl a7061c3e01e3ba14c39f6d10bfbac52753b7e22259e38088e5cfe1d704918690
cffi-2.1.1-cp314-cp314-win_arm64.whl 875bda4e39efe18eeb89cf580ea9cfc66b6a7c3eadb808fc0cc1d3a295cb5a5d
cffi-2.1.1-cp315-cp315-macosx_10_15_x86_64.whl 1b8aaf668013284634733f02d683458a0728739c7d6ddb5e14cb0c20832266fe
cffi-2.1.1-cp315-cp315-macosx_11_0_arm64.whl 0c752f5207ff6d1a613133b23a5203cc0c2a628313b5eb3974d7956ae3c57950
cffi-2.1.1-cp315-cp315-manylinux2014_aarch64.manylinux_2_17_aarch64.whl e2319e1313b0a6e30e91b3b3d3fff51ae99c857c07738e3afcce1f7334e1b7ab
cffi-2.1.1-cp315-cp315-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 441629e6d01b388bef055ecd6ca8244b3f4d336bd09e92d5d892187b9601084e
cffi-2.1.1-cp315-cp315-win_amd64.whl e0315158704cc474ab65c1647932e88be78dc0873f47130e253be38bcaf13d01
cffi-2.1.1-cp315-cp315-win_arm64.whl cc4bb3a2da8570c704ffc0f9762cdc3ec0f02c8573798e0b5cf7f11c82bbb70f
cryptography-48.0.1-cp311-abi3-macosx_10_9_universal2.whl 1bbcee4137cbbe105652c0ee4252792b78fc8e7afa4b8e61d9d5dc05a7f45731
cryptography-48.0.1-cp39-abi3-macosx_10_9_universal2.whl ca6c00fa2a95997164c8b2072ce327c23d4ab20809ccc323ea5fab91e53a4bba
cryptography-51.0.1-cp311-abi3-macosx_11_0_arm64.whl 497f8e4e67c45d820ac683a7c99e0542f2f2a30cc7431f1233bda41669edbd29
cryptography-51.0.1-cp311-abi3-manylinux2014_aarch64.manylinux_2_17_aarch64.whl a7736be5b6f06254e4fbd438a809033da3b59d32211dad3a59b2f7745e7b9fe3
cryptography-51.0.1-cp311-abi3-manylinux2014_x86_64.manylinux_2_17_x86_64.whl 58f5f32332f6ed7c4938c234a69c8a67bb6392fc9923374a7ebc05a405f96d4b
cryptography-51.0.1-cp311-abi3-win_amd64.whl 1883bf4889a36372945397435ab22b9129de03c8c3c6ae5f511fdb160e97797f
cryptography-51.0.1-cp311-abi3-win_arm64.whl cefd4eb773148aec8a4e7e862561cc48782bdc9885f28b70315c6ed49e532f9c
cryptography-51.0.1-cp39-abi3-macosx_11_0_arm64.whl 4b6c1f3569f24c197a442a5e3618ff9e2c9bef198fe394072fb4e82fff829087
cryptography-51.0.1-cp39-abi3-manylinux2014_aarch64.manylinux_2_17_aarch64.whl 4c9b5ac655631c6df557636755bae5b162516e177bd3248aca2e24d304e729e1
cryptography-51.0.1-cp39-abi3-manylinux2014_x86_64.manylinux_2_17_x86_64.whl c3a6019a2bc65b9d8cf6aea36a6556a4230ccebca8d0e7203e290779ae63ab0d
cryptography-51.0.1-cp39-abi3-win_amd64.whl cec645e5c33ea2d06740f297fb44a351cf9b8d1bc8d633bff45c66716ee7b149
typing_extensions-4.16.0-py3-none-any.whl 49d3b8441a820a491ddfc024b0b0cf0393375b75ea13866d9c66727e54c2fc80
"""


def fits(tag):
    """How well a file with this TAG (python-abi-platform) suits this Python; 0: not at all."""
    python, abi, system = tag.split("-")
    here = sys.version_info[1]
    if tag == "py3-none-any":
        return 1
    if abi not in ("abi3", "cp3%d" % here) or not python[3:].isdigit() or int(python[3:]) > here or abi != "abi3" and python != abi:
        return 0
    machine = platform.machine().lower()
    m = re.search(r"(macosx|manylinux)_(\d+)_(\d+)_(\w+)$", system)
    if not m:
        return int(python[3:]) if system.replace("_", "-") == sysconfig.get_platform() else 0
    kind, at_least, arch = m.group(1), (int(m.group(2)), int(m.group(3))), m.group(4)
    if kind == "macosx":
        now = platform.mac_ver()[0] if sys.platform == "darwin" else ""
        now = "11.0" if now == "10.16" else now   # what a Python built for older systems is told on every newer one
    else:
        name, now = platform.libc_ver() if sys.platform == "linux" else ("", "")
        now = now if name == "glibc" else ""
    have = tuple(int(n) for n in re.findall(r"\d+", now)[:2])
    # The files for both kinds of Mac are the older version, which is here for Intel alone (clients/requirements.txt).
    return int(python[3:]) if have and have >= at_least and machine == arch.replace("universal2", "x86_64") and sys.maxsize > 2 ** 32 else 0


def needed():
    """[(file name, BLAKE2b-256)] for this Python, or None when a package has no file for it."""
    if sys.implementation.name != "cpython" or sysconfig.get_config_var("Py_GIL_DISABLED"):
        return None
    best = {}
    for line in FILES.split("\n"):
        if not line:
            continue
        name, digest = line.split()
        package, version, tag = name[:-len(".whl")].split("-", 2)
        how = fits(tag)
        if how > best.get(package, (0,))[0]:
            best[package] = (how, name, digest)
    want = ["cryptography", "cffi"] + (["typing_extensions"] if sys.version_info < (3, 11) else [])
    return [best[p][1:] for p in want] if all(p in best for p in want) else None


def address(name, digest):
    return "https://files.pythonhosted.org/packages/%s/%s/%s/%s" % (digest[:2], digest[2:4], digest[4:], name)


def unpack(name, digest, data, to):
    if hashlib.blake2b(data, digest_size=32).hexdigest() != digest:
        sys.exit("%s is not the file it should be" % name)
    with zipfile.ZipFile(io.BytesIO(data)) as z:
        z.extractall(to)


def fetch(files, to):
    import concurrent.futures
    import urllib.request

    def get(file):
        with urllib.request.urlopen(address(*file), timeout=20) as r:
            return r.read()
    with concurrent.futures.ThreadPoolExecutor(len(files)) as pool:
        for file, data in zip(files, pool.map(get, files)):
            unpack(*file, data, to)


def there(files):
    """Whether this Python has the packages FILES, whole (PyPy, which brings cffi itself, may say no: then it is made anew). After an exchange that was cut off, as by a power cut, the versions can be right
    and the files of two versions, or missing: so each file is compared with the hash in its package's own list."""
    from importlib import metadata
    try:
        import cryptography.hazmat.bindings._rust  # noqa: F401 - whether it loads
        for name, _ in files:
            package, version = name.split("-")[:2]
            found = list(metadata.distributions(name=package))
            versions = {d.version for d in found}
            if len(versions) != 1 or version not in ("any", *versions):
                return False
            # Its list, read here: Python's own reading of it leaves out files that are missing. Commands beside python aren't needed.
            listed = [(row[0], *row[1].split("=", 1)) for row in csv.reader(found[0].read_text("RECORD").splitlines()) if row[1] and not row[0].startswith("..")]
            if not listed:
                return False
            for path, kind, value in listed:
                with open(found[0].locate_file(path), "rb") as f:
                    if base64.urlsafe_b64encode(hashlib.new(kind, f.read()).digest()).rstrip(b"=").decode() != value:
                        return False
        return True
    except Exception:  # whatever half a package leads to
        return False


def main(what, *folders):
    if what == "whole":
        return 0 if there([("cryptography-any", ""), ("cffi-any", "")]) else 1
    files = needed()
    if files is None:
        return 3
    if what == "list":
        print("\n".join(address(*f) for f in files))
    elif what == "unpack":
        for name, digest in files:
            with open(os.path.join(folders[0], name), "rb") as f:
                unpack(name, digest, f.read(), folders[1])
    elif what == "fetch":
        fetch(files, folders[0])
    elif what == "there":
        return 0 if there(files) else 1
    return 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))

'@

# What the check needs: exactly these files of the Python package index, by their SHA-256.
$Requirements = @'
# Written by .github/pin_requirements.py. Intel Macs: 48.0.1 is the last version with a ready-made package for them; a newer one would have to be compiled there.
cffi==2.0.0 ; python_full_version < '3.10' and platform_python_implementation != 'PyPy' \
    --hash=sha256:00bdf7acc5f795150faa6957054fbbca2439db2f775ce831222b66f192f03beb \
    --hash=sha256:0cf2d91ecc3fcc0625c2c530fe004f82c110405f101548512cce44322fa8ac44 \
    --hash=sha256:19f705ada2530c1167abacb171925dd886168931e0a7b78f5bffcae5c6b5be75 \
    --hash=sha256:203a48d1fb583fc7d78a4c6655692963b860a417c0528492a6bc21f1aaefab25 \
    --hash=sha256:24b6f81f1983e6df8db3adc38562c83f7d4a0c36162885ec7f7b77c7dcbec97b \
    --hash=sha256:256f80b80ca3853f90c21b23ee78cd008713787b1b1e93eae9f3d6a7134abd91 \
    --hash=sha256:2de9a304e27f7596cd03d16f1b7c72219bd944e99cc52b84d0145aefb07cbd3c \
    --hash=sha256:3e17ed538242334bf70832644a32a7aae3d83b57567f9fd60a26257e992b79ba \
    --hash=sha256:3e837e369566884707ddaf85fc1744b47575005c0a229de3327f8f9a20f4efeb \
    --hash=sha256:3f4d46d8b35698056ec29bca21546e1551a205058ae1a181d871e278b0b28165 \
    --hash=sha256:44d1b5909021139fe36001ae048dbdde8214afa20200eda0f64c068cac5d5529 \
    --hash=sha256:45d5e886156860dc35862657e1494b9bae8dfa63bf56796f2fb56e1679fc0bca \
    --hash=sha256:4671d9dd5ec934cb9a73e7ee9676f9362aba54f7f34910956b84d727b0d73fb6 \
    --hash=sha256:61d028e90346df14fedc3d1e5441df818d095f3b87d286825dfcbd6459b7ef63 \
    --hash=sha256:66f011380d0e49ed280c789fbd08ff0d40968ee7b665575489afa95c98196ab5 \
    --hash=sha256:6d02d6655b0e54f54c4ef0b94eb6be0607b70853c45ce98bd278dc7de718be5d \
    --hash=sha256:730cacb21e1bdff3ce90babf007d0a0917cc3e6492f336c2f0134101e0944f93 \
    --hash=sha256:8941aaadaf67246224cee8c3803777eed332a19d909b47e29c9842ef1e79ac26 \
    --hash=sha256:8eca2a813c1cb7ad4fb74d368c2ffbbb4789d377ee5bb8df98373c2cc0dee76c \
    --hash=sha256:afb8db5439b81cf9c9d0c80404b60c3cc9c3add93e114dcae767f1477cb53775 \
    --hash=sha256:b18a3ed7d5b3bd8d9ef7a8cb226502c6bf8308df1525e1cc676c3680e7176739 \
    --hash=sha256:b21e08af67b8a103c71a250401c78d5e0893beff75e28c53c98f4de42f774062 \
    --hash=sha256:b4c854ef3adc177950a8dfc81a86f5115d2abd545751a304c5bcf2c2c7283cfe \
    --hash=sha256:b882b3df248017dba09d6b16defe9b5c407fe32fc7c65a9c69798e6175601be9 \
    --hash=sha256:c654de545946e0db659b3400168c9ad31b5d29593291482c43e3564effbcee13 \
    --hash=sha256:c6638687455baf640e37344fe26d37c404db8b80d037c3d29f58fe8d1c3b194d \
    --hash=sha256:c8d3b5532fc71b7a77c09192b4a5a200ea992702734a2e9279a37f2478236f26 \
    --hash=sha256:d48a880098c96020b02d5a1f7d9251308510ce8858940e6fa99ece33f610838b \
    --hash=sha256:da68248800ad6320861f129cd9c1bf96ca849a2771a59e0344e88681905916f5 \
    --hash=sha256:dbd5c7a25a7cb98f5ca55d258b103a2054f859a46ae11aaf23134f9cc0d356ad \
    --hash=sha256:de8dad4425a6ca6e4e5e297b27b5c824ecc7581910bf9aee86cb6835e6812aa7 \
    --hash=sha256:f73b96c41e3b2adedc34a7356e64c8eb96e03a3782b535e043a986276ce12a49 \
    --hash=sha256:fc33c5141b55ed366cfaad382df24fe7dcbc686de5be719b207bb248e3053dc5 \
    --hash=sha256:fc7de24befaeae77ba923797c7c87834c73648a05a4bde34b3b7e5588973a453 \
    --hash=sha256:fe562eb1a64e67dd297ccc4f5addea2501664954f2692b69a76449ec7913ecbf
cffi==2.1.1 ; python_full_version >= '3.10' and platform_python_implementation != 'PyPy' \
    --hash=sha256:194cffa889098ced9976c3fc6340305e43f6303657d298da55366907c05c22d6 \
    --hash=sha256:19ee6127ee34de7d83ce3d371ebc5ed91addbdcc39f9ab15ce4eb35a4e534971 \
    --hash=sha256:1aa5645c30469b09530c4ebca77ebf8f17618293c58f8549cb1a543a50236e7d \
    --hash=sha256:27350daa11d4f10c540e6e89dada4c54feb7256ad03e9a4dc075ebad7ba360d1 \
    --hash=sha256:2ae64be792b8966f2c69538199728b290e34726562896df1e5dc8ffd8d8188e8 \
    --hash=sha256:3222ba5d678f80a030e6afbcc33dc1ae5cb45facabb61cee2c7016b8432fde48 \
    --hash=sha256:3311ed60d36f83378794e1009ac6258bafbf81f7888b4caa7b35a521e3f95813 \
    --hash=sha256:34e261f78cb6ceaaa36f42f2613f4380d94d9c759a9c73c769ee6e0247364632 \
    --hash=sha256:398aff33cee2767e3e781d2554c54bd0dff386bb437581e0d8011fde1a942ec1 \
    --hash=sha256:42f6930c31dc7f50732c9ae793c2786c7b6b044195967bbdde40bb9be81c4cc0 \
    --hash=sha256:507a24c282e0f42f8ed737cf048572cbf580468da5555764a8331735e9c736b6 \
    --hash=sha256:58acb8ab8e295e6c5ea12f888cbb13cf21511ef2a3303a23f4325c29d17fe5c1 \
    --hash=sha256:5a59cc1c4442bc3d5c703bf720b51138d0bfc173618807c9ee2490a7541dd3d9 \
    --hash=sha256:63bbfd5ded17c4840ac07cd8f1c21ba9d9708141f840b324f422f41b207e3973 \
    --hash=sha256:661c298b4821edebead0c91edd2b00374d67ad7c5a1f7a91d4442633b79d6a72 \
    --hash=sha256:68e62fe11f30d5ca8289242866f0a5291402d8529ca2178ab8afc5c9694ae890 \
    --hash=sha256:7bde5e4cc5c10140859842b9d383af292b22639a4dffb725314baf45968cef80 \
    --hash=sha256:9d2055050ea716bd38b7f7f1579c275386646b4894c155a3e2f3cd62ed41b7c6 \
    --hash=sha256:a48d62ab9d6f4f98c983223a547af44be6ca3691074c31cecced6facd3ba2dc1 \
    --hash=sha256:a931079504ecc49efed7744c476a5c343a92fabf66dec2db95edb1b2fdc770e2 \
    --hash=sha256:ab36d55f9ed2d067327667c2fea18dda018eb628dd6347aa01dda6cf1f5d3836 \
    --hash=sha256:aeae0e330c9f6acd681f647d46cefd30c29f93e3392882e792e82080c9691399 \
    --hash=sha256:b0431303acaea1089ad4b3e9ce4e6518193def1118d4073ca848635ee4ea2e96 \
    --hash=sha256:baed1e86cc735622097354b9d1281406caf42ff42a886d29faa8e8d1630333be \
    --hash=sha256:c1453022f490d2459a11819d83ad1d586e9ff65a12ac3e705ffebd46d3685dcf \
    --hash=sha256:c7659f22557c5a0bc4855cd635f55edec690cc008a40768527762cb9fb263455 \
    --hash=sha256:c8c69575568085ba0b1b10c0249d779a214aea6f6522e949a0fc9fb0fcb449d0 \
    --hash=sha256:c8d2c9fd1f2d16f780d15127abb050d13d1a76c03a4bd87d7e4980e45e511e12 \
    --hash=sha256:ca82be1a1d406ecfe1d25dc16cb33488e5a16bf4438c9fb590484ea29d92478b \
    --hash=sha256:d28630f5854ab07ab1fd4aba756de52326c82e6be15d414b12793f1975048b54 \
    --hash=sha256:dd31f52ea1086513bb9df30f8fcee9b8918323ae067a3d5b78bc826a000712be \
    --hash=sha256:e6e8cff14d6fb0be70a09c0bdc58096f501952d04624ebf867e0e56da2df8960 \
    --hash=sha256:f16c709686a78c727bbbf059f92b0bf41c6fc60deec706d2dc19f529175a6125 \
    --hash=sha256:f53e442b08449d42821fa4a4fba000095af9f62742a500f978a9f557ec44339a \
    --hash=sha256:f81b3b8f3d4e343550fa4baa0e479bba9f2d29ce9c2e9b51d1ce1718d7442fcf \
    --hash=sha256:fb92203a88b3d3053034db775110081c49d28be6551923805e039924093761e4
cryptography==48.0.1 ; platform_machine == 'x86_64' and sys_platform == 'darwin' \
    --hash=sha256:0ee6ea481db1ab889cba043ec1eda17bb9c1ea79db6722f779c3667f9f70322f \
    --hash=sha256:266f4ee051abb2f725b74ef8072b521ce1feacf685a3364fa6a6b45548db791a \
    --hash=sha256:32143b24adb918f078134e1e230f1eb8cc04886b92c28b5f0041aaf3e5699225 \
    --hash=sha256:3752f2dbc8f07a30aad2932c986cea495b03bb554887828225da104f732852b6 \
    --hash=sha256:39489bfca54c7a1f6b297efcd8bc608ab92d16c4ca631b0cad4da46724588b24 \
    --hash=sha256:3e4a1a3232eef2e6c732827d5722db29a0cc8b27af2a4d865b094cf954be9ca1 \
    --hash=sha256:48fe40804d4caa2288f24e70ca8c64c42dd826da0ad7e4f1b41b2128d679e6c8 \
    --hash=sha256:4ab0a343c807bbcd90c971cd1ecf072937cd01847a9e002bef88fb47ac6be577 \
    --hash=sha256:4fdc69f8e4316bcf0c8c8ec1f26f285d12e8142d88d96c876a59a03be3f6ae67 \
    --hash=sha256:66fd0771e7b9c6dcd44cf1120690d2338d16d72795cf40cae2786a39eba65429 \
    --hash=sha256:86be3b1b0b6bf09482fb50a979c508d2950ed95f5621ec77f4e385962006b83a \
    --hash=sha256:88c852a0ae366e262e5a1744b685e6a433dc8788dd2a277e418bf4904203609d \
    --hash=sha256:9a49ca6c81417f6a5edb50375a60cccdd70fa0a91a5211829dbea74eba94d2ac \
    --hash=sha256:b74ca3b8e5ecdd833bf6a002ca41b4793bb27fb8f1c06ffaf2643c9e9140e31b \
    --hash=sha256:eb86ce1af36fe65041b6db9a8bb064ee621a7e5fded0f80d475ec243477cd242 \
    --hash=sha256:f0d27a5696721ef7a672b8c810f6aded391058e0b9486e63e6d93baf765da691 \
    --hash=sha256:fe0180af5bf9236518a087e35bf2d9a347d5f5f51e63c579d683ddff424e3d46
cryptography==51.0.1 ; platform_machine != 'x86_64' or sys_platform != 'darwin' \
    --hash=sha256:0555f595f0c11827b2560d7f426cb8e7f149647fea4c51c459145864aca46d4c \
    --hash=sha256:17805e0fa1d90997b0841d4091e7f96b333af9ad5807f6dfee3ea2e630f5ed54 \
    --hash=sha256:1910e35b139d9521455c7883e17b07d11a47ecbf45c75abf31324e27b0987eae \
    --hash=sha256:1f763c5bcb70bd3edcf94ba085ea576de3e1f8ca77703b7c06838a67762d7483 \
    --hash=sha256:2dee44de9454b6530a36f2eb8cc4945c4240b9c5684f6196b19500c5ab647fff \
    --hash=sha256:4cff43c6fde29acf0466adca952a9be5832e08fc4486d2e2bc500578b15c4854 \
    --hash=sha256:4f5bfcf5736c4ab02a0fe25ae0fd1f9fc4153632e52bbe4a6f61a2cdd89d8ebe \
    --hash=sha256:51cc4746ce08b4c6eb6d923e2951e020f4caf4f42a9859a9e24a6fa9ca448536 \
    --hash=sha256:5aab91224c3816f77309554a2ffa0d00df12c335fee028e17d448678a2bd71c3 \
    --hash=sha256:a9ce87e3b7c2c61e1372b350b2456e8944704f816fb1d9c16e884e783bf013e3 \
    --hash=sha256:ac0637b46738379d47752aba8beeb081fb5872e185616037a9879d5c3bf9d1cd \
    --hash=sha256:aed7bd2c5880af4e8dca50e56433c2f796a024fd6320f6eec904e228fccecae9 \
    --hash=sha256:b5490f60ed5d4f30ac82248c09ed32fbf9c6db71d1bf71037063e4bbd7fce94f \
    --hash=sha256:bd30acaa76c9f3a0037cb2a9250558bf207b98b9fc97dc1322654986f8a789c2 \
    --hash=sha256:da039a0be9bf0d9f45d9993dc73335791f254049fb0acedf83b8af86d6dd99d4 \
    --hash=sha256:e144bf3a24ddf7aeec2310e9ffb56d55fc690e8a2e6f6c1b4bb6a565acc152ce \
    --hash=sha256:ebbced27e4707c8871ba65533b3375a2686592f14a5e928d8006ecce8d548c95 \
    --hash=sha256:f2fba05f966c2b3e7f04b7978ffaf79c6c857d1535b8345968bd81958ff3f89b
pycparser==2.23 ; python_full_version < '3.10' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:78816d4f24add8f10a06d6f05b4d424ad9e96cfebf68a4ddc99c65c0720d00c2 \
    --hash=sha256:e5c6e8d3fbad53479cab09ac03729e0a9faf2bee3db8208a550daf5af81a5934
pycparser==3.11 ; python_full_version == '3.10.*' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:51d5a8ba2be0bbe440b99d2112604c95bbbc3c2748a64260186c541e1729cd80 \
    --hash=sha256:d875f09c3507d00e1aba0eecc6dcadc1352f30fff09dc6bff2f1c2935e97c2bc
pycparser==3.12 ; python_full_version >= '3.11' and implementation_name != 'PyPy' and platform_python_implementation != 'PyPy' \
    --hash=sha256:a076f3f489b39b43ed13563a1dafe42447445bec2e294154ec5c57fcdda4c85e \
    --hash=sha256:f03387877eab82ce01bbdfd0ba7252ee55a90b1c708d5129e2ce915475cf1db6
typing-extensions==4.16.0 ; python_full_version < '3.11' \
    --hash=sha256:481caa481374e813c1b176ada14e97f1f67a4539ce9cfeb3f350d78d6370c2e8 \
    --hash=sha256:dc983d19a509c94dba722ee6abd33940f7c05a89e243c47e907eb4db6f1a43e5

'@

$CheckRelease = @'
"""Was this release really built by the repository's own build.yml, from the release's tag?

    python -I check_release.py --repo OWNER/NAME [--tag TAG] DIR FILE...

DIR holds the release's files and release.sigstore.json, the signature that build.yml publishes with them (a Sigstore
bundle of GitHub's build attestation). Prints one line: who built it, or why not. Exit code 0 only if every FILE is right.
Without --tag, any release's tag will do, and the line names it.

install.sh and install.ps1 carry a copy of this file, so that there is nothing more to download and trust:
change it here, then run python3 .github/embed_check.py. It needs Python 3.9 and `cryptography`, as the client does, and no
network. The steps are those of Sigstore's client specification for a bundle with an entry in the Rekor log
(https://github.com/sigstore/architecture-docs/blob/main/client-spec.md); tests/release_signature.py changes each part.
"""
import argparse
import base64
import calendar
import datetime
import hashlib
import json
import os
import re
import struct
import sys

BUNDLE = "release.sigstore.json"
WORKFLOW = ".github/workflows/build.yml"
# GitHub's fixed numbers of a repository and its owner: they stay when a name changes, and nobody else gets them.
IDS = {"SauersML/currents": ("1427634154", "123714540")}

# Sigstore's public instance, from https://github.com/sigstore/root-signing/blob/main/targets/trusted_root.json: its two
# certificates, the key of the log of certificates and the key of the log of signatures (Rekor).
# When Sigstore changes one, releases signed with the new one are refused here ("not from Sigstore", "another log") until
# it's added. Two things notice that before anybody who installs: .github/workflows/audit.yml compares these with
# Sigstore's list once a day, and build.yml lets this check decide before it drafts a release. New installs then get the
# new roots with the new install.sh. An updater that uses the check already installed needs a release in between: signed
# with the old roots, bringing the new ones. Who misses that release runs install.sh from the web again.
ROOTS = {
    "root": (
        "MIIB9zCCAXygAwIBAgIUALZNAPFdxHPwjeDloDwyYChAO/4wCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2"
        "MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMTEwMDcxMzU2NTlaFw0zMTEwMDUxMzU2NThaMCoxFTATBgNVBAoTDHNpZ3N0b3Jl"
        "LmRldjERMA8GA1UEAxMIc2lnc3RvcmUwdjAQBgcqhkjOPQIBBgUrgQQAIgNiAAT7XeFT4rb3PQGwS4IajtLk3/OlnpgangaB"
        "clYpsYBr5i+4ynB07ceb3LP0OIOZdxexX69c5iVuyJRQ+Hz05yi+UF3uBWAlHpiS5sh0+H2GHE7SXrk1EC5m1Tr19L9gg92j"
        "YzBhMA4GA1UdDwEB/wQEAwIBBjAPBgNVHRMBAf8EBTADAQH/MB0GA1UdDgQWBBRYwB5fkUWlZql6zJChkyLQKsXF+jAfBgNV"
        "HSMEGDAWgBRYwB5fkUWlZql6zJChkyLQKsXF+jAKBggqhkjOPQQDAwNpADBmAjEAj1nHeXZp+13NWBNa+EDsDP8G1WWg1tCM"
        "WP/WHPqpaVo0jhsweNFZgSs0eE7wYI4qAjEA2WB9ot98sIkoF3vZYdd3/VtWB5b9TNMea7Ix/stJ5TfcLLeABLE4BNJOsQ4v"
        "nBHJ"),
    "issuer": (
        "MIICGjCCAaGgAwIBAgIUALnViVfnU0brJasmRkHrn/UnfaQwCgYIKoZIzj0EAwMwKjEVMBMGA1UEChMMc2lnc3RvcmUuZGV2"
        "MREwDwYDVQQDEwhzaWdzdG9yZTAeFw0yMjA0MTMyMDA2MTVaFw0zMTEwMDUxMzU2NThaMDcxFTATBgNVBAoTDHNpZ3N0b3Jl"
        "LmRldjEeMBwGA1UEAxMVc2lnc3RvcmUtaW50ZXJtZWRpYXRlMHYwEAYHKoZIzj0CAQYFK4EEACIDYgAE8RVS/ysH+NOvuDZy"
        "PIZtilgUF9NlarYpAd9HP1vBBH1U5CV77LSS7s0ZiH4nE7Hv7ptS6LvvR/STk798LVgMzLlJ4HeIfF3tHSaexLcYpSASr1kS"
        "0N/RgBJz/9jWCiXno3sweTAOBgNVHQ8BAf8EBAMCAQYwEwYDVR0lBAwwCgYIKwYBBQUHAwMwEgYDVR0TAQH/BAgwBgEB/wIB"
        "ADAdBgNVHQ4EFgQU39Ppz1YkEZb5qNjpKFWixi4YZD8wHwYDVR0jBBgwFoAUWMAeX5FFpWapesyQoZMi0CrFxfowCgYIKoZI"
        "zj0EAwMDZwAwZAIwPCsQK4DYiZYDPIaDi5HFKnfxXx6ASSVmERfsynYBiX2X6SJRnZU84/9DZdnFvvxmAjBOt6QpBlc4J/0D"
        "xvkTCqpclvziL6BCCPnjdlIB3Pu3BxsPmygUY7Ii2zbdCdliiow="),
    "certificate_log": (
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAEiPSlFi0CmFTfEjCUqF9HuCEcYXNKAaYalIJmBZ8yyezPjTqhxrKBpMnaocVt"
        "LJBI1eM3uXnQzQGAJdJ4gs9Fyw=="),
    "log": (
        "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE2G2Y+2tabdTV5BcGiBIx0a9fAFwrkBbmLSGtks4L3qX6yYY0zufBnhC8Ur/i"
        "y55GhWP/9A/bY2LhC30M9+RYtw=="),
    "log_name": "rekor.sigstore.dev",
}

# The releases from before release.sigstore.json was published: the SHA-256 of each one's SHA256SUMS. Each was checked on
# 2026-12-25 with gh attestation verify: built by build.yml from its tag (up to v0.4.4 as SauersML/islandmail).
OLD = {
    "v0.5.2": "8251cb8e231d0d9be0a5d3902310a823b31fc7e83f524377aba3956a23da0d96",
    "v0.5.1": "0a5e846084666026f5e722407b659ed5a152bfdaf7b3768e968d0f51555601df",
    "v0.5.0": "56c5b7cb8c6592abcb69e18539420298d9da7c4b57fb689a631d003b439b0162",
    "v0.4.4": "45cfaa7ec107af5b50602f6f371dd134927fa9936c6d89bcb39ecf8defb47de9",
    "v0.4.3": "2a1351be9de7712c8961feff309549872872b036cc89cc9f5a754cd6d7c30440",
    "v0.4.2": "d42ce97fa854b915f6a68995507c2934cd9ab38b5cd4c91cbe10973c15d58428",
    "v0.4.1": "4a64166d95dc904d9f005de00e3bc4079156605549d0a4d379362867771eb76a",
    "v0.4.0": "fc570b32674247b5cd049046e2c56fe9a54bacd773723602fe69ddf4b29c3818",
    "v0.3.0": "e88d521dd1615e05087b6b0e8972b6a60f2d3cff843b1822a6915dad6d87855a",
    "v0.2.5": "709fd3a346cc75e4cb66cf4f755d36814265c1a933a3657064cde76819f78373",
    "v0.2.4": "17449c0501bbd7ea5aec53da02659373c41a7c04fa7588f2ca2fe6575841a479",
    "v0.2.3": "8a9fdb15d5f936eefc4b8a02779601b7d4771e6a537b661e5461ad7f38df8433",
    "v0.2.2": "42f7cea5438f3e15aec0913f4c6ecbce340053899f120589e3c069aef1e5acce",
    "v0.2.1": "21f7761fd0b066f0c69cb29677429568f98bd2a2cd304a9172291e0a632f49ff",
    "v0.2.0": "f8c80046a998d134488df4d7948b5d2911fe43cc8f7e5ca373666ec94da9cacb",
    "v0.1.1": "a067dd4ec60f698b876714cd8128b08258ceb3ef80b49a2ae3f74bc4bbde1951",
    "v0.1.0": "7b56169ad514e89ff1a24626608d26b561b5d1651c1d342d955de5d9487fce8a",
}


class Refused(Exception):
    pass


def need(ok, why):
    if not ok:
        raise Refused(why)


def b64(text):
    return base64.b64decode(text, validate=True)


def sha256(data):
    return hashlib.sha256(data).digest()


def signed(key, signature, data, why):
    from cryptography.exceptions import InvalidSignature
    from cryptography.hazmat.primitives import hashes
    from cryptography.hazmat.primitives.asymmetric import ec
    need(isinstance(key, ec.EllipticCurvePublicKey) and isinstance(key.curve, ec.SECP256R1), why + " (another kind of key)")
    try:
        key.verify(signature, data, ec.ECDSA(hashes.SHA256()))
    except InvalidSignature:
        raise Refused(why) from None


def log_time(entry, body, key, key_id):
    """When the log took the entry: the log's signature over the entry with its time (the inclusion promise)."""
    at = int(entry["integratedTime"])
    promise = {"body": base64.b64encode(body).decode(), "integratedTime": at, "logID": key_id.hex(), "logIndex": int(entry["logIndex"])}
    signed(key, b64(entry["inclusionPromise"]["signedEntryTimestamp"]),
           json.dumps(promise, sort_keys=True, separators=(",", ":")).encode(), "the log did not sign its entry's time")
    return datetime.datetime.fromtimestamp(at, datetime.timezone.utc)


def in_log(entry, body, key, key_id, name):
    """The entry is in the log: the path from it to the root of the log's tree (RFC 6962), and the log's signature on that root."""
    proof = entry["inclusionProof"]
    index, size, path = int(proof["logIndex"]), int(proof["treeSize"]), [b64(h) for h in proof["hashes"]]
    need(0 <= index < size and all(len(h) == 32 for h in path), "its place in the log is impossible")
    inner = (index ^ (size - 1)).bit_length()
    need(len(path) == inner + bin(index >> inner).count("1"), "its path in the log has the wrong length")
    node = sha256(b"\0" + body)
    for i, other in enumerate(path):
        node = sha256(b"\1" + (node + other if i < inner and not index >> i & 1 else other + node))
    need(node == b64(proof["rootHash"]), "it is not in the log")
    # The signed state of the log: name, size and root, an empty line, then signatures "- NAME BASE64" (with a long dash).
    note = proof["checkpoint"]["envelope"]
    need(note.count("\n\n") == 1, "the log's state can't be read")
    text, signatures = note.split("\n\n")
    lines = text.split("\n")
    need(len(lines) >= 3 and lines[0].startswith(name + " - "), "the log's state is another log's")
    need(lines[1] == str(size) and b64(lines[2]) == node, "the log's state is not the one of this entry")
    mine = [s for n, s in re.findall("^\u2014 (\\S+) (\\S+)$", signatures, re.M) if n == name and b64(s)[:4] == key_id[:4]]
    need(len(mine) == 1, "the log did not sign its state")
    signed(key, b64(mine[0])[4:], (text + "\n").encode(), "the log did not sign its state")


def certificate_logged(cert, issuer, key, key_id):
    """The certificate is in the public log of certificates: that log's signed promise inside it (RFC 6962, 3.2)."""
    from cryptography import x509
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.x509.certificate_transparency import LogEntryType, Version
    why = "its certificate is not in the log of certificates"
    try:
        promises = list(cert.extensions.get_extension_for_class(x509.PrecertificateSignedCertificateTimestamps).value)
    except x509.ExtensionNotFound:
        raise Refused(why) from None
    ours = [p for p in promises if p.log_id == key_id and p.version == Version.v1
            and p.entry_type == LogEntryType.PRE_CERTIFICATE and isinstance(p.signature_hash_algorithm, hashes.SHA256)]
    need(bool(ours), why)
    of = sha256(issuer.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo))
    tbs = cert.tbs_precertificate_bytes
    for p in ours:
        ms = calendar.timegm(p.timestamp.timetuple()) * 1000 + p.timestamp.microsecond // 1000
        try:
            signed(key, p.signature, struct.pack("!BBQH", 0, 0, ms, 1) + of + struct.pack("!I", len(tbs))[1:] + tbs
                   + struct.pack("!H", len(p.extension_bytes)) + p.extension_bytes, why)
            return
        except Refused:
            pass
    raise Refused(why)


def certificate_right(cert, issuer, root, at):
    """The certificate comes from Sigstore, was valid when the log took the entry, and is one for signing programs."""
    from cryptography import x509
    from cryptography.exceptions import InvalidSignature
    from cryptography.x509.oid import ExtendedKeyUsageOID, ExtensionOID
    for c, by in ((root, root), (issuer, root), (cert, issuer)):
        try:
            c.verify_directly_issued_by(by)
        except (InvalidSignature, ValueError, TypeError):
            raise Refused("its certificate is not from Sigstore") from None
        need(c.not_valid_before_utc <= at <= c.not_valid_after_utc, "its certificate was not valid when it was signed")
    known = (ExtensionOID.KEY_USAGE, ExtensionOID.EXTENDED_KEY_USAGE, ExtensionOID.SUBJECT_ALTERNATIVE_NAME, ExtensionOID.BASIC_CONSTRAINTS)
    need(all(e.oid in known for e in cert.extensions if e.critical), "its certificate asks for something unknown")
    try:
        use = cert.extensions.get_extension_for_class(x509.KeyUsage).value
        purpose = list(cert.extensions.get_extension_for_class(x509.ExtendedKeyUsage).value)
    except x509.ExtensionNotFound:
        raise Refused("its certificate is not one for signing programs") from None
    ca = [e.value.ca for e in cert.extensions if e.oid == ExtensionOID.BASIC_CONSTRAINTS]
    need(use.digital_signature and not use.key_cert_sign and purpose == [ExtendedKeyUsageOID.CODE_SIGNING] and not any(ca),
         "its certificate is not one for signing programs")


def built_by(cert, repo, tag):
    """The build that got the certificate, as GitHub told Sigstore (https://github.com/sigstore/fulcio/blob/main/docs/oid-info.md)."""
    from cryptography import x509

    def said(number):
        oid = x509.ObjectIdentifier("1.3.6.1.4.1.57264.1.%d" % number)
        try:
            der = cert.extensions.get_extension_for_oid(oid).value.value
        except x509.ExtensionNotFound:
            raise Refused("its certificate doesn't say who built it") from None
        n, start = der[1], 2   # a DER UTF8String
        if n == 0x81:
            n, start = der[2], 3
        need(der[0] == 0x0c and (n < 0x80 or start == 3) and len(der) == start + n, "its certificate doesn't say who built it")
        return der[start:].decode()

    home = "https://github.com/" + repo
    need(said(8) == "https://token.actions.githubusercontent.com", "it was not signed by a build on GitHub")
    need(said(12) == home, "it was built by %s, not by %s" % (said(12), home))
    if repo in IDS:
        need((said(15), said(17)) == IDS[repo], "it was built by another repository with the name " + repo)
    ref = said(14)
    m = re.fullmatch("refs/tags/(v[0-9][0-9A-Za-z.+-]*)", ref)
    need(m, "it was built from %s, which is not a release's tag" % ref)
    need(tag in (None, m.group(1)), "its signature is for %s, not for %s" % (m.group(1), tag))
    signer = "%s/%s@%s" % (home, WORKFLOW, ref)
    names = cert.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    uris = [n.value for n in names if isinstance(n, x509.UniformResourceIdentifier)]
    need(len(list(names)) == 1 and uris == [signer] and said(9) == signer and said(18) == signer,
         "it was built by %s, not by %s" % (", ".join(uris) or "something without an address", signer))
    need(said(11) == "github-hosted", "it was not built on one of GitHub's own computers")
    return m.group(1)


def check_bundle(bundle, digests, repo, tag, roots=None):
    """The tag that `bundle` proves for these files ({name: SHA-256 in hex}); Refused if it proves none, or not `tag`."""
    from cryptography import x509
    from cryptography.hazmat.primitives import serialization
    roots = roots or ROOTS
    need(bundle["mediaType"] in ("application/vnd.dev.sigstore.bundle.v0.3+json", "application/vnd.dev.sigstore.bundle+json;version=0.3"),
         "its signature is of a kind this check doesn't know")
    material, envelope = bundle["verificationMaterial"], bundle["dsseEnvelope"]
    cert_der = b64(material["certificate"]["rawBytes"])
    cert = x509.load_der_x509_certificate(cert_der)
    root, issuer = (x509.load_der_x509_certificate(b64(roots[k])) for k in ("root", "issuer"))
    entries = material.get("tlogEntries") or []
    need(len(entries) == 1, "it has no entry in the public log of signatures" if not entries else "it has more than one log entry")
    entry = entries[0]
    need(entry["kindVersion"] == {"kind": "dsse", "version": "0.0.1"}, "its log entry is of a kind this check doesn't know")

    # The log: it signed the entry with its time, and the entry is in it.
    log_key, log_id = serialization.load_der_public_key(b64(roots["log"])), sha256(b64(roots["log"]))
    need(b64(entry["logId"]["keyId"]) == log_id, "its log entry is from another log")
    body = b64(entry["canonicalizedBody"])
    at = log_time(entry, body, log_key, log_id)
    in_log(entry, body, log_key, log_id, roots["log_name"])

    # The certificate: from Sigstore, valid at that time, in the log of certificates, and given to the right build.
    certificate_right(cert, issuer, root, at)
    ct = b64(roots["certificate_log"])
    certificate_logged(cert, issuer, serialization.load_der_public_key(ct), sha256(ct))
    tag = built_by(cert, repo, tag)

    # The signature: made with the certificate's key over what is stated, and the log's entry is about this very signature.
    need(len(envelope["signatures"]) == 1, "it doesn't have exactly one signature")
    signature, kind, stated = envelope["signatures"][0]["sig"], envelope["payloadType"], b64(envelope["payload"])
    need(kind == "application/vnd.in-toto+json", "what it states is of a kind this check doesn't know")
    signed(cert.public_key(), b64(signature), b"DSSEv1 %d %s %d %s" % (len(kind), kind.encode(), len(stated), stated),
           "what it states was changed after it was signed")
    logged = json.loads(body)
    pem = cert.public_bytes(serialization.Encoding.PEM)
    need((logged["kind"], logged["apiVersion"]) == ("dsse", "0.0.1")
         and logged["spec"]["payloadHash"] == {"algorithm": "sha256", "value": sha256(stated).hex()}
         and [(b64(s["signature"]), b64(s["verifier"])) for s in logged["spec"]["signatures"]] == [(b64(signature), pem)],
         "its log entry is about another signature")

    # What is stated: these files, by name and content.
    statement = json.loads(stated)
    need((statement["_type"], statement["predicateType"]) == ("https://in-toto.io/Statement/v1", "https://slsa.dev/provenance/v1"),
         "what it states is of a kind this check doesn't know")
    names = [s["name"] for s in statement["subject"]]
    need(len(names) == len(set(names)), "it names a file twice")
    right = {s["name"]: s["digest"]["sha256"] for s in statement["subject"]}
    need(digests, "there is no file to check")
    for name, digest in digests.items():
        need(name in right, "%s is not among the files that were signed" % name)
        need(digest == right[name], "%s is not the file that was signed" % name)
    return tag


def check_old(folder, digests, tag):
    """A release from before the bundles: its SHA256SUMS is the one known here, and the files are those it lists."""
    with open(os.path.join(folder, "SHA256SUMS"), "rb") as f:
        sums = f.read()
    need(sha256(sums).hex() == OLD[tag], "its SHA256SUMS is not the one %s was published with" % tag)
    right = {}
    for line in sums.decode().splitlines():
        digest, name = line.split(None, 1)
        right[name.lstrip("*")] = digest
    for name, digest in digests.items():
        need(name == "SHA256SUMS" or right.get(name) == digest, "%s is not the file %s was published with" % (name, tag))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--repo", required=True)
    ap.add_argument("--tag")
    ap.add_argument("folder")
    ap.add_argument("files", nargs="+")
    a = ap.parse_args()
    try:
        digests = {}
        for name in a.files:
            try:
                with open(os.path.join(a.folder, name), "rb") as f:
                    digests[name] = sha256(f.read()).hex()
            except FileNotFoundError:
                raise Refused("%s is missing" % name)
            except OSError:
                raise Refused("%s can't be read" % name)
        path = os.path.join(a.folder, BUNDLE)
        if not os.path.exists(path) and a.repo in IDS and a.tag in OLD:
            check_old(a.folder, digests, a.tag)
            print("%s is from before releases came with a signature file; its files are the ones it was published with" % a.tag)
            return 0
        need(os.path.exists(path), "it has no signature (%s)" % BUNDLE)
        with open(path, "rb") as f:
            bundle = json.load(f)
        print("signature is right: built by %s from %s" % (a.repo, check_bundle(bundle, digests, a.repo, a.tag)))
        return 0
    except Refused as e:
        print(e)
    except Exception:   # whatever is odd about the file: not proven, so refused
        print("its signature can't be checked: %s is broken or not a signature" % BUNDLE)
    return 1


if __name__ == "__main__":
    sys.exit(main())

'@

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("currents-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
# Python, pip and uv take modules and settings from the current folder, which may be anybody's repository: all is done in
# $tmp. Of the variables for them only those stay that say how to reach a package index, not those that change what is installed.
if ($From) { $From = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($From) }
$kept = @{}
$ready = $newVenv = $script:Exchanged = $null   # deleted at the end: never what a variable of this name holds in the user's own session (irm | iex)
Push-Location -LiteralPath $tmp
$coming = @{}
try {
    foreach ($n in "PYTHONPATH", "PYTHONHOME", "PIP_REQUIREMENT", "PIP_CONSTRAINT", "PIP_EDITABLE", "PIP_TARGET", "PIP_PREFIX", "PIP_ROOT", "PIP_USER", "PIP_PYTHON",
        "UV_WORKING_DIR", "UV_WORKING_DIRECTORY", "UV_PROJECT", "UV_CONSTRAINT", "UV_OVERRIDE", "UV_BUILD_CONSTRAINT", "UV_EXCLUDE", "UV_NO_VERIFY_HASHES") {
        $value = [Environment]::GetEnvironmentVariable($n)
        if ($null -ne $value) { $kept[$n] = $value; Remove-Item "Env:\$n" }
    }
    if ($From) {
        Write-Host "Installing currents (x86_64-windows) from $From"
    } else {
        if (-not $Tag) {
            Write-Host "currents: looking for the newest release"
            # The latest release's tag: where its page redirects. Invoke-WebRequest keeps that address in another place in
            # each PowerShell.
            $latest = "https://github.com/$Repo/releases/latest"
            try {
                $ask = [Net.WebRequest]::Create($latest)
                $ask.Method = "HEAD"
                $ask.Timeout = 20000
                $answer = $ask.GetResponse()
                $Tag = $answer.ResponseUri.Segments[-1]
                $answer.Close()
            } catch { Write-Host "$_" }
            $isSaid = "the newest release is said to be $Tag"
            if ($Tag -notmatch '^v[0-9]') {
                # Some networks let the downloads through and refuse the page that names the newest one.
                if (-not $Release) { Die "could not find the newest release at ${latest}: try again later, or give its version with -Tag. Nothing was changed" }
                $Tag = $Release
                $isSaid = "which release is the newest can't be seen from here, and this script brings $Tag"
                Write-Host "Which release is the newest can't be seen from here ($latest doesn't answer), so this installs $Tag, which this script came with"
            }
            # A trial's own script brings that trial; as the newest release only a finished one counts.
            $finished = if ($isSaid -like "which *") { '^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?\z' } else { '^v[0-9]+\.[0-9]+\.[0-9]+\z' }
            if ($Tag -notmatch $finished) { Die "the newest release is said to be $Tag, which is not a finished one. Nothing was changed. If you want it, run this again and give its version with -Tag" }
            # Somebody who can choose what is shown as the newest release could pass off an old one, with its right signature.
            $newer = $false
            $newest = [version]($Tag.Substring(1) -replace '-.*')
            $here = @("currents-node.exe", "islandmail-node.exe") | ForEach-Object { Join-Path $BinDir $_ } | Where-Object { Test-Path $_ } | Select-Object -First 1
            if ($here) {
                try {
                    $have = "$(& $here --version)".Trim().Split(" ")[-1]
                    $number = [version]($have -replace '-.*')
                    # A trial is older than the finished one of its number; which of two trials is newer, nobody can tell from here.
                    $newer = $number -gt $newest -or ($number -eq $newest -and $Tag -match '-' -and "v$have" -ne $Tag)
                } catch { }  # one that doesn't run has no version
            }
            if ($newer) { Die "v$have is here, and $isSaid. Nothing was changed. If you want the older one, run this again with -Tag $Tag" }
        }
        if ($Tag -in "v0.3.1", "v0.3.2", "v0.3.3") {
            Die "$Tag is not installed: it's a trial of an older program, mailnode, without a signature. Nothing was changed. Its files: https://github.com/$Repo/releases/tag/$Tag"
        }
        Write-Host "Installing currents $Tag (x86_64-windows)"
    }

    # Everything downloads at once, and meanwhile Python gets ready.
    $packed = "currents-node-x86_64-windows.exe.xz"   # a fourth to download; releases before v0.5.9 have only the program as it is
    foreach ($f in "SHA256SUMS", $packed, "currents.py", "requirements.txt", "pi-currents.ts", "opencode-currents.js", "release.sigstore.json") {
        $coming[$f] = Start-ReleaseFile $f
    }

    $script = Join-Path $tmp "check_release.py"
    [IO.File]::WriteAllText($script, $CheckRelease)
    $packages = Join-Path $tmp "get_packages.py"
    [IO.File]::WriteAllText($packages, $GetPackages)
    $needed = Join-Path $tmp "requirements-check.txt"
    [IO.File]::WriteAllText($needed, $Requirements)
    $WhatFor = $(if ($From -and -not $Tag -and -not (Test-Path (Join-Path $From "release.sigstore.json"))) { "Nothing was changed. " } else { "It is for checking the signature; nothing was changed. " })
    # With the client's own environment where there is one, else with one that goes away again, or with the packages' own files.
    $venv = Join-Path $Share "venv"
    # An exchange that was cut off between its two steps.
    if (-not (Test-Path -LiteralPath $venv) -and (Test-Path -LiteralPath "$venv.old")) { [IO.Directory]::Move("$venv.old", $venv) }
    $checker = @((Join-Path $venv "Scripts\python.exe"), "-I", "-B")
    $how = "own"
    $fetching = $null
    # Whoever has an index of their own for Python packages gets them from there.
    $ownIndex = $env:PIP_INDEX_URL -or $env:PIP_NO_INDEX -or $env:PIP_CONFIG_FILE -or $env:UV_INDEX_URL -or $env:UV_DEFAULT_INDEX -or
        @("$env:APPDATA\pip\pip.ini", "$HOME\pip\pip.ini", "$env:ProgramData\pip\pip.ini" | Where-Object { (Test-Path $_) -and (Select-String -Quiet '^\s*(index-url|no-index)\s*=' $_) })
    if (-not (Test-Path $checker[0]) -or (Quiet $checker[0] @("-I", "-B", "-c", "from cryptography import x509; import cryptography, sys; sys.exit(int(cryptography.__version__.split('.')[0]) < 42)")) -ne 0 -or
        (Quiet $checker[0] @("-I", "-B", $packages, "whole")) -ne 0) {
        $how = "venv"
        if (-not (Find-Program "uv")) {
            $python = @(Find-Python)
            if (-not $python) { No-Python }
            if (-not $ownIndex) { $fetching = Start-Beside $python[0] (@($python | Select-Object -Skip 1) + @("-I", "-B", $packages, "fetch", (Join-Path $tmp "packages"))) "packages" }
        }
        if ($fetching -and (Wait-Beside $fetching) -eq 0) {
            $how = "packages"
            $with = Join-Path $tmp "with_packages.py"
            [IO.File]::WriteAllText($with, "import runpy, sys`nsys.path.insert(0, sys.argv[1])`nsys.argv = sys.argv[2:]`nrunpy.run_path(sys.argv[0], run_name='__main__')`n")
            $checker = @($python) + @("-I", "-B", $with, (Join-Path $tmp "packages"))
        } else {
            if ($fetching) { Write-Host "  the Python packages come through pip: $(Get-Content (Join-Path $tmp "packages.err") -ErrorAction SilentlyContinue | Select-Object -Last 1)" }
            Step-Downloads 10
            New-Venv (Join-Path $tmp "venv") @("-r", $needed)
            $checker = @((Join-Path $tmp "venv\Scripts\python.exe"), "-I", "-B")
        }
    }

    # Every file against SHA256SUMS: finds a broken download.
    if (-not (Wait-ReleaseFile "SHA256SUMS")) { Die "$(if ($From) { $From } else { $Tag }) has no SHA256SUMS" }
    $sums = @{}
    foreach ($line in Get-Content (Join-Path $tmp "SHA256SUMS")) {
        $parts = $line -split '\s+\*?', 2
        if ($parts.Count -eq 2) { $sums[$parts[1].Trim()] = $parts[0].ToLower() }
    }
    # A release from before the new name (-Tag v0.4.4, to go back) has its files under the old one.
    $was = "currents"
    if (-not $sums.ContainsKey("currents-node-x86_64-windows.exe") -and $sums.ContainsKey("islandmail-node-x86_64-windows.exe")) { $was = "islandmail" }
    $NodeAsset = "$was-node-x86_64-windows.exe"  # Windows on Arm runs it under x64 emulation
    $pi = "pi-$was.ts"  # Pi's extension and OpenCode's plugin, in the releases that ship them
    $opencode = "opencode-$was.js"
    $Files = @($(if (Wait-ReleaseFile $packed "the program") { $packed } else { $NodeAsset }), "$was.py", "requirements.txt")
    foreach ($f in $pi, $opencode) { if ($sums.ContainsKey($f)) { $Files += $f } }
    function Test-Sum([string]$f) {
        if (-not $sums.ContainsKey($f)) { Die "SHA256SUMS has no line for $f" }
        # Not Get-FileHash: a Windows PowerShell that a program from PowerShell 7 started doesn't find it.
        $got = [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([IO.File]::ReadAllBytes((Join-Path $tmp $f)))).Replace("-", "").ToLower()
        if ($got -ne $sums[$f]) { if (Full-Disk) { No-Room }; Die "checksum mismatch for ${f}: refusing to install" }
    }
    foreach ($f in $Files) {
        if (-not $coming.ContainsKey($f)) { Get-ReleaseFile $f } elseif (-not (Wait-ReleaseFile $f)) { Get-ReleaseFile $f }
        Test-Sum $f
    }
    Write-Host "  checksums match SHA256SUMS"

    # Then their signature: finds files that somebody else put there. Until it is right, nothing outside $tmp is touched, and
    # nothing of the release runs. Without a signature (404) the check says what that means: a release from before there was one, or a newer one.
    $signed = Wait-ReleaseFile "release.sigstore.json" "the signature"
    if ($From -and -not $signed -and -not $Tag) {
        Write-Host "  not checked who built them: $From has no release.sigstore.json"
    } else {
        $ask = @($checker | Select-Object -Skip 1) + @($script, "--repo", $Repo)
        if ($Tag) { $ask += @("--tag", $Tag) }
        $eap = $ErrorActionPreference; $ErrorActionPreference = "Continue"
        try { $said = (& $checker[0] @ask $tmp SHA256SUMS @Files 2>$null | Out-String).Trim(); $right = $LASTEXITCODE -eq 0 } finally { $ErrorActionPreference = $eap }
        if (-not $said) { $right = $false; $said = "the check of its signature did not run" }
        if (-not $right) { Die "$(if ($Tag) { $Tag } else { $From }) is not installed: $said. Nothing was changed" }
        Write-Host "  $said"
    }
    $WhatFor = ""

    # The packed program, now that it is known to be the right one. What comes out has its line in SHA256SUMS, too.
    if ($Files[0] -eq $packed) {
        $unxz = Join-Path $tmp "unxz.py"
        [IO.File]::WriteAllText($unxz, "import lzma, shutil, sys`nwith lzma.open(sys.argv[1]) as packed, open(sys.argv[2], 'wb') as out:`n    shutil.copyfileobj(packed, out, 1 << 20)`n")
        if ((Quiet $checker[0] (@($checker | Select-Object -Skip 1) + @($unxz, (Join-Path $tmp $packed), (Join-Path $tmp $NodeAsset)))) -ne 0) { Get-ReleaseFile $NodeAsset }
        Test-Sum $NodeAsset
    }

    New-Item -ItemType Directory -Force -Path $BinDir, $Share | Out-Null
    # All that needs room is written beside what is there, and takes its place only when the last of it is whole: on a full disk the
    # programs that are here go on.
    $WhatFor = "The installed programs were not changed. "
    $program = Join-Path $tmp $NodeAsset
    $ready = New-Object Collections.ArrayList     # the new files. Deleted at the end where they are still there
    $changes = New-Object Collections.ArrayList   # each: the new file, its place, and how the old one is called meanwhile
    function Add-New([string]$to, [string]$from, [string]$text, [string]$aside = "old", [string]$new = "$to.new") {
        [void]$ready.Add($new)
        Again { if ($from) { Copy-Item -LiteralPath $from -Destination $new -Force } else { [IO.File]::WriteAllText($new, $text) } }
        [void]$changes.Add(@($new, $to, $aside))
    }
    # The program has to run here before it takes the place of the one that does.
    $node = Join-Path $BinDir "currents-node.exe"
    $newNode = Join-Path $BinDir "currents-node.new.exe"
    Add-New $node $program -new $newNode
    & $newNode --version
    if ($LASTEXITCODE -ne 0) { Die "this release's currents-node does not run here. $WhatFor" }
    $oldNode = Join-Path $BinDir "islandmail-node.exe"  # the old command: only where something from before the new name is
    $before = $was -eq "islandmail"
    foreach ($f in $oldNode, (Join-Path $HOME ".islandmail"), (Join-Path $HOME ".local\share\islandmail")) { if (Test-Path -LiteralPath $f) { $before = $true } }
    if ($before) { Add-New $oldNode $program }
    Add-New (Join-Path $Share "requirements.txt") (Join-Path $tmp "requirements.txt")
    Add-New (Join-Path $Share "currents.py") (Join-Path $tmp "$was.py")
    Add-New (Join-Path $Share "check_release.py") (Join-Path $tmp "check_release.py")   # `currents update` checks the next release's installer with it before that runs
    if ($sums.ContainsKey($pi)) { Add-New (Join-Path $Share $pi) (Join-Path $tmp $pi) }
    if ($sums.ContainsKey($opencode)) {  # OpenCode takes a plugin as a folder
        $folder = Join-Path $Share "opencode-currents"
        New-Item -ItemType Directory -Force -Path $folder | Out-Null
        Add-New (Join-Path $folder "index.js") (Join-Path $tmp $opencode)
    }

    # The command: currents.exe is the node's program under that name, which starts the client (client.rs). The program of an older
    # release (-Tag) can't: there currents.cmd does it, as that release has it. Other installers use this folder, too: a program
    # of that name that isn't ours stays as it is. The same goes for the old name, islandmail.exe, on a computer that had it.
    $cmd = Join-Path $BinDir "currents.cmd"
    # What is written in the program's file says which it is. It isn't started for that: v0.5.2, given a word it doesn't know, was seen to hang.
    $has = { param($file, $words) [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($file)).Contains($words) }
    # $exe is there and not the installer's.
    $foreign = {
        $script:Ours = $true
        if (Test-Path -LiteralPath $exe) { Again { $script:Ours = & $has $exe "currents-node keygen SEED_FILE" } }
        -not $script:Ours
    }
    # One that runs, as `currents update` does, can only be renamed: to .replaced1 and so on, which go away with the next start of the new one, or here.
    $gone = { Get-ChildItem -LiteralPath $BinDir -Filter "$(Split-Path -Leaf $exe).replaced*" | Remove-Item -Force -ErrorAction SilentlyContinue }
    $exe = Join-Path $BinDir "currents.exe"
    $starts = & $has $program "currents.exe starts the client"
    $ours = -not (& $foreign)
    if (-not $ours) {
        Write-Host "note: $exe is not the installer's, so it stays as it is, and ``currents`` starts that program, not Currents. To have Currents there, move it away and install again. Until then the command is $cmd"
    }
    & $gone
    if ($starts -and $ours) {
        Add-New $exe $program -aside "replaced"
        # Lines that name currents.cmd go on working.
        $wrapper = "@rem For lines that name this file, installed by install.ps1. The command is currents.exe beside it.`r`n@`"%~dp0currents.exe`" %*`r`n"
    } else {
        # It finds its folder by itself: cmd reads this file in the system's old code page, which garbles an accent in the home's name.
        $wrapper = "@echo off`r`nrem Currents client, installed by install.ps1: its own Python environment, the node binary beside it on PATH.`r`n" +
            "set `"PATH=%~dp0;%PATH%`"`r`nfor %%I in (`"%~dp0..\share\currents`") do set `"CURRENTS_SHARE=%%~fI`"`r`n" +
            "`"%CURRENTS_SHARE%\venv\Scripts\python.exe`" -I `"%CURRENTS_SHARE%\currents.py`" %*`r`n"
    }
    Add-New $cmd -text $wrapper -aside "replaced"
    if ($ours -and -not $starts) { [void]$changes.Add(@("", $exe, "replaced")) }   # it goes away: it would go before the .cmd
    # The old name, only on a computer that had it. Until v0.5.13 this .cmd came to every computer: there it stays, and nothing more by that name comes.
    $oldCmd = Join-Path $BinDir "islandmail.cmd"
    if (-not $before -and -not (Test-Path -LiteralPath $oldCmd)) {
    } elseif ((Test-Path $oldCmd) -and -not (Select-String -Quiet -SimpleMatch "installed by install.ps1" $oldCmd)) {
        Write-Host "note: $oldCmd is not the installer's, so it stays as it is"
    } else {
        Add-New $oldCmd -text "@rem The old name of currents, installed by install.ps1.`r`n@`"%~dp0$(if ($starts -and $ours) { "currents.exe" } else { "currents.cmd" })`" %*`r`n" -aside "replaced"
    }
    $exe = Join-Path $BinDir "islandmail.exe"
    if ($before) {
        if (& $foreign) { Write-Host "note: $exe is not the installer's, so it stays as it is" }
        else {
            & $gone
            if (& $has $program "islandmail.exe does too") { Add-New $exe $program -aside "replaced" }
            else { [void]$changes.Add(@("", $exe, "replaced")) }   # an older release: it would go before the .cmd, and start a node
        }
    }

    # The client's private Python environment. The one that is in use is never worked in: a new one is made beside it, looked at, and only
    # then takes its place. The packages' own files need no pip in it, which takes several seconds.
    $same = [IO.File]::ReadAllText((Join-Path $tmp "requirements.txt")).Replace("`r", "").Trim() -eq $Requirements.Replace("`r", "").Trim()
    $vpy = Join-Path $venv "Scripts\python.exe"
    $newVenv = "$venv.new"
    $runs = { param($python) (Test-Path $python) -and $(if ($same) { Quiet $python @("-I", "-B", $packages, "there") } else { Quiet $python @("-I", "-B", "-c", "from cryptography import x509") }) -eq 0 }
    if (-not ($same -and $how -eq "own" -and (& $runs $vpy))) {
        Remove-Item -Recurse -Force -LiteralPath $newVenv -ErrorAction SilentlyContinue
        $newPy = Join-Path $newVenv "Scripts\python.exe"
        # Of the same Python as the one that is there, if that runs.
        $base = @(if ((Test-Path $vpy) -and (Quiet $vpy @("-I", "-B", "-c", "import sys; sys.exit(sys.version_info < (3, 9))")) -eq 0) { $vpy })
        $done = $false
        if ($same -and $how -eq "venv" -and -not $base) { $done = (Move-Venv (Join-Path $tmp "venv") $newVenv) -and (& $runs $newPy) }
        elseif ($same) {
            $files = Join-Path $tmp "packages"
            if ($how -eq "own" -and -not $ownIndex -and (Quiet $vpy @("-I", "-B", $packages, "fetch", $files)) -eq 0) { $how = "packages" }
            if ($how -eq "packages") {
                $by = @(if ($base) { $base } else { $python })
                if ((Quiet $by[0] (@($by | Select-Object -Skip 1) + @("-I", "-B", "-m", "venv", "--without-pip", $newVenv))) -eq 0) {
                    Copy-Item (Join-Path $files "*") (Join-Path $newVenv "Lib\site-packages") -Recurse
                    $done = & $runs $newPy
                }
            }
        }
        if (-not $done) {
            Remove-Item -Recurse -Force -LiteralPath $newVenv -ErrorAction SilentlyContinue
            New-Venv $newVenv @("-r", (Join-Path $tmp "requirements.txt")) $base
            if (-not (& $runs $newPy)) { Die "the new Python environment for the client does not run: $LastLine. $WhatFor" }
        }
        try { Set-Venv $newVenv $venv { & $runs $vpy } } catch { Die "the new Python environment could not take its place: $("$_".Trim()). $WhatFor" }
    }
    # From here on nothing needs room. A running exe cannot be overwritten but can be renamed: each old file is moved aside first. One moved
    # aside earlier may still run, and then can't be deleted: this one gets another name. If one can't take its place, all are as
    # they were, the environment, too: the next release's client may want other packages than this one.
    $clear = { foreach ($exe in $node, $oldNode) {
        Get-ChildItem -LiteralPath $BinDir -Filter "$(Split-Path -Leaf $exe).old*" | Remove-Item -Force -ErrorAction SilentlyContinue
    } }
    & $clear
    $moved = New-Object Collections.ArrayList   # each: the place, and where the old one is now
    try {
        foreach ($change in $changes) {
            $new, $to, $word = $change
            $aside = ""
            if (Test-Path -LiteralPath $to) {
                for ($n = 1; $true; $n++) {
                    $free = "$to.$word$n"
                    Remove-Item -Force -LiteralPath $free -ErrorAction SilentlyContinue
                    if (-not (Test-Path -LiteralPath $free)) { break }
                }
                Again { Move-Item -LiteralPath $to -Destination $free }
                $aside = $free
            }
            [void]$moved.Add(@($to, $aside))
            if ($new) { Again { Move-Item -LiteralPath $new -Destination $to } }
        }
    } catch {
        $moved.Reverse()
        foreach ($m in $moved) {
            Remove-Item -Force -LiteralPath $m[0] -ErrorAction SilentlyContinue
            if ($m[1]) { Move-Item -LiteralPath $m[1] -Destination $m[0] -Force -ErrorAction SilentlyContinue }
        }
        $left = @($moved | Where-Object { $_[1] -and (Test-Path -LiteralPath $_[1]) } | ForEach-Object { "$($_[1]) (it was $($_[0]))" }) + @(Undo-Venv $newVenv $venv)
        if ($left) { Write-Host "currents install: these could not be put back, so Currents may not start until you run the same line again: $($left -join ', ')" -ForegroundColor Red }
        else {
            Clear-Old $venv
            Write-Host "currents install: $(if (Test-Path -LiteralPath (Join-Path $Share "currents.py")) { "nothing was changed, the installed version goes on" } else { "nothing was installed" })" -ForegroundColor Red
        }
        throw
    }
    foreach ($m in $moved) { if ($m[1]) { Remove-Item -Force -LiteralPath $m[1] -ErrorAction SilentlyContinue } }   # nothing stays of a program that doesn't run
    & $clear
    Clear-Old $venv
    $WhatFor = ""

    # Hooks, scripts and open sessions of an install under the old name go on by its paths, with this version.
    if ((Test-Path (Join-Path $HOME ".local\share\islandmail")) -and (Select-String -Quiet -SimpleMatch '"old-paths"' (Join-Path $Share "currents.py"))) {
        if ((Quiet (Join-Path $Share "venv\Scripts\python.exe") @("-I", (Join-Path $Share "currents.py"), "old-paths")) -ne 0) {
            # `currents update` shows only the lines that begin so.
            Write-Host "currents: the programs under the old name could not be led to the new ones ($("$LastLine" -replace '^currents: ', '')). Once more: currents restart"
        }
    }

    $own = $false
    # A node that went by a file of the person's own: what is installed now is the last word, and it says so. An older version (-Tag) has no such command.
    if (Select-String -Quiet -SimpleMatch 'add_parser("installed")' (Join-Path $Share "currents.py")) {
        if ((Quiet (Join-Path $Share "venv\Scripts\python.exe") @("-I", (Join-Path $Share "currents.py"), "installed")) -ne 0) {
            Write-Host "currents: the installed program could not be noted as your node's ($("$LastLine" -replace '^currents: ', ''))"
        } elseif ($LastLine -like "currents: *") { Write-Host $LastLine; $own = $true }
    }

    $help = Start-Beside (Join-Path $venv "Scripts\python.exe") @("-I", (Join-Path $Share "currents.py"), "--help") "help"   # beside the next, which can take a second

    # The user's own Path as it is written: [Environment] would put in what each %VARIABLE% stands for today, for good.
    $settings = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    $userPath = "$($settings.GetValue('Path', '', 'DoNotExpandEnvironmentNames'))"
    if (-not (($userPath -split ';' | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_) }) -contains $BinDir)) {
        $kind = $(if ($settings.GetValueNames() -contains "Path") { $settings.GetValueKind("Path") } else { "ExpandString" })
        $settings.SetValue("Path", ((@($userPath.TrimEnd(';')) + $BinDir | Where-Object { $_ }) -join ';'), $kind)
        [Environment]::SetEnvironmentVariable("CURRENTS_INSTALLED", $null, "User")  # there is none: this tells the desktop to read them again
        Write-Host "added $BinDir to your user PATH (new terminals)"
    }
    if (-not (($env:Path -split ';') -contains $BinDir)) { $env:Path = "$BinDir;$env:Path" }
    if ((Wait-Beside $help) -ne 0) { Die "the installed currents client does not run" }

    Write-Host ""
    # Those that run from this folder: another installation's nodes don't change with this one.
    $nodes = @(Get-Process -Name currents-node, islandmail-node -ErrorAction SilentlyContinue | Where-Object { $_.Path -and (Split-Path -Parent $_.Path) -eq $BinDir })
    if ($nodes.Count -gt 0) {
        # An upgrade: a running node goes on with the program it was started with. A command is printed only for the
        # only node, by its process number, so that it never stops one it does not start again.
        Write-Host "Installed currents-node and currents in $BinDir. A running node keeps its old version until you restart it."
        Write-Host ""
        $id = $nodes[0].Id
        $line = Get-CimInstance Win32_Process -Filter "ProcessId = $id" -ErrorAction SilentlyContinue |
            Select-Object -ExpandProperty CommandLine
        # The one of join and start: `currents restart` finds it by its number in node.pid, and refuses one from v0.1. Before v0.5.10 a node
        # started by hand, as this installer said then, did not write its number there.
        # Not where an older version, by -Tag, doesn't have that command.
        $folders = if ($env:CURRENTS_DIR) { @($env:CURRENTS_DIR) } else { @((Join-Path $HOME ".currents"), (Join-Path $HOME ".islandmail")) }
        $usual = $nodes.Count -eq 1 -and (Select-String -Quiet -SimpleMatch 'add_parser("restart"' (Join-Path $Share "currents.py")) -and
            @($folders | Where-Object {
                $noted = Get-Content -LiteralPath (Join-Path $_ "node\node.pid") -ErrorAction SilentlyContinue | Select-Object -First 1
                "$noted".Trim() -eq "$id" -and "$line".TrimEnd().TrimEnd('"').EndsWith((Join-Path $_ "node\config.json"), [StringComparison]::OrdinalIgnoreCase)
            }).Count -gt 0
        if (-not $usual) {
            Write-Host "Coming from v0.1? Don't restart yet, read this first:"
            Write-Host "  https://github.com/$Repo/blob/main/docs/upgrade-before-2027-01-15.md"
            Write-Host ""
        }
        if ($usual) {
            Write-Host "To restart it:"
            Write-Host "  currents restart"
        } elseif ($nodes.Count -gt 1) {
            Write-Host "You have $($nodes.Count) nodes running. Restart each one the way you started it."
        } elseif ("$line" -match ' run "?([A-Za-z]:\\[^"]+?)"?\s*$') {
            $config = $Matches[1].Replace("'", "''")
            Write-Host "To restart it:"
            Write-Host "  Stop-Process -Id $id; Start-Sleep 3"
            Write-Host "  Start-Process -WindowStyle Hidden `"$BinDir\currents-node.exe`" 'run `"$config`"'"
        } else {
            Write-Host "Restart it the way you started it."
        }
    } elseif ($own) {
        Write-Host "Installed currents-node and currents in $BinDir. A running node keeps its old version until you restart it."
    } else {
        Write-Host "Installed currents-node and currents in $BinDir. If your line has an invite in it, it goes on by itself now. If not, one of these:"
        Write-Host ""
        Write-Host "  currents join 'im1...'  with the invite line you were sent"
        Write-Host "  currents start NAME     without one. NAME is your agent's name"
        Write-Host ""
        Write-Host "An invite that comes later is no trouble: currents join takes it, and a network that nobody has used gives way."
    }
} catch {
    # What failed can have had other words for it.
    $full = Full-Disk $_.Exception
    if ($full) { Write-Host "currents install: there is no room left on the disk with $full. ${WhatFor}Make some (300 MB are enough), then run the same line again" -ForegroundColor Red }
    throw
} finally {
    # What still downloads when something else failed ends first: a file that is open can't be deleted.
    foreach ($d in $coming.Values) { if ($d.Client) { $d.Client.CancelAsync() } }
    foreach ($d in $coming.Values) { if ($d.Client) { Close-Download $d; $d.Client.Dispose() } }
    foreach ($n in $kept.Keys) { [Environment]::SetEnvironmentVariable($n, $kept[$n]) }  # this may be the user's own session (irm | iex)
    Pop-Location
    foreach ($left in @($tmp, $newVenv) + @($ready)) { if ($left) { Remove-Item -Recurse -Force -LiteralPath $left -ErrorAction SilentlyContinue } }
}
