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
