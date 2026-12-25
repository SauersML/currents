"""Imported first by the suites: they run apart from the person and the agent session that start them. The home folder is
a throwaway one (the client also sets up what lies in ~: every config folder of Claude Code, ~/.gemini, ~/.pi), and no
variable says that this is a session."""
import one_process  # noqa: F401 - no signal of a suite reaches more than the process it is for
import atexit
import os
import shutil
import site
import tempfile

os.environ.setdefault("PYTHONUSERBASE", site.getuserbase())  # what pip installed for this user stays importable
HOME = tempfile.mkdtemp(prefix="currents-home-")
atexit.register(shutil.rmtree, HOME, ignore_errors=True)
os.environ.update(HOME=HOME, USERPROFILE=HOME)
for _name in ("CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CLAUDE_CODE_MESSAGING_SOCKET", "CLAUDE_CODE_SESSION_ATTENDED",
              "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CONFIG_DIR", "CLAUDE_PID", "CLAUDE_PROJECT_DIR", "CODEX_HOME", "CODEX_THREAD_ID",
              "CURRENTS_SESSION", "ISLANDMAIL_SESSION", "ANTIGRAVITY_CONFIG_DIR", "PI_CODING_AGENT_DIR",
              "OPENCODE_CONFIG_DIR", "OPENCODE_SESSION_ID", "XDG_CONFIG_HOME"):
    os.environ.pop(_name, None)
