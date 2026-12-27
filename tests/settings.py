#!/usr/bin/env python3
"""Settings files that belong to somebody else (Claude Code's, Gemini CLI's settings.json, Antigravity's hooks.json): joining puts only
our entries in, every other byte stays, and `notify off` gives the very file from before. What can't be changed for sure
is left alone, and the entry to add is shown. No node needed.

  python3 tests/settings.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import argparse
import contextlib
import io
import json
import os
import re
import stat
import subprocess
import sys

import alone  # noqa: F401  a home of the tests' own
from two_nodes import check, client_module, report, suite_args

T = "01a25dcd-a1e5-75c1-a484-ed97acb445f4"
STOP = '{"type": "command", "command": "say done"}'
GROUP = '{ "hooks": [ %s ] }' % STOP
FILES = {
    "one line, no spaces": '{"model":"opus","hooks":{"Stop":[{"hooks":[{"type":"command","command":"x"}]}]},"list":[1,2]}',
    "one line with spaces": '{"model": "opus", "list": [1, 2, 3]}\n',
    "some parts on one line": '{\n  "permissions": { "allow": ["Read", "Bash(ls:*)"], "deny": [] },\n  "hooks": {\n    "Stop": [\n      %s\n    ],\n'
                              '    "PreToolUse": [ %s ]\n  }\n}' % (GROUP, GROUP),
    "tabs": '{\n\t"a": 1,\n\t"hooks": {\n\t\t"Stop": [\n\t\t\t%s\n\t\t]\n\t}\n}\n' % GROUP,
    "four spaces, hooks in the middle": '{\n    "a": 1.0,\n    "hooks": {\n        "SessionStart": [%s]\n    },\n    "z": 1e400\n}\n\n' % GROUP,
    "Windows line ends": '{\r\n  "a": 1,\r\n  "hooks": {\r\n    "Stop": [\r\n      %s\r\n    ]\r\n  }\r\n}\r\n' % GROUP,
    "umlauts, emoji, escapes": '{\n  "g": "sch\u00f6ne Gr\u00fc\u00dfe \U0001f389",\n  "e": "\\u00f6 \\/ \\ud83c"\n}\n',
    "a BOM": '\ufeff{\n  "a": 1\n}\n',
    "a BOM and nothing else": '\ufeff',
    "an empty file": "",
    "only line ends": "\n\r\n",
    "an empty object": "{}",
    "an empty object with a line in it": "{\n}\n",
    "empty hooks": '{\n  "hooks": {}\n}\n',
    "empty lists of hooks": '{\n  "hooks": { "Stop": [], "SessionStart": [ ], "UserPromptSubmit": [\n    ] }\n}\n',
    "empty lists on one line": '{"hooks":{"Stop":[],"SessionStart":[]}}',
    "commas at the beginning of lines": '{\n    "a": 1\n  , "b": [\n        1\n      , 2\n    ]\n}\n',
}
REFUSED = {
    "comments": '{\n  // mine\n  "a": 1\n}\n',
    "a comma too many": '{"a": 1,}',
    "a key that is there twice": '{"hooks": {}, "a": 1, "hooks": {"Stop": []}}',
    "NaN": '{"a": NaN}',
    "two objects": "{} {}",
    "a list": "[]",
    "half a file": '{"a": [1',
}


def load(path):
    try:
        with open(path, "rb") as f:
            return f.read()
    except FileNotFoundError:
        return None


def write(path, data):
    with open(path, "wb") as f:
        f.write(data if isinstance(data, bytes) else data.encode("utf-8"))


def left(data):  # what stays when every entry of ours, and what is empty, is taken away
    def rest(v):
        if isinstance(v, dict):
            v = {k: rest(x) for k, x in v.items() if not k.startswith("currents-")}
            return {k: x for k, x in v.items() if x not in ({}, [])}
        if isinstance(v, list):
            return [x for x in map(rest, [x for x in v if not (isinstance(x, dict) and "notify hook" in str(x.get("command")))]) if x not in ({}, [])]
        return v
    text = data.decode("utf-8").lstrip("\ufeff")
    return json.dumps(rest(json.loads(text) if text.strip() else {}))


def main():
    a, work = suite_args("currents")
    im = client_module()
    claude, agy = os.path.join(work, "claude"), os.path.join(work, "antigravity")
    gemini = os.path.join(work, "gemini", ".gemini", "settings.json")
    im.DIR = os.path.join(work, "client")
    for d in (claude, agy, os.path.dirname(gemini), os.path.join(work, "codex-of-setup"), os.path.join(im.DIR, "identities")):
        os.makedirs(d)
    for n in ("bob", "bob.antigravity", "bob.gemini", "bob.pi", "carol"):
        write(os.path.join(im.DIR, "identities", n + ".json"), json.dumps({"name": n}))
    os.environ.update(ANTIGRAVITY_CONFIG_DIR=agy, GEMINI_CLI_HOME=os.path.join(work, "gemini"), PI_CODING_AGENT_DIR=os.path.join(work, "pi"), CLAUDE_CONFIG_DIR=claude)
    im.claude_dirs = lambda: [claude]
    im.start_cursor = lambda *_: None
    im.this_session = lambda: (None, None)
    im.load_identity = lambda name=None, create=True, **_: {"name": name or "bob"}
    said = io.StringIO()

    def quiet(fn, *args):  # what it printed; a refusal's words
        said.seek(0)
        said.truncate()
        with contextlib.redirect_stdout(said), contextlib.redirect_stderr(said):
            try:
                fn(*args)
            except im.Fail as e:
                return "refused: %s" % e
        return said.getvalue()

    def off(name=None, everything=False):
        return quiet(im.cmd_notify_off, argparse.Namespace(as_=name, all=everything))

    def ours(path):
        return (load(path) or b"").count(b"notify hook")
    programs = (("Claude Code", os.path.join(claude, "settings.json"), lambda n: im.install_claude_code({"name": n})),
                ("Antigravity", os.path.join(agy, "hooks.json"), lambda n: im.install_antigravity({"name": n})),
                ("Gemini CLI", gemini, lambda n: im.change_settings(gemini, n, im.gemini_entries, im.gemini_piece(n))))

    for program, path, install in programs:
        for what, text in list(FILES.items()) + [("no file", None)]:
            before = None if text is None else text.encode("utf-8")
            if before is None:
                if os.path.exists(path):
                    os.unlink(path)
            else:
                write(path, before)
            told = quiet(install, "bob")
            now = load(path) or b""
            at = 0
            for byte in before or b"":  # each byte of theirs is there, in its order
                at = now.find(bytes([byte]), at) + 1
                if not at:
                    break
            check("%s, %s: our three hooks are in, and all that was there" % (program, what), not told and ours(path) == 3
                  and (at or not before) and left(now) == left(before or b""), told or now)
            if before and b"\r\n" in before:
                check("%s, %s: the new lines end like the others" % (program, what), now.count(b"\n") == now.count(b"\r\n") + (before.count(b"\n") - before.count(b"\r\n")), now)
            if what.startswith("one line"):
                check("%s, %s: it stays one line" % (program, what), now.strip().count(b"\n") == 0, now)
            quiet(install, "bob")
            check("%s, %s: a second time changes nothing" % (program, what), load(path) == now, load(path))
            off("bob")
            check("%s, %s: off gives the same bytes back" % (program, what), load(path) == before, load(path))
            quiet(install, "bob")
            check("%s, %s: on again gives what on gave" % (program, what), load(path) == now, load(path))
            for one, other in (("bob", "carol"), ("carol", "bob")):
                quiet(install, "carol")
                both = ours(path)
                off(one)
                half = ours(path)
                off(other)
                check("%s, %s: two names, %s off first" % (program, what, one), (both, half) == (6, 3) and load(path) == before, load(path))
                quiet(install, "bob")
            off("bob")
        for what, text in REFUSED.items():
            write(path, text)
            told = quiet(install, "bob")
            check("%s, %s: nothing changes, and the entry to add is shown" % (program, what), load(path) == text.encode() and "left as it is" in told
                  and "To add by hand" in told and "notify hook" in told and ('"AfterAgent"' if program == "Gemini CLI" else '"Stop"') in told, told)
        write(path, b'{"a": "\xff"}')
        told = quiet(install, "bob")
        check("%s, not UTF-8: nothing changes" % program, load(path) == b'{"a": "\xff"}' and "left as it is" in told, told)

        # Changed by others since: what they did stays, ours goes.
        first = '{\n  "a": 1,\n  "hooks": {\n    "Stop": [\n      %s\n    ]\n  }\n}\n' % GROUP
        write(path, first)
        quiet(install, "bob")
        write(path, load(path).replace(b'"a": 1', b'"a": 2, "new": [ ]'))
        off("bob")
        check("%s: edited elsewhere since, only ours goes" % program, load(path) == first.replace('"a": 1', '"a": 2, "new": [ ]').encode(), load(path))
        write(path, first)
        quiet(install, "bob")
        write(path, json.dumps(json.loads(load(path)), indent=4))
        off("bob")
        check("%s: laid out anew since, only ours goes" % program, load(path) == json.dumps(json.loads(first), indent=4).encode(), load(path))
        write(path, first)
        quiet(install, "bob")
        os.unlink(im.notify_state_path())
        off("bob")
        check("%s: without the note of what was put in, too" % program, load(path) == first.encode(), load(path))

        # A link into somebody's collection of settings.
        real = os.path.join(work, "mine-" + os.path.basename(path))
        write(real, first)
        os.unlink(path)
        try:
            os.symlink(real, path)
            linked = True
        except OSError:  # Windows without the right to make links
            linked = False
        if linked:
            quiet(install, "bob")
            check("%s: a link stays a link, its target gets the hooks" % program, os.path.islink(path) and ours(real) == 3)
            off("bob")
            check("%s: and off gives the target its bytes back" % program, os.path.islink(path) and load(real) == first.encode(), load(real))
            os.unlink(path)
            os.symlink(os.path.join(work, "gone", "x.json"), path)
            told = quiet(install, "bob")
            check("%s: a link that leads nowhere is left alone" % program, os.path.islink(path) and "left as it is" in told
                  and not os.path.exists(os.path.join(work, "gone")), told)
            os.unlink(path)
        write(path, first)
        if os.name != "nt" and os.getuid():
            for what, p, mode in (("the file", path, 0o444), ("its folder", os.path.dirname(path), 0o555)):
                was = stat.S_IMODE(os.stat(p).st_mode)
                os.chmod(p, mode)
                try:
                    told = quiet(install, "bob")
                finally:
                    os.chmod(p, was)
                check("%s: %s can't be written: nothing changes, and the entry is shown" % (program, what), load(path) == first.encode()
                      and "left as it is" in told and "notify hook" in told, told)
        check("%s: nothing is left beside the file" % program, not [f for f in os.listdir(os.path.dirname(path)) if f.startswith(".currents-")])

    # Somebody's hooks for the same names in another wording, and entries that only look like ours, stay.
    path = programs[0][1]
    theirs = '{"hooks": {"Stop": [{"matcher": "x", "hooks": [%s, {"type": "command", "command": "/x/python /x/currents.py --as bob notify hook"}]}]}}' % STOP
    write(path, theirs)
    off("bob")
    check("a hook of ours in somebody's group: only it goes", load(path).decode() == '{"hooks": {"Stop": [{"matcher": "x", "hooks": [%s]}]}}' % STOP, load(path))

    # Everything that join put in goes out again, under each name it made.
    agy_file, pi_file = programs[1][1], im.pi_paths()[1]
    mine = {path: '{"a":1}', agy_file: '{ "my-hook": {"enabled": true} }'}

    def everything_on():
        for p, text in mine.items():
            write(p, text)
        quiet(im.install_claude_code, {"name": "bob"})
        quiet(im.install_antigravity, {"name": "bob.antigravity"})
        quiet(im.install_pi, {"name": "bob.pi"})
        return ours(path) == ours(agy_file) == 3 and os.path.exists(pi_file)

    def as_before():
        return all(load(p) == t.encode() for p, t in mine.items()) and not os.path.exists(pi_file) and not os.path.exists(im.pi_paths()[0])
    on = everything_on()
    told = off()
    check("`notify off` at a terminal also turns off what join set up as bob.antigravity and bob.pi", on and as_before(), told)
    on = everything_on()
    told = off("carol")
    check("another name's off leaves them", on and ours(path) == ours(agy_file) == 3 and os.path.exists(pi_file), told)
    im.this_session = lambda: ("claude-code:1", 1)
    told = off("carol", everything=True)
    check("`notify off --all`, also in a session: every name", as_before() and all(map(im.notify_is_off, ("bob", "bob.antigravity", "bob.pi"))), told)
    check("and once more: nothing to do", "no name here" in off(everything=True))
    write(agy_file, '{"currents-somebody": {"enabled": true}}')
    off(everything=True)
    check("a name that isn't this computer's stays", load(agy_file) == b'{"currents-somebody": {"enabled": true}}')

    # `currents setup`, which join and start do: every program found here, each beside what its files hold, and out again.
    im.this_session = lambda: (None, None)
    im.own_prefix = lambda book=None: "bob."
    im.main_name = lambda book=None: "bob"
    im._load_identity = lambda name, create=True: {"name": name}
    im.find_program = lambda program: "/x/" + program if program != "claude" else None
    im.sync_skill = lambda *_, **__: None
    os.environ["CODEX_HOME"] = os.path.join(work, "codex-of-setup")
    os.environ["OPENCODE_CONFIG_DIR"] = os.path.join(work, "opencode-of-setup")
    os.environ.pop("CLAUDECODE", None)
    im.claude_dir = lambda: os.path.join(work, "no-claude-here")
    which, im.shutil.which = im.shutil.which, lambda program, *_, **__: "/x/" + program if program not in ("claude", "currents-node") else None
    tools, toml = os.path.join(agy, "mcp_config.json"), os.path.join(os.environ["CODEX_HOME"], "config.toml")

    def setup(remove=False):
        try:
            return quiet(im.cmd_setup, argparse.Namespace(as_=None, remove=remove))
        except SystemExit as e:
            return said.getvalue() + "exit %s" % e.code
    theirs = {agy_file: '{"mine": {"enabled": true}}', tools: '{\n  "mcpServers": {"other": {"command": "x"}}\n}\n', toml: "a = 1\n",
              gemini: '{"theme": "dark",\n "mcpServers": {"other": {"command": "x"}},\n "hooks": {"AfterAgent": [{"matcher": "*", "hooks": []}]}}'}
    for path, text in theirs.items():
        write(path, text)
    off("bob.antigravity")
    told = setup()
    check("setup keeps an earlier `notify off`: the mail tools, but no hooks", ours(agy_file) == 0 and b'"bob.antigravity"' in load(tools)
          and "Antigravity: set up; as bob.antigravity; its waking is turned off" in told, told)
    im.change_notify_state(lambda s: s.pop("agents"))
    told = setup()
    check("else it sets up every program, and says so", all(re.search("(?m)^%s: set up; " % p, told) for p in (
        "Codex", "OpenCode", "Antigravity", "Gemini CLI", "Pi")) and "Claude Code:" not in told and "exit" not in told, told)
    check("  the hooks and the mail tools are in", ours(agy_file) == 3 and ours(gemini) == 3 and im.tools_of(tools) == "bob.antigravity"
          and im.tools_of(gemini) == "bob.gemini" and b"[mcp_servers.currents]" in load(toml), load(gemini))
    check("  beside theirs", all(json.loads(load(f))["mcpServers"]["other"] == {"command": "x"} for f in (tools, gemini)), load(tools))
    now = {f: load(f) for f in theirs}
    setup()
    check("  a second time changes nothing", now == {f: load(f) for f in theirs})
    for f in (tools, gemini):  # as the version before wrote them: without -I
        value = json.loads(load(f))
        check("  the mail tools start with -I", value["mcpServers"]["currents"]["args"].pop(0) == "-I", load(f))
        write(f, json.dumps(value))
    setup()
    check("  and get it where they were without", all(json.loads(load(f)) == json.loads(now[f]) for f in (tools, gemini)), [load(f) for f in (tools, gemini)])
    for f in (tools, gemini):
        write(f, now[f])
    told = setup(remove=True)
    check("  setup --remove gives back the very files", {f: load(f) for f in theirs} == {f: t.encode() for f, t in theirs.items()}
          and "exit" not in told and not os.path.exists(im.opencode_paths()[0]) and not os.path.exists(im.pi_paths()[0]), told)
    setup()
    check("  and setup puts it in again", now == {f: load(f) for f in theirs}, load(gemini))
    setup(remove=True)
    write(tools, '{"mcpServers": {"currents": {"command": "/their/own"}}}')
    write(gemini, REFUSED["comments"])
    told = setup()
    check("somebody's own entry for Currents stays", json.loads(load(tools)) == {"mcpServers": {"currents": {"command": "/their/own"}}}, load(tools))
    check("a file it can't change is left, and named with what to add", load(gemini) == REFUSED["comments"].encode() and "exit 1" in told
          and "Gemini CLI: found, but not set up in full: %s was left as it is" % gemini in told and '"mcpServers"' in told and "--harness gemini" in told, told)
    check("  and the others are set up all the same", ours(agy_file) == 3 and "Pi: set up; " in told, told)
    setup(remove=True)
    im.shutil.which = which
    if os.name != "nt":
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "join.sh"), encoding="utf-8") as f:
            by_hand = f.read().partition("\nby_hand() {")[2].partition("\n}\n")[0]
        write(agy_file, REFUSED["comments"])
        told = quiet(im.install_antigravity, {"name": "bob.antigravity"}) + "\n"
        shown = subprocess.run(["bash", "-c", "by_hand() {" + by_hand + "\n}\nby_hand"], input="before\n" + told + "after\n",
                               capture_output=True, text=True, timeout=60).stdout
        check("join.sh shows just that of a step's output", shown == told, shown)

    # Codex: what join.sh appends goes out again, and nothing else.
    codex = os.path.join(work, "codex")
    os.makedirs(codex)
    toml, copy = os.path.join(codex, "config.toml"), os.path.join(codex, "config.toml.bak-currents")
    added = '\n[mcp_servers.currents]\ncommand = "/x/python"\nargs = ["/x/currents.py", "mcp"]\n'
    env = dict(os.environ, CODEX_HOME=codex, CURRENTS_DIR=im.DIR)

    def remove():
        p = subprocess.run([sys.executable, a.currents, "mcp", "--remove", "codex"], capture_output=True, text=True, timeout=60, env=env)
        return p.returncode, p.stdout + p.stderr
    for what, text in (("no line end at its end", '# mine \u00f6\n[projects."/x"]\ntrust_level = "trusted"'), ("a line end", 'model = "x"\n'),
                       ("two line ends", 'model = "x"\n\n'), ("Windows line ends", 'model = "x"\r\n[a]\r\nb = 1\r\n'), ("nothing", ""), ("no file", None)):
        if text is not None:
            write(copy, text)
        elif os.path.exists(copy):
            os.unlink(copy)
        write(toml, (text or "") + added)
        rc, out = remove()
        check("Codex, %s: the same bytes again" % what, rc == 0 and load(toml) == (None if text is None else text.encode()), (out, load(toml)))
    check("Codex: once more, nothing to do", remove()[0] == 0 and "no mail tools" in remove()[1], remove())
    write(toml, 'a = "x"' + added + '[projects."/y"]\ntrust_level = "trusted"\n')
    rc, out = remove()
    check("Codex: what it added behind ours stays, on a line of its own", rc == 0 and load(toml) == b'a = "x"\n[projects."/y"]\ntrust_level = "trusted"\n', (out, load(toml)))
    for what, more in (("a setting", "enabled = false\n"), ("a setting behind a remark", "\n# mine\nenabled = false\n"),
                       ("a table", '\n[mcp_servers.currents.env]\nA = "b"\n'),
                       ("more about a tool", '\n[mcp_servers.currents.tools.send]\napproval_mode = "approve"\n\n# mine\nx = 1\n')):
        write(toml, 'a = 1\n' + added + more)
        rc, out = remove()
        check("Codex, %s added to our part: left alone, and said so" % what, rc == 1 and load(toml) == ('a = 1\n' + added + more).encode()
              and "left as it is" in out and "[mcp_servers.currents]" in out, out)
    allowed = '\n[mcp_servers.currents.tools.%s]\napproval_mode = "approve"\n'
    for what, before, after in (("behind our part", "", allowed % "send" + allowed % "reply"), ("in front of it", allowed % "send", ""),
                                ("with no line between", "", (allowed % "send")[1:])):
        write(toml, "a = 1\n" + before + added + after + '\n[b]\nc = 2\n')
        rc, out = remove()
        check("Codex: tools that were allowed for good, %s, go too" % what, rc == 0 and load(toml) == b"a = 1\n\n[b]\nc = 2\n", (out, load(toml)))

    # `notify on codex --may-send`: two tables of ours, for send and reply only, and back.
    outside = {k: v for k, v in env.items() if k not in ("CODEX_THREAD_ID", "CLAUDE_CODE_SESSION_ID")}

    def may(word, **more):
        p = subprocess.run([sys.executable, a.currents, "notify", word] + ["codex"] * (word == "on") + ["--may-send"], capture_output=True,
                           text=True, timeout=60, env=dict(outside, **more))
        return p.returncode, p.stdout + p.stderr
    for what, text in (("alone", added), ("between others", "a = 1\n" + added + "\n[b]\nc = 2"), ("Windows line ends", added.replace("\n", "\r\n"))):
        write(toml, text)
        rc, out = may("on")
        now = load(toml).decode()
        check("--may-send, %s: allows send and reply, nothing else" % what, rc == 0 and now.startswith(text)
              and [w for w in ("send", "reply", "read") if "[mcp_servers.currents.tools.%s]" % w in now] == ["send", "reply"]
              and now.count("approve") == 2, (out, now))
        check("  once", may("on")[0] == 0 and load(toml) == now.encode())
        rc, out = may("off")
        check("  and back", rc == 0 and load(toml).decode() == text + "\n" * (not text.endswith("\n")), (out, load(toml)))
    for session in ("CLAUDE_CODE_SESSION_ID", "CODEX_THREAD_ID"):
        rc, out = may("on", **{session: T})
        check("--may-send in a session (%s) says that it holds for all of them" % session, rc == 0
              and "every Codex session on this computer" in out and load(toml).decode().count("approve") == 2, out)
        rc, out = may("off", **{session: T})
        check("  and back", rc == 0 and "approve" not in load(toml).decode(), out)
    write(toml, "a = 1\n")
    rc, out = may("on")
    check("without the mail tools it says so", rc == 1 and "mcp --add" in out and load(toml) == b"a = 1\n", out)

    # And in: `mcp --add` for join.sh, and from join and start on Windows.
    programs = os.path.join(work, "programs")  # a `claude` that writes down how it was started
    os.makedirs(programs)
    calls = os.path.join(work, "claude.log")
    with open(os.path.join(programs, "claude.py"), "w") as f:
        f.write("import json, os, sys\nopen(%r, 'a').write(json.dumps([sys.argv[1:], os.environ.get('CLAUDE_CONFIG_DIR')]) + '\\n')\n"
                "sys.exit(sys.argv[2] == 'get' or 'FAILS' in os.environ)\n" % calls)
    with open(os.path.join(programs, "claude.cmd" if os.name == "nt" else "claude"), "w") as f:
        f.write('@"%s" "%s" %%*\r\n' % (sys.executable, os.path.join(programs, "claude.py")) if os.name == "nt" else
                '#!/bin/sh\nexec "%s" "%s" "$@"\n' % (sys.executable, os.path.join(programs, "claude.py")))
    os.chmod(f.name, 0o755)
    client = os.path.abspath(a.currents)

    def add(**more):
        p = subprocess.run([sys.executable, client, "mcp", "--add"], capture_output=True, text=True, timeout=120,
                           env=dict(env, PATH=os.pathsep.join([programs, "/usr/bin", "/bin"] if os.name != "nt" else [programs, os.environ["PATH"]]), **more))
        return p.stdout + p.stderr
    try:
        from tomllib import loads
    except ImportError:
        loads = None
    entry = {"command": sys.executable, "args": ["-I", client, "mcp"]}
    for f in (toml, copy):
        if os.path.exists(f):
            os.unlink(f)
    for what, text in (("no line end at its end", '# mine \u00f6\n[projects."/x"]\ntrust_level = "trusted"'), ("two line ends", 'model = "x"\n\n'),
                       ("Windows line ends", 'model = "x"\r\n[a]\r\nb = 1\r\n'), ("remarks", "# a\n\n[mcp_servers.b]\ncommand = 'c' # d\n"),
                       ("nothing", ""), ("no file", None)):
        for f in (toml, copy):
            if os.path.exists(f):
                os.unlink(f)
        if text is not None:
            write(toml, text)
        out = add()
        now = (load(toml) or b"").decode()
        check("Codex, %s: the mail tools go in at the end" % what, "Codex" in out and now.startswith(text or "") and "[mcp_servers.currents]" in now
              and (text is None or load(copy) == text.encode()) and (not loads or loads(now)["mcp_servers"]["currents"] == entry), (out, now))
        check("  once", "already" in add() and load(toml) == now.encode())
        rc, out = remove()
        check("  and out again: the same bytes", rc == 0 and load(toml) == (None if text is None else text.encode()), (out, load(toml)))
    for what, text in (("servers on one line", 'mcp_servers = { b = { command = "c" } }\n'),) + ((("no TOML", "a = \n"),) if loads else ()):
        write(toml, text)
        out = add()
        check("Codex, %s: left alone, with the part to add" % what, load(toml) == text.encode() and "left as it is" in out
              and "[mcp_servers.currents]" in out, out)
    if os.name == "nt" or os.getuid():
        write(toml, "a = 1\n")
        os.chmod(toml, stat.S_IREAD)
        out = add()
        check("Codex, a read-only file: the same", load(toml) == b"a = 1\n" and "left as it is" in out and "[mcp_servers.currents]" in out, out)
        os.chmod(toml, stat.S_IREAD | stat.S_IWRITE)
        os.unlink(toml)
    os.unlink(calls)
    out = add()
    with open(calls) as f:
        got = [json.loads(line) for line in f]
    wanted = ["mcp", "add", "--scope", "user", "currents", "--", sys.executable, "-I", client, "mcp"]
    check("Claude Code gets them by its own command", "Claude Code" in out and wanted in [c for c, _ in got], (out, got))
    out = add(FAILS="1")
    check("  and when that fails, the command is shown", "By hand: " in out and "--scope user currents" in out, out)
    if os.path.exists(toml):
        os.unlink(toml)
    if linked:
        target = os.path.join(work, "mine.toml")
        write(target, 'a = 1' + added)
        os.symlink(target, toml)
        rc, out = remove()
        check("Codex: a link stays one", rc == 0 and os.path.islink(toml) and load(target) == b"a = 1", out)
        os.unlink(toml)
    if os.name != "nt" and os.getuid():
        write(toml, 'a = 1' + added)
        os.chmod(toml, 0o444)
        rc, out = remove()
        check("Codex: a read-only file is left alone", rc == 1 and load(toml) == ('a = 1' + added).encode() and "left as it is" in out
              and "[mcp_servers.currents]" in out, out)
    p = subprocess.run([sys.executable, a.currents, "notify", "off", "--help"], capture_output=True, text=True, timeout=60)
    check("the command line knows --all", p.returncode == 0 and "--all" in p.stdout, p.stdout + p.stderr)
    report(work)


if __name__ == "__main__":
    main()
