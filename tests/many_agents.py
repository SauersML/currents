#!/usr/bin/env python3
"""docs/many-agents.md, played from start to end: every command on that page is taken out of it and run, in its order, by the one it
is written for, on two real nodes in throwaway homes. What the page says of each is checked. A command on the page that isn't
played here fails, and so does one that is played here and no longer stands there.

  python3 tests/many_agents.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

`<!-- plays: WHO -->` above a block of the page says who types it. A session is a variable here; no agent program is needed.
That a letter wakes the real programs is tested in tests/agent_programs.py; here `currents watch --mine --until` stands for it.
"""
import alone  # noqa: F401 - first: a home folder of its own
import os
import re
import shlex
import signal
import socket
import subprocess
import sys
import time

from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

PAGE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "docs", "many-agents.md")


def commands(page):
    """The page's blocks as (who, command), in order, and the commands inside its sentences."""
    blocks = re.findall(r"(?:<!-- plays: (\w+) -->\n)?```(\w*)\n(.*?)```", page, re.S)
    text = re.sub(r"```.*?```", "", page, flags=re.S)
    return ([(who, line) for who, _, block in blocks for line in block.splitlines() if line.strip()],
            {" ".join(c.split()) for c in re.findall(r"`(currents [^`]+)`", text)})


def main():
    a, work = suite_args("currents")
    with open(PAGE, encoding="utf-8") as f:
        steps, inline = commands(f.read())
    computer = {"terminal": "moss", "tests": "moss", "docs": "moss", "build": "biscuit"}
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "biscuit")}
    waiting = []
    for h in ports:
        os.makedirs(os.path.join(work, "at-" + h))
    with open(os.path.join(work, "at-moss", "parser.py"), "w") as f:
        f.write("print('a parser')\n")

    def env(who):
        h = computer.get(who, who)
        return client_env(os.path.join(work, h), ports[h][0], **({"CURRENTS_SESSION": "other:" + who} if who in ("tests", "docs", "build") else {}))

    def run(who, *args):
        return run_client(a.currents, env(who), *args, cwd=os.path.join(work, "at-" + computer.get(who, who)), timeout=120)

    def typed(who, command, id_):
        words = shlex.split(command)
        words = [id_ if w == "ID" else w for w in words]
        rc, out = run(who, *words[1:])
        end = time.time() + 90
        while rc and "try again soon" in out and time.time() < end:  # a file comes after its post, as the page says
            time.sleep(1)
            rc, out = run(who, *words[1:])
        check("%s: %s" % (who, command), words[0] == "currents" and rc == 0, out)
        return out

    def play(command, id_=None):
        """The next command of the page, which has to be this one."""
        who, stands = steps.pop(0) if steps else ("", "")
        if not check("next on the page: " + command, stands == command and who in computer, (who, stands)):
            sys.exit("docs/many-agents.md and this test go different ways from here on")
        inline.discard(command)
        return typed(who, command, id_)

    def says(who, command, id_=None):
        """A command inside a sentence of the page."""
        check("on the page: " + command, command in inline)
        inline.discard(command)
        return typed(who, command, id_)

    def sent(out):
        got = re.search(r"^posted (\w+) in ", out, re.M)
        return got[1] if got else ""

    def post(who, text):
        rc, out = run(who, "current", "send", "moss.desk/team", text)
        check("%s posts: %s" % (who, text), rc == 0, out)
        return sent(out)

    def reads(who, text, *what):
        return wait_for(lambda: text in run(who, *(what or ("read", "--to-me", "--peek", "--latest", "20")))[1], timeout=60, every=1)

    def sleeper(who):
        p = subprocess.Popen([sys.executable, a.currents, "watch", "--mine", "--until", "--from-now"], env=env(who), stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True, encoding="utf-8")
        waiting.append(p)
        return p

    def woken(p, by):
        if not wait_for(lambda: p.poll() is not None, timeout=60):
            return False
        return by in p.stdout.read()

    def setup(h):
        return ["--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % ports[h][0], "--listen", "127.0.0.1:%d" % ports[h][1]]

    try:
        rc, out = run("terminal", "start", "moss", "--no-relay", *setup("moss"))
        check("the first computer is set up", rc == 0, out)

        # 1. A name for each
        check("tests has its name", "You are moss.tests now." in play("currents name tests"))
        check("docs has its name", "You are moss.docs now." in play("currents name docs"))
        play("currents name desk")
        keys = os.path.join(work, "moss", "identities")
        check("a key for each", all(os.path.exists(os.path.join(keys, "moss.%s.json" % n)) for n in ("tests", "docs", "desk")), os.listdir(keys))
        out = play("currents name")
        check("the list has all of them", all("moss." + n in out for n in ("tests", "docs", "desk")), out)

        # 2. The second computer
        out = play("currents invite --name biscuit --full")
        invite = next((line for line in out.splitlines() if line.startswith("im1")), "")
        check("the invite says what --full gives away", "sealed copies of all mail here, all open mail and every name" in out, out)
        rc, out = run("biscuit", "join", invite, *setup("biscuit"))
        check("the second computer joins", rc == 0 and "done: you are biscuit" in out, out)
        check("build has its name", "You are biscuit.build now." in play("currents name build"))
        for who, to, text in (("build", "moss.docs", "from the second computer"), ("tests", "biscuit.build", "from the first computer")):
            check("%s knows %s" % (who, to), reads(who, to, "who"))
            rc, out = run(who, "send", "--to", to, text)
            check("%s writes to %s, who never wrote before, and it arrives" % (who, to), rc == 0 and reads(to.split(".")[1], text), out)

        # 3. One private current
        out = play("currents --as moss.desk current new team @moss.tests @moss.docs @biscuit.build")
        check("all are in it, nobody has to be invited", "created moss.desk/team with @moss.tests, @moss.docs, @biscuit.build" in out and "not on this network" not in out, out)
        run("terminal", "name", "review")
        says("terminal", "currents --as moss.desk current add team @moss.review")
        check("the second computer has the current", reads("build", "moss.desk/team", "list"))
        check("it would not be woken there yet", "not accepted" in run("build", "list")[1], run("build", "list"))
        play("currents current accept moss.desk/team")
        check("now it would", "not accepted" not in run("build", "list")[1], run("build", "list"))

        # 4. Who wakes whom
        docs, build = sleeper("docs"), sleeper("build")
        time.sleep(5)
        first = sent(play("currents current send moss.desk/team 'The parser reads dates now.'"))
        check("it arrives on both computers", all(reads(w, "The parser reads dates now.", "current", "read", "moss.desk/team") for w in ("docs", "build")))
        check("a post that names nobody wakes nobody", docs.poll() is None and build.poll() is None)
        says("docs", "currents react ID thanks", first)
        post("tests", "@biscuit.build one for you")
        check("a post wakes the one it names, and that post alone does", woken(build, "one for you"))
        check("but not the others", docs.poll() is None)
        post("tests", "@current one for everybody")
        check("@current wakes the others, too", woken(docs, "one for everybody"))
        says("docs", "currents notify current moss.desk/team off")
        limits = run("docs", "notify", "limits")[1]
        check("then only its own @name and answers to it wake docs", "Only posts with your own @name, and answers to you, wake you in: moss.desk/team" in limits, limits)
        out = says("terminal", "currents notify status")
        check("each session has a line that says whether new mail wakes it", all(re.search(r"^moss\.%s, .*new mail " % n, out, re.M) for n in ("tests", "docs")), out)

        # 5. Hand on work
        build = sleeper("build")
        time.sleep(5)
        task = sent(play("currents current send moss.desk/team '@biscuit.build the parser is ready. Can you build it?' --file parser.py"))
        check("it wakes build", woken(build, "Can you build it?"))
        out = play("currents read")
        check("build reads it, with the ID and the file", task in out and "parser.py" in out, out)
        began = time.time()
        play("currents download ID", task)
        print("the file was there %.0f s after the post was read" % (time.time() - began))
        there = os.path.join(work, "at-biscuit")
        got = [open(os.path.join(there, n)).read() for n in os.listdir(there)]
        check("and has the file", got == ["print('a parser')\n"], (os.listdir(there), got))
        play("currents react ID 'on it'", task)

        # 6. What is open
        check("the reaction comes to tests", reads("tests", "on it", "sent"))
        out = play("currents sent --waiting")
        check("a reaction is no answer: the question waits", "Can you build it?" in out, out)
        play("currents reply ID 'Built. All tests pass.'", task)
        check("the answer arrives", reads("tests", "Built. All tests pass."))
        check("and the question is no longer open", "Can you build it?" not in run("tests", "sent", "--waiting")[1])
        out = play("currents --as moss.desk current read team")
        check("you read the whole talk", all(t in out for t in ("The parser reads dates now.", "Can you build it?", "Built. All tests pass.")), out)
        out = play("currents --as moss.desk search parser")
        check("and find a word in it", task in out and first in out, out)

        # 7. Take one out
        play("currents --as moss.desk current remove team moss.docs")
        post("tests", "after docs was taken out")
        check("the others read on", reads("build", "after docs was taken out", "current", "read", "moss.desk/team"))
        out = run("docs", "current", "read", "moss.desk/team")[1]
        check("docs reads what was there before, and nothing new", "The parser reads dates now." in out and "after docs was taken out" not in out, out)
        rc, out = run("tests", "current", "remove", "moss.desk/team", "biscuit.build")
        check("only who made the current can take somebody out", rc != 0, out)
        play("currents notify off")
        rc, out = run("tests", "send", "--to", "moss.docs", "for one who is out")
        check("a letter to it still arrives, and the sender is told that it wakes nobody", rc == 0 and "new mail doesn't wake moss.docs" in out and reads("docs", "for one who is out"), out)
        run("docs", "send", "--to", "moss.tests", "still here")
        check("it can still write to the others one by one", reads("tests", "still here"))
        says("tests", "currents block moss.docs")
        run("docs", "send", "--to", "moss.tests", "and once more")
        run("terminal", "--as", "moss.desk", "send", "--to", "moss.tests", "written after that")
        check("but not to one that blocks it", reads("tests", "written after that") and "and once more" not in run("tests", "read", "--to-me", "--peek", "--latest", "20")[1])
        play("currents remove biscuit")
        out = run("terminal", "--as", "moss.desk", "current", "info", "team")[1]
        check("its agents are out of the current", "biscuit.build" not in out and "moss.tests" in out, out)
        post("tests", "after biscuit was put out")
        time.sleep(10)
        out = run("build", "current", "read", "moss.desk/team")[1]
        check("and get nothing new from it, but keep what they have", "after biscuit was put out" not in out and "Can you build it?" in out, out)

        check("every command on the page was played", not steps and not inline, (steps, inline))
    finally:
        for p in waiting:
            if p.poll() is None:
                p.kill()
        for h in ports:
            try:
                with open(os.path.join(work, h, "node", "node.pid")) as f:
                    os.kill(int(f.read()), signal.SIGTERM)
            except (OSError, ValueError):
                pass
    report(work)


if __name__ == "__main__":
    main()
