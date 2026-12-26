"""What the trials share: shells as people have them, each with the environment a new terminal of this user gets."""
import base64, ctypes, glob, json, os, re, subprocess, sys, time, winreg
if os.environ.get("CI_ANYWAY") != "1" and not os.path.isdir(r"C:\hunt"): raise SystemExit("only on a throwaway computer")
def own_env():
    """This user's environment as at login, without what the runner's session handed down."""
    token, block = ctypes.c_void_p(), ctypes.c_void_p(); k, a, u = ctypes.WinDLL("kernel32"), ctypes.WinDLL("advapi32"), ctypes.WinDLL("userenv")
    k.GetCurrentProcess.restype = ctypes.c_void_p; a.OpenProcessToken.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_void_p]
    u.CreateEnvironmentBlock.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int]
    assert a.OpenProcessToken(k.GetCurrentProcess(), 0x000E, ctypes.byref(token)) and u.CreateEnvironmentBlock(ctypes.byref(block), token, 0)
    at, env = block.value, {}
    while True:
        one = ctypes.wstring_at(at)
        if not one: return env
        name, _, value = one[1:].partition("="); env[one[0] + name] = value; at += 2 * (len(one) + 1)
if "HUNT_SAME_USER" not in os.environ:
    fresh = own_env(); os.environ.clear(); os.environ.update({k: v for k, v in fresh.items() if not k.startswith("=")})
LOG = open(sys.argv[1], "a", encoding="utf-8", buffering=1)
HOME = os.path.expanduser("~"); BIN = os.path.join(HOME, ".local", "bin"); SHARE = os.path.join(HOME, ".local", "share", "currents")
VPY = os.path.join(SHARE, "venv", "Scripts", "python.exe"); CLIENT = os.path.join(SHARE, "currents.py")
BASH = r"C:\Program Files\Git\bin\bash.exe"
bad = []
def say(*t): LOG.write(" ".join(str(x) for x in t) + "\n")
def head(t): say("\n=================", t, time.strftime("(%H:%M:%S)"))
def check(what, ok, detail=""):
    say("PASS" if ok else "FAIL", what, "" if ok else "\n     " + str(detail)[-3000:].replace("\n", "\n     "))
    if not ok: bad.append(what)
    return bool(ok)
def reg(root, path, name="Path"):
    try:
        with winreg.OpenKey(root, path) as k: return winreg.QueryValueEx(k, name)
    except OSError: return ("", None)
MACHINE = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"
def user_path(): return reg(winreg.HKEY_CURRENT_USER, "Environment")
def new_env(drop=(), **more):
    """A new terminal's: this process's, with PATH as the registry has it now. DROP: folders with these words left out."""
    e = {k: v for k, v in os.environ.items() if not k.upper().startswith(("CURRENTS", "CLAUDE", "CODEX", "PYTHON", "GITHUB", "RUNNER"))}
    path = ";".join(x for x in (reg(winreg.HKEY_LOCAL_MACHINE, MACHINE)[0], user_path()[0]) if x)
    path = os.path.expandvars(path)
    e["PATH"] = ";".join(p for p in path.split(";") if p and not any(d.lower() in p.lower() for d in drop))
    for k in [k for k in e if k != "PATH" and k.upper() == "PATH"]: del e[k]
    e.update(more); return e
n = [0]
def run(argv, env=None, input=None, timeout=300, cwd=None, quiet=False):
    n[0] += 1; f = r"C:\hunt\o%d-%d" % (os.getpid(), n[0]); began = time.time()
    with open(f, "wb+") as o:   # a file: a node left running holds no pipe open
        try:
            rc = subprocess.run(argv, env=env or new_env(), cwd=cwd or HOME, input=input, stdin=None if input is not None else subprocess.DEVNULL, stdout=o, stderr=subprocess.STDOUT, timeout=timeout).returncode
        except subprocess.TimeoutExpired: rc = "timeout"
        except OSError as e: rc = repr(e)
        o.seek(0); raw = o.read()
    try: out = raw.decode("utf-8")
    except UnicodeDecodeError: out = raw.decode("cp437")   # what PowerShell and cmd say themselves
    out = out.replace("\r\n", "\n")
    if not quiet: say("[exit %s, %.1f s]" % (rc, time.time() - began), out.strip()[:6000])
    return rc, out
def ps(line, policy=None, seven=False, show=True, **k):
    exe = r"C:\Program Files\PowerShell\7\pwsh.exe" if seven else r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"
    if show: say("PS7>" if seven else "PS5>", line)
    return run([exe, "-NoProfile"] + (["-ExecutionPolicy", policy] if policy else []) + ["-Command", line], **k)
def cmd(line, show=True, **k):
    if show: say("cmd>", line)
    return run('C:\\Windows\\System32\\cmd.exe /d /s /c "%s"' % line, **k)
def bash(line, show=True, **k):
    if show: say("git-bash$", line)
    return run([BASH, "-c", line], **k)
def cur(*a, **k):   # the client itself, no shell between
    return run([VPY, "-I", CLIENT] + list(a), env=new_env(PATH=BIN + ";" + os.environ["PATH"]), **k)
def nodes():
    p = subprocess.run(["powershell", "-NoProfile", "-Command", "Get-CimInstance Win32_Process -Filter \"Name='currents-node.exe'\" | % { \"$($_.ProcessId)|$($_.ParentProcessId)|$($_.CommandLine)\" }"], capture_output=True)
    return [l for l in p.stdout.decode("utf-8", "replace").splitlines() if l.strip()]
def end():
    say("\n%d bad:" % len(bad), *["\n  - " + b for b in bad]); LOG.close(); os._exit(1 if bad else 0)
