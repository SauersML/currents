"""Audit pins skipped by pip-audit on this runner. Run with the Python that has pip-audit."""
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from packaging.requirements import Requirement


def exceptions(path, requirement):
    # 48.0.1 is the last binary distribution for Intel Macs. These advisories concern PKCS7 decryption
    # and the X.509 chain verifier. Currents uses neither. Revisit this if that changes.
    if path != Path("clients/requirements.txt") or requirement != (
        "cryptography==48.0.1 ; platform_machine == 'x86_64' and sys_platform == 'darwin'"
    ):
        return []
    for source in [*Path("clients").glob("*.py"), Path("install.sh"), Path("install.ps1")]:
        if re.search(r"\b(?:pkcs7\w*|PolicyBuilder|x509\.verification|import\s+verification)\b", source.read_text(encoding="utf-8")):
            sys.exit(f"Review the Intel Mac cryptography advisories before using these APIs in {source}")
    return ["PYSEC-2026-3552", "PYSEC-2026-3553", "PYSEC-2026-3554"]


def audit(path, temporary):
    # pip-audit accepts only one version of each package in a requirements file. Check each extra pin separately.
    failed = False
    for line in path.read_text(encoding="utf-8").replace("\\\n", " ").splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        before, separator, hashes = line.partition("--hash=")
        requirement = Requirement(before.strip())
        if not requirement.marker or requirement.marker.evaluate():
            continue
        print(f"Checking {path}: {requirement}", flush=True)
        requirement.marker = None
        temporary.write_text(f"{requirement} {separator}{hashes}\n", encoding="utf-8")
        command = [sys.executable, "-m", "pip_audit", "--strict", "--disable-pip", "--require-hashes", "-r", str(temporary)]
        for advisory in exceptions(path, before.strip()):
            print(f"Reviewed {advisory} for the Intel Mac pin only", flush=True)
            command += ["--ignore-vuln", advisory]
        if subprocess.run(command).returncode:
            failed = True
    return failed


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        results = [audit(Path(arg), Path(directory) / "pin.txt") for arg in sys.argv[1:]]
        sys.exit(any(results))
