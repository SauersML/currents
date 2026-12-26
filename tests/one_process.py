"""Imported by every suite (most through `alone`): a signal goes to one process that was started for the test. 0 and less
stand for a whole group or everything this user runs, and a suite reads such a number from an empty or broken pid file."""
import os


def _only(real, forbidden):
    def send(pid, sig):
        if isinstance(pid, int) and pid > 0 and sig == 0:
            return real(pid, sig)  # only asks whether it is there
        if not isinstance(pid, int) or pid <= 1 or pid in forbidden():
            raise ProcessLookupError("a test sends no signal to %r" % (pid,))
        return real(pid, sig)
    return send


if not hasattr(os, "_one_process"):
    os._one_process = True
    os.kill = _only(os.kill, lambda: (os.getpid(), os.getppid()))
    if hasattr(os, "killpg"):
        os.killpg = _only(os.killpg, lambda: (os.getpgrp(),))
