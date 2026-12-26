"""Limits that allow for the machine. A time that holds the start of a client says little on a computer that needs seconds for one.
So a limit that was missed is looked at once more with what a start takes there at that moment, and still proves what it is for:
WRONG is how long it would take if the thing it proves were not so."""
import os
import subprocess
import sys
import time

CLIENT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "clients", "currents.py")
_starts = []


def client_start():
    """Seconds that a client takes to start here, as busy as this computer is now: the longest so far."""
    began = time.monotonic()
    subprocess.run([sys.executable, CLIENT, "--help"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=300)
    _starts.append(time.monotonic() - began)
    return max(_starts)


def in_time(took, limit, wrong, starts=1):
    """Whether TOOK is below LIMIT, or, with three times STARTS starts of a client added, still below that and below WRONG."""
    if took < limit:
        return True
    start = client_start()
    allowed = min(limit + 3 * starts * start, wrong)
    print("took %.1f s, over %.1f s; a client starts in %.1f s here, so up to %.1f s are fine" % (took, limit, start, allowed), flush=True)
    return took < allowed


def within(secs, starts=1):
    """A time to wait for something that a client does which was just started."""
    return secs + 3 * starts * client_start()
