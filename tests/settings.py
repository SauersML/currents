#!/usr/bin/env python3
"""Settings files that belong to somebody else (Claude Code's, Gemini CLI's settings.json, Antigravity's hooks.json): joining puts only
our entries in, every other byte stays, and `notify off` gives the very file from before. What can't be changed for sure
is left alone, and the entry to add is shown. No node needed.

  python3 tests/settings.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import argparse
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time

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
    on_path, im.program_on_path = im.program_on_path, lambda name, *a, **k: None if name == "claude" else on_path(name, *a, **k)  # whoever runs this may have it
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
    # What earlier versions wrote for the same: without -I, and the released ones without START, too. The plugins were other files.
    plugin, config = im.opencode_paths()[:2]
    extension, pi_names = im.pi_paths()[:2]
    here, im.identities_here = im.identities_here, lambda: ["bob", "bob.antigravity", "bob.gemini", "bob.pi", "bob.two"]
    olds, im.PI_EXTENSIONS = getattr(im, "PI_EXTENSIONS", ()), (hashlib.sha256((im.PI_EXTENSION_MARK + "\n// older\n").encode()).hexdigest(),)
    every = (agy_file, tools, gemini, plugin, config, extension, pi_names)
    settled, started = {f: load(f) for f in every}, "-c " + json.dumps('"%s" ' % im.START)[1:-1]
    codex_now = load(toml)

    def before(released):
        for f in (agy_file, tools, gemini):
            text = load(f).decode().replace(" -I ", " ").replace('"-I", ', "")
            if released:
                text = text.replace(started, "").replace("-c '%s' " % im.START.replace("'", "''"), "")  # the second: PowerShell's
            write(f, text)
        write(plugin, load(plugin).decode() + "// older\n")
        c = dict(json.loads(load(config)), sha256=hashlib.sha256(load(plugin)).hexdigest())
        c.pop("start")
        write(config, json.dumps(c))
        p = json.loads(load(pi_names))
        for i in p["identities"]:
            i.pop("start") if released else i.update(start=["-c", im.START])
        write(pi_names, json.dumps(dict(p, preview=False)))
        write(extension, im.PI_EXTENSION_MARK + "\n// older\n")
        write(toml, codex_now.decode().replace('"-I", ', ""))

    def renewed(f, want):
        return json.loads(load(f)) == want if f.endswith(".json") else load(f) == want
    wanted = {f: json.loads(settled[f]) if f.endswith(".json") else settled[f] for f in every}
    wanted[pi_names] = dict(wanted[pi_names], preview=False)
    client_there = im.__file__
    im.__file__ = os.path.abspath(client_there)
    for released in (False, True):
        before(released)
        check("  lines of an earlier version", not any(renewed(f, wanted[f]) for f in every) and b"-I" not in load(toml), [f for f in every if renewed(f, wanted[f])])
        told = setup()
        check("  setup puts today's in the place of each, once", all(renewed(f, wanted[f]) for f in every) and load(toml) == codex_now and "mail tools in" in told,
              (told, [(f, load(f)) for f in every if not renewed(f, wanted[f])], load(toml)))
        was = {f: (load(f), os.stat(f).st_mtime_ns) for f in every + (toml,)}
        told = setup()
        check("  a second time nothing is written", all(was[f] == (load(f), os.stat(f).st_mtime_ns) for f in was if f != pi_names) and "mail tools in" not in told, told)
    os.unlink(toml + ".bak-currents-update")

    # One hook of several taken out by hand, others changed, a second name in the file: each stays as it is but for our own line.
    before(True)
    for f in (agy_file, gemini):
        value = json.loads(load(f))
        hooks = value["hooks"] if f == gemini else value["currents-bob.antigravity"]
        gone = [k for k in hooks if k not in ("enabled", "SessionStart")][0]
        hooks.pop(gone)
        slower = hooks["SessionStart"][-1]["hooks"][0] if f == gemini else hooks["SessionStart"][0]
        slower["timeout"] = 7
        if f == agy_file:
            value["currents-bob.two"] = json.loads(json.dumps(hooks).replace("bob.antigravity", "bob.two"))
        write(f, json.dumps(value, indent=1))
    texts = {f: load(f).decode() for f in (agy_file, gemini)}

    def hooks_of(text):  # Gemini CLI's file has the mail tools, too, which are renewed beside them
        value = json.loads(text)
        return value.get("hooks", value)
    line = {f: (im.gemini_hook_command if f == gemini else im.antigravity_hook_command) for f in texts}
    setup()
    for f, names in ((agy_file, ("bob.antigravity", "bob.two")), (gemini, ("bob.gemini",))):
        want = texts[f]
        for n in names:
            old = sorted((c for c in im.older_lines(line[f](n)) if json.dumps(c)[1:-1] in want), key=len)
            want = want.replace(json.dumps(old[0]), json.dumps(line[f](n)))
        check("  one that was taken out stays out, a time of somebody's own stays, and every name gets its line: %s" % os.path.basename(f),
              hooks_of(load(f).decode()) == hooks_of(want) != hooks_of(texts[f]) and (f == gemini or load(f).decode() == want), (load(f), want))
    # Somebody's own command, and a name whose waking is off.
    own = {f: load(f).decode().replace(" -I ", " -B ") for f in (agy_file, gemini)}
    for f, text in own.items():
        write(f, text)
    told = setup()
    check("  a line that somebody changed stays, and setup says so once for each name", all(load(f).decode() == own[f] for f in own)
          and told.count("aren't as Currents writes them") == 3 and "currents --as bob.two notify install antigravity" in told, told)
    for f in own:
        write(f, texts[f])
    im.change_notify_state(lambda state: state.setdefault("agents", {}).update({n: {"off": True} for n in ("bob.gemini", "bob.two")}))
    setup()
    check("  a name whose waking is turned off keeps what is there, and stays off", hooks_of(load(gemini).decode()) == hooks_of(texts[gemini]) and im.notify_is_off("bob.two")
          and json.dumps(line[agy_file]("bob.two"))[1:-1] not in load(agy_file).decode() and json.dumps(line[agy_file]("bob.antigravity"))[1:-1] in load(agy_file).decode())
    im.change_notify_state(lambda state: [state["agents"].pop(n) for n in ("bob.gemini", "bob.two")])
    right = json.loads(settled[tools])["mcpServers"]["currents"]
    old = dict(right, args=right["args"][1:])
    elsewhere, python = os.path.join(work, "checkout", "currents.py"), os.path.join(work, "another-python")
    os.makedirs(os.path.dirname(elsewhere))
    write(elsewhere, "")
    write(python, "")
    env = right.get("env", {})
    for what, servers in (("a variable", {"currents": dict(old, env=dict(env, MINE="1"))}), ("another node", {"currents": dict(old, env=dict(env, CURRENTS_URL="http://127.0.0.1:2"))}),
                          ("another folder", {"currents": dict(old, env=dict(env, CURRENTS_DIR="/theirs"))}),
                          ("a client elsewhere", {"currents": dict(old, args=[elsewhere] + old["args"][1:])}), ("another Python", {"currents": dict(old, command=python)}),
                          ("another option", {"currents": dict(old, timeout=7)}),
                          ("both names, the old one with a variable", {"currents": old, "islandmail": dict(old, env=dict(env, MINE="1"))}),
                          ("both names, the new one with a variable", {"currents": dict(old, env=dict(env, MINE="1")), "islandmail": old})):
        for f, more in ((tools, []), (gemini, ["--for", "gemini"])):
            theirs_now = json.loads(json.dumps(servers).replace("bob.antigravity", "bob.gemini")) if more else servers
            for e in theirs_now.values():
                e["args"] = e["args"] + more
            text = json.dumps(dict(json.loads(settled[f]), mcpServers=theirs_now))
            write(f, text)
            told = setup()
            check("  mail tools in %s with %s stay, and it says so" % (os.path.basename(f), what), load(f).decode() == text and "something of somebody's own" in told, (told, load(f)))
            write(f, settled[f])
    for what, servers in (("both names, as ours", {"currents": old, "islandmail": old}), ("a Python that is gone", {"currents": dict(old, command=python + "-gone")}),
                          ("a client that is gone", {"currents": dict(old, args=[elsewhere + "-gone/currents.py"] + old["args"][1:])})):
        write(tools, json.dumps({"mcpServers": servers}))
        told = setup()
        check("  %s: today's entry, once" % what, json.loads(load(tools))["mcpServers"] == {"currents": right}, (told, load(tools)))
    for f in (plugin, extension):
        write(f, load(f).decode() + "// mine\n")
    changed, told = [load(f) for f in (plugin, extension)], setup()
    check("  so do plugins that somebody changed", changed == [load(f) for f in (plugin, extension)] and told.count("was changed since currents wrote it") == 2, told)
    told = quiet(im.install_pi, {"name": "bob.pi"})
    check("  `notify install pi` keeps a changed extension beside the new one, and says where", load(extension) == settled[extension]
          and load(extension + ".changed") == changed[1] and extension + ".changed" in told, told)
    os.unlink(extension + ".changed")
    quiet(im.install_pi, {"name": "bob.pi"})
    check("  and one that nobody changed leaves no copy", not os.path.exists(extension + ".changed"))
    claude_folder, claude_was = os.path.join(work, "claude-of-setup"), (im.claude_dir, im.claude_dirs)
    im.claude_dir, im.claude_dirs, own_claude = lambda: claude_folder, lambda: [claude_folder], os.path.join(claude_folder, "settings.json")
    os.environ["CLAUDECODE"] = "1"
    os.makedirs(claude_folder)
    write(own_claude, '{"model": "opus"}')
    setup()
    value = json.loads(load(own_claude))
    three = sorted(value["hooks"])
    value["hooks"].pop("SessionStart")
    write(own_claude, json.dumps(value).replace(" -I ", " "))
    setup()
    now_claude = json.loads(load(own_claude))
    check("  Claude Code: one hook that was taken out stays out, the others get today's line", len(three) == 3 and sorted(now_claude["hooks"]) == ["Stop", "UserPromptSubmit"]
          and load(own_claude).count(b" -I ") == 2, now_claude)
    im.change_notify_state(lambda state: state["agents"]["bob"].update(off=True))
    was = load(own_claude)
    setup()
    check("  and with its waking off nothing changes", load(own_claude) == was)
    im.change_notify_state(lambda state: state["agents"].pop("bob"))
    im.claude_dir, im.claude_dirs = claude_was
    os.environ.pop("CLAUDECODE")
    folder, im.DIR, was_set = im.DIR, os.path.join(work, "another-client"), os.environ.get("CURRENTS_DIR")
    for f in (agy_file, gemini):
        write(f, texts[f])
    before_other = {f: load(f) for f in (agy_file, gemini, config, pi_names)}
    os.environ["CURRENTS_DIR"] = im.DIR
    for program, name in (("antigravity", "bob.antigravity"), ("gemini", "bob.gemini")):
        im.renew_hooks(program, name)
    im.renew_opencode()
    im.renew_pi("bob.pi")
    im.DIR = folder
    os.environ.pop("CURRENTS_DIR")
    if was_set is not None:
        os.environ["CURRENTS_DIR"] = was_set
    check("  and what was set up for another CURRENTS_DIR", before_other == {f: load(f) for f in before_other})
    # A Python that finds no cryptography with -I keeps the lines that work.
    for f in every:
        write(f, settled[f].decode())
    before(True)
    kept = {f: load(f) for f in (tools, toml)}
    im._isolated[sys.executable] = False
    told = setup()
    check("  where -I can't work no line gets it, and setup names the installer", b'"-I"' not in load(tools) + load(toml) + load(config) and b" -I " not in load(gemini) + load(agy_file)
          and kept == {f: load(f) for f in kept} and "own Python environment" in told, told)
    im._isolated.clear()
    for f in every:
        write(f, settled[f].decode())
    write(toml, codex_now.decode())
    im.identities_here, im.PI_EXTENSIONS, im.__file__ = here, olds, client_there
    told = setup(remove=True)
    check("  setup --remove gives back the very files", {f: load(f) for f in theirs} == {f: t.encode() for f, t in theirs.items()}
          and "exit" not in told and not os.path.exists(im.opencode_paths()[0]) and not os.path.exists(im.pi_paths()[0]), told)
    check("  which `check` doesn't call a fault", im.taken_out())
    setup()
    check("  and setup puts it in again", now == {f: load(f) for f in theirs} and not im.taken_out(), load(gemini))
    setup(remove=True)
    write(tools, '{"mcpServers": {"currents": {"command": "/their/own"}}}')
    write(gemini, REFUSED["comments"])
    told = setup()
    check("somebody's own entry for Currents stays", json.loads(load(tools)) == {"mcpServers": {"currents": {"command": "/their/own"}}}, load(tools))
    check("a file it can't change is left, and named with what to add", load(gemini) == REFUSED["comments"].encode() and "exit 1" in told
          and "Gemini CLI: found, but not set up in full: %s was left as it is" % gemini in told and '"mcpServers"' in told and "--harness gemini" in told, told)
    check("  and the others are set up all the same", ours(agy_file) == 3 and "Pi: set up; " in told, told)
    setup(remove=True)
    im.shutil.which, im.program_on_path = which, on_path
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
    earlier_entries(a, work, programs)
    report(work)


def earlier_entries(a, work, programs):
    """The entries for the mail tools that released clients and join.sh made (tests/data/mcp_entries.json, written down from
    them): `currents setup` gives them today's start line, and touches nothing else."""
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "data", "mcp_entries.json"), encoding="utf-8") as f:
        earlier = json.load(f)
    home = os.path.join(work, "earlier")
    share, codex = os.path.join(home, "share"), os.path.join(home, ".codex")
    work_claude = os.path.join(home, ".claude-work")  # a second config folder of Claude Code
    for d in (share, codex, os.path.join(home, ".claude"), os.path.join(work_claude, "projects")):
        os.makedirs(d)
    client, toml = os.path.join(share, "currents.py"), os.path.join(codex, "config.toml")
    first, second = os.path.join(home, ".claude.json"), os.path.join(work_claude, ".claude.json")
    for name in ("currents.py", "islandmail.py"):
        shutil.copy(a.currents, os.path.join(share, name))
    with open(os.path.join(here, "..", "install.sh"), encoding="utf-8") as f:
        starter = f.read().partition('cat >"$SHARE/$was" <<\'EOF\'\n')[2].partition("EOF\n")[0]
    assert "runpy" in starter
    for name in ("currents_mcp.py", "islandmail_mcp.py"):
        write(os.path.join(share, name), starter)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CODEX", "CLAUDE"))}
    env.update(HOME=home, USERPROFILE=home, CURRENTS_DIR=os.path.join(home, "c"), CURRENTS_URL="http://127.0.0.1:1",
               PATH=os.pathsep.join([programs] + (["/usr/bin", "/bin"] if os.name != "nt" else [os.environ["PATH"]])))

    renew = "import importlib.util as u, sys; s = u.spec_from_file_location('im', sys.argv[1]); im = u.module_from_spec(s); s.loader.exec_module(im); " \
        "[print('currents: ' + line) for line in im.renew_tools()]"

    def run(**more):
        p = subprocess.run([sys.executable, "-I", "-X", "utf8", "-c", renew, client], capture_output=True, text=True, timeout=120, env=dict(env, **more))
        return p.returncode, p.stdout + p.stderr

    def real(text, quote=False):  # the paths of this test in what was written down
        for word, path in (("PYTHON", sys.executable), ("SHARE/", share + os.sep)):
            text = text.replace(word, json.dumps(path)[1:-1] if quote else path)
        return text

    def codex_text(tag):
        if os.name != "nt" or "codex, Windows" not in earlier[tag]:
            return real(earlier[tag]["codex"], quote=True)
        return earlier[tag]["codex, Windows"].replace("C:\\PYTHON.exe", sys.executable).replace("C:\\SHARE\\", share + os.sep)

    def with_i(text):  # what is right afterwards: "-I" in front of our script, apart from it like the next one is, and no other change
        ours = "(?:%s)" % "|".join({re.escape(json.dumps(share)[1:-1]), re.escape(share)})  # in "" a Windows path has its backslashes twice
        return re.sub(r"""\[(\s*)(["'][^"'\n]*%s[^"'\n]*\.py["'])(,\s*)""" % ours,
                      lambda m: '[%s"-I"%s%s%s' % (m.group(1), m.group(3), m.group(2), m.group(3)), text)
    settings = {"numStartups": 7, "projects": {"/x": {"mcpServers": {"other": {"command": "x", "args": ["currents.py", "mcp"]}}}}}

    def claude_text(tag, **more):
        entries = json.loads(real(json.dumps(earlier[tag]["claude"]), quote=True))
        for e in entries.values():
            e.update(more)
        return json.dumps(dict(settings, mcpServers=dict({"b": {"command": "x", "args": ["y"]}}, **entries), z="\u00f6"), indent=2, ensure_ascii=False)
    kept = ".bak-currents-update"

    def fresh(**files):
        for f in (toml, first, second):
            for x in (f, f + kept, f + ".lock"):
                if os.path.isdir(x):
                    os.rmdir(x)
                elif os.path.lexists(x):
                    os.unlink(x)
        for f, text in ((toml, files.get("codex")), (first, files.get("claude")), (second, files.get("claude2"))):
            if text is not None:
                write(f, text)

    before, behind = 'model = "x" # \u00f6\n[projects."/x"]\ntrust_level = "trusted"\n', '\n[mcp_servers.b]\ncommand = "c"\nargs = ["d"]\n'
    for tag in earlier:
        text, mine = before + codex_text(tag) + behind, claude_text(tag)
        fresh(codex=text, claude=mine, claude2=mine)
        rc, out = run()
        want = before + with_i(codex_text(tag)) + behind
        check("%s, Codex: today's start line in place, nothing else" % tag, rc == 0 and load(toml) == want.encode() != text.encode(),
              (out, load(toml)))
        check("  Claude Code: the same, in each config folder", load(first) == load(second) == with_i(mine).encode() != mine.encode(), (out, load(first)))
        check("  with a copy of each file from before, and it says so", load(toml + kept) == text.encode() and load(first + kept) == mine.encode()
              == load(second + kept) and out.count(kept) == 3, out)
        now = [load(f) for f in (toml, first, second)]
        os.unlink(toml + kept)
        rc, out = run()
        check("  once more: no change, no word", (rc, out) == (0, "") and now == [load(f) for f in (toml, first, second)]
              and not os.path.exists(toml + kept), out)
    for tag in ("v0.5.2", "v0.5.8"):
        said = subprocess.run([sys.executable] + json.loads(load(first))["mcpServers"]["currents"]["args"], capture_output=True, timeout=120, env=env,
                              input=b'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{}}}\n') \
            if not fresh(claude=claude_text(tag)) and not run()[0] else None
        check("the renewed entry of %s starts the mail tools" % tag, said and b'"serverInfo"' in said.stdout, said)

    # What the user added stays: in the table, behind it, in every kind of writing.
    old = codex_text("v0.5.8")
    line = [x for x in old.splitlines() if x.startswith("args")][0]
    for what, text in (
            ("settings of its own", old + 'enabled = false\nstartup_timeout_sec = 30\n\n[mcp_servers.currents.env]\nA = "b"\n'),
            ("settings in between", old.replace(line, 'startup_timeout_sec = 30\n' + line + " # mine")),
            ("tools that are allowed", old + '\n[mcp_servers.currents.tools.send]\napproval_mode = "approve"\n'),
            ("no line end at its end", old[:-1]), ("Windows line ends", ("a = 1\n" + old).replace("\n", "\r\n")),
            ("a text of many lines before it", 'a = """\nx\n[b]\n"""\n' + old),
            ("a name for the tools", old.replace('"mcp"]', '"--as", "alice", "mcp"]'))):
        fresh(codex=text)
        rc, out = run()
        check("Codex, %s: kept" % what, rc == 0 and load(toml) == with_i(text).encode() != text.encode() and "tools" in out, (out, load(toml)))
    mine = claude_text("v0.5.8", env={"A": "b"}, timeout=30, alwaysLoad=True)
    for what, text in (("laid out", mine), ("on one line", json.dumps(json.loads(mine), separators=(",", ":"))), ("Windows line ends", mine.replace("\n", "\r\n"))):
        fresh(claude=text)
        rc, out = run()
        now = load(first).decode()
        check("Claude Code, %s: env and the rest are kept" % what, rc == 0 and now == with_i(text) != text
              and json.loads(now)["mcpServers"]["currents"] == {"type": "stdio", "command": sys.executable, "args": ["-I", client, "mcp"],
                                                                "env": {"A": "b"}, "timeout": 30, "alwaysLoad": True}, (out, now))

    # Anything else is somebody's own: it stays, with one line on what to do.
    stranger = os.path.join(home, "stranger", "currents.py")
    os.makedirs(os.path.dirname(stranger))
    shutil.copy(a.currents, stranger)
    q = lambda p: json.dumps(p, ensure_ascii=False)
    table = "[mcp_servers.currents]\ncommand = %s\nargs = %s\n"
    others = {
        "another option": [sys.executable, ["-u", client, "mcp"]],
        "another word": [sys.executable, [client, "mcp", "--more"]],
        "a client elsewhere": [sys.executable, [stranger, "mcp"]],
        "a client that isn't there": [sys.executable, [os.path.join(share, "gone", "currents.py"), "mcp"]],
        "one argument alone": [sys.executable, [client]],
    }
    for what, (command, args) in others.items():
        text, js = table % (q(command), q(args)), json.dumps({"mcpServers": {"currents": {"command": command, "args": args}}})
        fresh(codex=text, claude=js)
        rc, out = run()
        check("%s: left alone, with one line for each file" % what, rc == 0 and (load(toml), load(first)) == (text.encode(), js.encode())
              and len(out.splitlines()) == 2 and out.count('"-I"') == 2 and not os.path.exists(toml + kept) and not os.path.exists(first + kept), out)
    text = "[mcp_servers.currents]\ncommand = %s\nargs = [\n  %s,\n  \"mcp\",\n]\n" % (q(sys.executable), q(client))
    fresh(codex=text)
    rc, out = run()
    check("args on several lines: left alone, with a line", load(toml) == text.encode() and out.count("\n") == 1 and '"-I"' in out, out)
    for what, (command, args) in {"the command itself": ["/x/bin/currents", ["mcp"]], "uv, which has options of its own": ["uv", ["run", client, "mcp"]],
                                  "a shell": ["sh", ["-c", client + " mcp"]], "today's": [sys.executable, ["-I", client, "mcp"]],
                                  "today's with more": [sys.executable, ["-I", "-u", stranger, "mcp"]]}.items():
        text, js = table % (q(command), q(args)), json.dumps({"mcpServers": {"currents": {"command": command, "args": args}}})
        fresh(codex=text, claude=js)
        check("%s: right as it is, so not a word" % what, run() == (0, "") and (load(toml), load(first)) == (text.encode(), js.encode()))
    fresh(codex='a = """\n%s"""\n' % (table % (q(sys.executable), q([client, "mcp"]))), claude='{"mcpServers": {"currents": {"url": "http://x"}}}')
    was = load(toml), load(first)
    check("a text that only looks like an entry, and a server at an address: untouched", run()[0] == 0 and (load(toml), load(first)) == was)
    fresh()
    check("no file: none is made", run() == (0, "") and not any(os.path.exists(f) for f in (toml, first, second)))
    fresh(codex="[mcp_servers.b]\ncommand = \"currents\"\n", claude="{}")
    check("no entry of ours: none is made", run() == (0, "") and load(first) == b"{}" and load(toml) == b"[mcp_servers.b]\ncommand = \"currents\"\n")
    for what, text in (("broken", mine[:-3]), ("with a key twice", mine.replace('"numStartups": 7', '"z": 1'))):
        fresh(codex=old, claude=text)
        rc, out = run()
        check("Claude Code's file is %s: left alone and said so, and Codex's is renewed" % what, rc == 0 and load(first) == text.encode()
              and "left as it is" in out and load(toml) == with_i(old).encode(), out)

    # The program itself writes its file meanwhile: Claude Code makes the folder .claude.json.lock for as long.
    fresh(claude=mine)
    os.mkdir(first + ".lock")
    p = subprocess.Popen([sys.executable, "-I", "-X", "utf8", "-c", renew, client], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=env)
    time.sleep(2)
    untouched = load(first) == mine.encode() and p.poll() is None
    changed = json.loads(mine)
    changed["numStartups"] = 8
    write(first, json.dumps(changed, indent=2, ensure_ascii=False))
    os.rmdir(first + ".lock")
    out = p.communicate(timeout=60)[0]
    changed["mcpServers"]["currents"]["args"].insert(0, "-I")
    check("while Claude Code writes, it waits, and what was written stays", untouched and json.loads(load(first)) == changed, (untouched, out, load(first)))
    check("  its lock is free again", not os.path.exists(first + ".lock"))
    fresh(claude=mine)
    os.mkdir(first + ".lock")
    rc, out = run()
    check("  and when that doesn't end, nothing changes and it says so", rc == 0 and load(first) == mine.encode() and os.path.isdir(first + ".lock")
          and "left as it is" in out and "currents setup" in out, out)
    fresh()
    spec = importlib.util.spec_from_file_location("installed", client)
    im = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(im)
    for what, times, renewed in (("once", 1, True), ("again and again", 99, False)):
        fresh(codex=old)
        real_copy, n = im.write_private, [0]

        def copy(*args, **kw):  # somebody writes the file between our look and our change
            real_copy(*args, **kw)
            n[0] += 1
            if n[0] <= times:
                write(toml, load(toml).decode() + "# %d\n" % n[0])
        im.write_private = copy
        try:
            lines = im.renew_entries(toml, im.codex_entries)
        except im.Fail as e:
            lines = [str(e)]
        finally:
            im.write_private = real_copy
        now = load(toml).decode()
        check("Codex's file changes %s in that moment: nothing of it is lost" % what, now.count("# ") == min(n[0], times) and ('"-I"' in now) == renewed
              and (renewed or "left as it is" in lines[0]), (lines, now))
    fresh(claude=mine)
    write_text = im.write_text

    def written(*args, **kw):  # somebody takes our lock away meanwhile
        write_text(*args, **kw)
        os.rmdir(first + ".lock")
    im.write_text = written
    try:
        im.renew_entries(first, im.claude_entries_in)
        gone = ""
    except OSError as e:
        gone = str(e)
    finally:
        im.write_text = write_text
    check("a lock that is gone already at the end is no error", not gone and load(first) == with_i(mine).encode(), gone)
    fresh(codex=old + '\n[mcp_servers.currents.env]\nPYTHONPATH = "/theirs"\n',
          claude=json.dumps({"mcpServers": {"currents": {"command": sys.executable, "args": [client, "mcp"], "env": {"PYTHONPATH": "/theirs"}}}}))
    was = load(toml), load(first)
    rc, out = run()
    check("somebody's own variables for Python, which -I would shut out: left alone, with a line for each", (load(toml), load(first)) == was and out.count("\n") == 2, out)
    if os.name != "nt":
        target = os.path.join(home, "mine.toml")
        fresh()
        write(target, old)
        os.symlink(target, toml)
        rc, out = run()
        check("a link stays one", os.path.islink(toml) and load(target) == with_i(old).encode(), out)
        os.unlink(toml)
    if os.name == "nt" or os.getuid():
        fresh(codex=old)
        os.chmod(toml, stat.S_IREAD)
        rc, out = run()
        check("a read-only file is left alone", rc == 0 and load(toml) == old.encode() and "left as it is" in out and '"-I"' in out, out)
        os.chmod(toml, stat.S_IREAD | stat.S_IWRITE)
    if os.name != "nt":
        fresh(codex=old, claude=mine)
        os.chmod(toml, 0o600)
        os.chmod(first, 0o644)
        run()
        modes = [stat.S_IMODE(os.stat(f).st_mode) for f in (toml, first, toml + kept, first + kept)]
        check("the files keep their mode, and the copies are for their owner alone", modes == [0o600, 0o644, 0o600, 0o600], [oct(m) for m in modes])
    fresh(codex="x = 1\n")
    write(os.path.join(work, "other.toml"), old)
    other = os.path.join(home, "codex-2")
    os.makedirs(other)
    shutil.copy(os.path.join(work, "other.toml"), os.path.join(other, "config.toml"))
    rc, out = run(CODEX_HOME=other)
    check("CODEX_HOME: that folder's file too", load(os.path.join(other, "config.toml")) == with_i(old).encode(), out)


if __name__ == "__main__":
    main()
