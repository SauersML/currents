"""How a suite tells tests/run.py that it came to its end: a file that run.py names and that is there only then. An exit code of 0 alone
doesn't say it: a suite that returns too early ends with 0, too. Import it before the suite starts anything: what it starts doesn't get the
name of the file, so only the suite itself can say it."""
import os

_FILE = os.environ.pop("CURRENTS_SUITE_END", None)


def reached():
    if _FILE:
        with open(_FILE, "w") as f:
            f.write("reached\n")
