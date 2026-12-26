from common import *
LINE = "irm https://github.com/SauersML/currents/releases/latest/download/install.ps1 | iex"
E = dict(drop=("python", "uv", "WindowsApps", "chocolatey", "pipx", "cargo"))
rc, out = ps(LINE, env=new_env(**E)); check("no Python: it says so, and what to do", rc and "needs Python 3.9" in out, out)
check("  and nothing is left", not os.path.exists(BIN) and not glob.glob(os.path.join(os.environ["TEMP"], "currents-*")), "")
rc, out = ps(LINE, env=new_env(**E), seven=True); check("PowerShell 7 too", rc and "needs Python 3.9" in out, out)
rc, out = ps(LINE + "; currents join 'im1abc'", env=new_env(**E)); check("the whole line for joining", "needs Python 3.9" in out, out)
stub = r"C:\hunt\stub"; os.makedirs(stub, exist_ok=True); open(stub + r"\python.bat", "w").write("@echo Python was not found; run without arguments to install from the Microsoft Store 1>&2\r\n@exit /b 9009\r\n")
e = new_env(**E); e["PATH"] = stub + ";" + e["PATH"]; rc, out = ps(LINE, env=e); check("the Store's stand-in for Python", rc and "needs Python 3.9" in out, out)
end()
