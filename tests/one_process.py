"""Imported by every suite (most through `alone`): a signal goes to one process that was started for the test. 0 and less
stand for a whole group or everything this user runs, and a suite reads such a number from an empty or broken pid file. Windows
gives the number of a process that has ended to the next one soon, which may be another suite's: there a signal goes only to what
this suite started."""
import os
import sys


def _of_this_suite():
    """Windows: whether process PID was started by this one or by one of its children. They are all in a job of their own."""
    import ctypes
    from ctypes import wintypes
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.CreateJobObjectW.restype = k.GetCurrentProcess.restype = k.OpenProcess.restype = wintypes.HANDLE
    k.CreateJobObjectW.argtypes = [wintypes.LPVOID, wintypes.LPCWSTR]
    k.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    k.IsProcessInJob.argtypes = [wintypes.HANDLE, wintypes.HANDLE, ctypes.POINTER(wintypes.BOOL)]
    k.CloseHandle.argtypes = [wintypes.HANDLE]
    job = k.CreateJobObjectW(None, None)
    if not job or not k.AssignProcessToJobObject(job, k.GetCurrentProcess()):
        raise ctypes.WinError(ctypes.get_last_error())

    def ours(pid):
        h = k.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
        if not h:
            return True  # there is none: the signal says so itself
        try:
            there = wintypes.BOOL()
            return not k.IsProcessInJob(h, job, ctypes.byref(there)) or bool(there.value)
        finally:
            k.CloseHandle(h)
    return ours


def _only(real, forbidden, ours=lambda pid: True):
    def send(pid, sig):
        if isinstance(pid, int) and pid > 0 and sig == 0:
            return real(pid, sig)  # only asks whether it is there
        if not isinstance(pid, int) or pid <= 1 or pid in forbidden():
            raise ProcessLookupError("a test sends no signal to %r" % (pid,))
        if not ours(pid):
            sys.stderr.write("one_process: %d is the number of a process of somebody else by now; it gets no signal\n" % pid)
            raise ProcessLookupError("process %d is not of this suite" % pid)
        return real(pid, sig)
    return send


if not hasattr(os, "_one_process"):
    os._one_process = True
    os.kill = _only(os.kill, lambda: (os.getpid(), os.getppid()), *([_of_this_suite()] if os.name == "nt" else []))
    if hasattr(os, "killpg"):
        os.killpg = _only(os.killpg, lambda: (os.getpgrp(),))
