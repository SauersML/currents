"""The work folders of the suites (two_nodes.py) and of run.py in the temp folder, and what becomes of them:

- a run that passes, or that a signal ends, leaves nothing;
- one that fails leaves what one reads afterwards: logs, configs, small stores. No programs, installers, packages, browser profiles;
- a run that starts removes what such runs left more than a day ago, if no process uses it.

A folder is one of ours only by the file MARK in it, which `make` writes and which names that very folder. Nothing else in the temp
folder is ever touched. The nodes of a run are ended before its folder goes.
"""
import atexit
import gc
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import time

MARK = ".currents-test-run"
DAY = 86400          # seconds
STORE = 8 << 20     # a store with what lies beside it (-wal, -shm), and any other file but a log
LOG = 20 << 20
ALL = 40 << 20      # what one failed run leaves
WINDOWS = os.name == "nt"
PROGRAMS = (b"\x7fELF", b"MZ", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe", b"\xfe\xed\xfa\xcf")
NAMES = {"install.sh", "install.ps1", "join.sh", "currents.py", "islandmail.py"}
ENDINGS = (".xz", ".zip", ".whl", ".gz", ".tgz", ".tar", ".exe", ".dll", ".so", ".dylib", ".pyc")

_mine = {}          # folder -> whether it is ours to remove
_passed = set()
_nodes = []         # what has .proc and .stop(), as two_nodes.Node
_state = {"signal": 0, "ended": False, "pid": os.getpid(), "ready": False}


def make(prefix="currents-"):
    """A new work folder in the temp folder."""
    sweep()
    path = tempfile.mkdtemp(prefix=prefix)
    _mark(os.path.realpath(path))
    _mine[os.path.realpath(path)] = True
    _get_ready()
    return path   # as it is called, not where a link leads: a socket's path has only ~100 bytes


def use(path):
    """A folder that the caller named: it stays, and only the nodes in it are ended."""
    _mine[os.path.realpath(path)] = False
    _get_ready()


def node(n):
    _nodes.append(n)


def passed(path):
    _passed.add(os.path.realpath(path))


def _mark(path):
    with open(os.path.join(path, MARK), "w", encoding="utf-8") as f:
        json.dump({"v": 1, "folder": path, "pid": os.getpid()}, f)


# Everything is removed through the opened folder, never by its name a second time, and no link is followed: what has
# a folder's name a moment later may be somebody else's. Windows can't do that: see _remove_by_name. Two steps go by the name
# all the same: the last rmdir, which takes only an empty folder, and on a Mac the chmod of a folder that nobody may read
# (_open_folder), as only an opened one could be named otherwise. A file that has its name at that very moment gets 0700.
BY_FOLDER = os.listdir in os.supports_fd and {os.open, os.stat, os.unlink, os.rmdir} <= os.supports_dir_fd and hasattr(os, "O_NOFOLLOW")


def _open_folder(name, at=None):
    """The folder NAME (in the opened folder AT) as a descriptor; None where it is a link, no folder or not there."""
    how = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    try:
        return os.open(name, how, dir_fd=at)
    except PermissionError:   # one of ours that nobody may read, as some suites make them
        pass
    except OSError:
        return None
    try:
        if hasattr(os, "O_PATH"):   # Linux: the rights of exactly the folder that this opened
            fd = os.open(name, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=at)
            try:
                os.chmod("/proc/self/fd/%d" % fd, 0o700)
            finally:
                os.close(fd)
        else:
            os.chmod(name, 0o700, dir_fd=at, follow_symlinks=False)
        return os.open(name, how, dir_fd=at)
    except (OSError, NotImplementedError):
        return None


def _empty(fd, keep=()):
    """Removes all in the opened folder FD but KEEP. A link goes, not what it leads to; of a file only this name goes, and its
    rights stay as they are: it may have another name elsewhere. A disk that is mounted in it stays."""
    here = os.fstat(fd)
    try:
        if here.st_mode & 0o700 != 0o700:
            os.fchmod(fd, 0o700)
        names = os.listdir(fd)
    except OSError:
        return
    for name in names:
        if name in keep:
            continue
        try:
            if not stat.S_ISDIR(os.stat(name, dir_fd=fd, follow_symlinks=False).st_mode):
                os.unlink(name, dir_fd=fd)
                continue
            inner = _open_folder(name, fd)
            if inner is None:
                continue
            try:
                if os.fstat(inner).st_dev != here.st_dev:
                    continue
                _empty(inner)
            finally:
                os.close(inner)
            os.rmdir(name, dir_fd=fd)   # only an empty folder can go here
        except OSError:
            pass


def _same(path, fd):
    try:
        a, b = os.lstat(path), os.fstat(fd)
        return (a.st_dev, a.st_ino) == (b.st_dev, b.st_ino)
    except OSError:
        return False


def _remove_open(path, fd):
    """The opened folder FD with all in it, its mark last: what is left after a break or a file in use is still known for ours."""
    _empty(fd, (MARK,))
    try:
        if os.listdir(fd) in ([], [MARK]) and _same(path, fd):
            _empty(fd)
            os.rmdir(path)   # by its name, as there is no other way: it takes no link and nothing that has anything in it
    except OSError:
        pass


def remove(path):
    """PATH with all in it; a link stays, and what it leads to."""
    if not BY_FOLDER:
        return _remove_by_name(path)
    fd = _open_folder(path)
    if fd is not None:
        try:
            _remove_open(path, fd)
        finally:
            os.close(fd)


def _remove_by_name(path, was=None):
    """For Windows. WAS: (device, number) of the folder that was looked at. It is compared right before; between that and the
    removal a small gap stays."""
    try:
        st = os.lstat(path)
        if not stat.S_ISDIR(st.st_mode) or getattr(st, "st_reparse_tag", 0) or (was and was != (st.st_dev, st.st_ino)):
            return
        names = os.listdir(path)
    except OSError:
        return
    for name in names:
        p = os.path.join(path, name)
        if name != MARK:
            _remove_tree(p) if os.path.isdir(p) and not os.path.islink(p) else _unlink(p)
    try:
        if os.listdir(path) in ([], [MARK]):
            _unlink(os.path.join(path, MARK))
            os.rmdir(path)
    except OSError:
        pass


def _remove_tree(path):
    """A folder in a work folder, with all in it."""
    if not BY_FOLDER:
        shutil.rmtree(path, onerror=_let_write)
        return
    fd = _open_folder(path)
    if fd is None:
        return
    try:
        _empty(fd)
        os.rmdir(path)
    except OSError:
        pass
    finally:
        os.close(fd)


def _let_write(f, path, _):
    """Windows: a file that nobody may write to can't be removed there. Not one that has another name elsewhere: its rights would change there, too."""
    try:
        st = os.lstat(path)
        if stat.S_ISDIR(st.st_mode) or stat.S_ISREG(st.st_mode) and st.st_nlink == 1:
            os.chmod(path, 0o700)
            f(path)
    except OSError:
        pass


def _unlink(p):
    try:
        os.unlink(p)
    except OSError:
        pass


def _not_to_read(path, name, size):
    if name in NAMES or name.lower().endswith(ENDINGS):
        return True
    try:
        with open(path, "rb") as f:
            return f.read(4).startswith(PROGRAMS)
    except OSError:
        return False


def prune(path):
    """Of a run that failed, only what one reads afterwards. True: something is left."""
    kept = {}
    for folder, dirs, files in os.walk(path, topdown=True):
        for d in list(dirs):
            p = os.path.join(folder, d)
            if os.path.islink(p):
                dirs.remove(d)
            elif d in ("node_modules", "site-packages", "__pycache__", "uv", ".cache") or any(
                    os.path.lexists(os.path.join(p, x)) for x in ("Local State", "pyvenv.cfg")):
                _remove_tree(p)
                dirs.remove(d)
        for name in files:
            p = os.path.join(folder, name)
            try:
                st = os.lstat(p)
            except OSError:
                continue
            if stat.S_ISLNK(st.st_mode) or name == MARK:
                continue
            if not stat.S_ISREG(st.st_mode) or _not_to_read(p, name, st.st_size):
                _unlink(p)
                continue
            one = re.sub(r"-(wal|shm|journal)$", "", p)   # a store is of use only whole
            size, them = kept.get(one, (0, []))
            kept[one] = (size + st.st_size, them + [p])
    total = 0
    for one, (size, them) in sorted(kept.items(), key=lambda x: (not x[0].endswith(".log"), x[1][0])):
        if size > (LOG if one.endswith(".log") else STORE) or total + size > ALL:
            for p in them:
                _unlink(p)
        else:
            total += size
    for folder, _, _ in os.walk(path, topdown=False):
        if folder != path:
            try:
                os.rmdir(folder)   # only an empty one goes
            except OSError:
                pass
    return bool(kept) and total > 0


# ---- the processes of a run ----

def _processes():
    """(pid, parent, command) of all; None where there is no ps."""
    out = b""
    for secs in (5, 10, 20):   # one that hangs is asked again: without an answer nothing that this run started is ended
        try:
            out = subprocess.run(["ps", "-axww", "-o", "pid=,ppid=,command="], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=secs).stdout
            break
        except subprocess.TimeoutExpired:
            pass
        except (OSError, subprocess.SubprocessError):
            return None
    found = []
    for line in out.decode(errors="replace").splitlines():
        m = re.match(r"\s*(\d+)\s+(\d+)\s+(.*)", line)
        if m:
            found.append((int(m[1]), int(m[2]), m[3]))
    return found or None


def _runs(pid):
    if pid <= 0:
        return False
    if not WINDOWS:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return False
        except OSError:
            pass
        return True
    import ctypes   # there os.kill would end it
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.OpenProcess.restype = ctypes.c_void_p
    h = k.OpenProcess(0x00100000, False, pid)   # SYNCHRONIZE
    if not h:
        return ctypes.get_last_error() == 5   # it is there, and somebody else's
    try:
        return k.WaitForSingleObject(ctypes.c_void_p(h), 0) == 0x102   # WAIT_TIMEOUT: not ended
    finally:
        k.CloseHandle(ctypes.c_void_p(h))


def _names_of(path):
    """macOS has /var for /private/var."""
    return {path, path[len("/private"):]} if path.startswith("/private/") else {path}


def _in(path, command):
    return any(re.search(re.escape(p) + r"(?![\w.-])", command) for p in _names_of(path))


def _started():
    """The programs that this process itself started and that still run. For when ps gives no answer: what those started is not known then."""
    return [p for p in gc.get_objects() if type(p) is subprocess.Popen and p.poll() is None]


def _end_started():
    own = _started()
    for how in ("terminate", "kill"):
        for p in own:
            try:
                getattr(p, how)()
            except OSError:
                pass
        until = time.time() + 5
        while any(p.poll() is None for p in own) and time.time() < until:
            time.sleep(0.1)


def _left_over():
    """What this run started and what still runs with one of its folders: nodes, programs in the folder. Not somebody's editor there."""
    all_ = _processes()
    if all_ is None:
        return None
    ours, grew = {os.getpid()}, True
    while grew:
        more = {pid for pid, parent, _ in all_ if parent in ours} - ours
        ours, grew = ours | more, bool(more)
    for pid, _, command in all_:
        program = os.path.basename(command.split(" ", 1)[0]).lower()
        for path in _mine:
            if _in(path, command) and (program.startswith(("currents-node", "islandmail-node", "python")) or any(command.startswith(p + os.sep) for p in _names_of(path))):
                ours.add(pid)
    parents, up = {pid: parent for pid, parent, _ in all_}, os.getpid()
    while up in ours or up in parents:   # nor who started this run
        ours.discard(up)
        up = parents.pop(up, 0)
    return ours


def _send(pids, sig):
    for pid in pids:
        try:
            os.kill(pid, sig)
        except OSError:
            pass


def end_processes():
    for n in _nodes:
        try:
            if n.proc and n.proc.poll() is None:
                n.stop()
        except OSError:
            pass
    if WINDOWS:
        return
    left = _left_over()
    if left is None:
        print("ps gives no answer: only the programs that this run itself started are ended", file=sys.stderr, flush=True)
        _end_started()
        return
    _send(left, signal.SIGTERM)
    until = time.time() + 10
    while left and time.time() < until:
        time.sleep(0.1)
        now = _left_over()
        if now is None:   # it answered before: those are still ours
            break
        left &= now
    _send(left, signal.SIGKILL)


# ---- the end of a run ----

def _get_ready():
    if _state["ready"]:
        return
    _state["ready"] = True
    atexit.register(finish)
    before = sys.excepthook

    def hook(kind, *more):
        if issubclass(kind, KeyboardInterrupt):
            _state["signal"] = _state["signal"] or signal.SIGINT
        before(kind, *more)
    sys.excepthook = hook
    for name in ("SIGTERM", "SIGHUP"):
        sig = getattr(signal, name, None)
        if sig and threading.current_thread() is threading.main_thread() and signal.getsignal(sig) == signal.SIG_DFL:  # nohup leaves SIGHUP out
            signal.signal(sig, _signalled)


def _signalled(sig, _frame):
    if os.getpid() != _state["pid"]:   # a child that this one forked
        os._exit(128 + sig)
    if not _state["signal"]:
        _state["signal"] = sig

        def late():   # what runs in between doesn't come to its end
            finish()
            os._exit(128 + sig)
        t = threading.Timer(60, late)
        t.daemon = True
        t.start()
        sys.exit(128 + sig)


def finish():
    if _state["ended"] or os.getpid() != _state["pid"]:
        return
    _state["ended"] = True
    if threading.current_thread() is threading.main_thread():
        for name in ("SIGTERM", "SIGHUP", "SIGINT"):
            if hasattr(signal, name):
                signal.signal(getattr(signal, name), signal.SIG_IGN)   # it is ending
    end_processes()
    for path, ours in _mine.items():
        if not ours or not os.path.isdir(path):
            continue
        if path in _passed or _state["signal"] or not prune(path):
            remove(path)
        else:
            _mark(path)   # its day begins now
            print("kept, without programs and large files: %s" % path, flush=True)


# ---- what earlier runs left ----

def _is_ours(path, fd=None):
    """Whether PATH has our mark, for itself: a real folder of this user. (the mark's time, the run's pid, the folder's device
    and number), or None. All of it is read through the opened folder (FD, if the caller has it)."""
    if BY_FOLDER and fd is None:
        try:
            fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        except OSError:
            return None
        try:
            return _is_ours(path, fd)
        finally:
            os.close(fd)
    try:
        if fd is None:
            st, name, how = os.lstat(path), os.path.join(path, MARK), {}
            if getattr(st, "st_reparse_tag", 0):
                return None
        else:
            st, name, how = os.fstat(fd), MARK, {"dir_fd": fd}
        mark = os.stat(name, follow_symlinks=False, **how)
        if not stat.S_ISDIR(st.st_mode) or not stat.S_ISREG(mark.st_mode) or mark.st_size > 10_000:
            return None
        if hasattr(os, "getuid") and {st.st_uid, mark.st_uid} != {os.getuid()}:
            return None
        with os.fdopen(os.open(name, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0), **how), encoding="utf-8") as f:
            m = json.load(f)
        if m["v"] != 1 or m["folder"] != os.path.realpath(path):
            return None
        return mark.st_mtime, int(m["pid"]), (st.st_dev, st.st_ino)
    except (OSError, ValueError, KeyError, TypeError):
        return None


def _in_use(paths):
    """Those of PATHS that a process has open, stands in or was started with. All of them where that can't be told."""
    if WINDOWS:
        used = set()
        for p in paths:
            try:   # Windows moves no folder in which a file is open
                os.rename(p, p + "~")
                os.rename(p + "~", p)
            except OSError:
                used.add(p)
        return used
    seen, all_ = [], _processes()
    if all_ is None:
        return set(paths)
    seen += [command for _, _, command in all_]
    if os.path.isdir("/proc/self/fd"):
        for pid, _, _ in all_:
            try:
                links = ["/proc/%d/%s" % (pid, x) for x in ("cwd", "exe")] + ["/proc/%d/fd/%s" % (pid, x) for x in os.listdir("/proc/%d/fd" % pid)]
            except OSError:
                continue
            for link in links:
                try:
                    seen.append(os.readlink(link))
                except OSError:
                    pass
    else:
        try:
            seen += subprocess.run(["lsof", "-w", "-n", "-P", "-Fcn", "-u", str(os.getuid())], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                   timeout=60).stdout.decode(errors="replace").splitlines()
        except (OSError, subprocess.SubprocessError):
            return set(paths)
        if "p%d" % os.getpid() not in seen:   # it always finds this very process: so that was no answer
            return set(paths)
    used, program = set(), ""
    for x in seen:
        if re.fullmatch(r"c[^/]*", x):   # lsof names the program, then its files
            program = x[1:]
        for p in paths:
            if p not in used and _in(p, x):
                used.add(p)
                print("still in use, so it stays: %s (%s %s)" % (p, program, x[:200]), file=sys.stderr, flush=True)
    return used


def sweep(folder=None, now=None):
    """Removes what runs left in the temp folder more than a day ago and nobody uses. Returns the folders it removed."""
    folder, now = os.path.realpath(folder or tempfile.gettempdir()), now or time.time()
    try:
        names = [n for n in os.listdir(folder) if n.startswith("currents-")]
    except OSError:
        return []
    old = {}
    for name in names:
        path = os.path.join(folder, name)
        ours = _is_ours(path)
        if ours and now - ours[0] > DAY and path not in _mine:
            old[path] = ours
    if not old:
        return []
    used, gone = _in_use(list(old)), []
    for path, ours in old.items():
        if path in used or _runs(ours[1]):
            continue
        # Who uses them can take a minute to find out. So the folder is opened, looked at once more, and removed through that.
        if not BY_FOLDER:
            if _is_ours(path) == ours:
                _remove_by_name(path, ours[2])
                gone.append(path)
            continue
        try:
            fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        except OSError:
            continue
        try:
            if _is_ours(path, fd) == ours:
                _remove_open(path, fd)
                gone.append(path)
        finally:
            os.close(fd)
    return gone
