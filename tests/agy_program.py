#!/usr/bin/env python3
"""What agy gets when new mail is pushed into a conversation, with real programs and real locks: a stand-in for agy notes its
arguments and its stdin, first as a program of its own, then on Windows as npm puts one there (agy.cmd, codex.cmd); and the
presence lock, held by another process in each way that this system has. No node needed.

  python3 tests/agy_program.py --currents clients/currents.py [--workdir DIR]
"""
import argparse
import base64
import contextlib
import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile

import alone  # noqa: F401  a home of the tests' own
import suite_end

WINDOWS = os.name == "nt"
CONVERSATION = "9f3d2477-6e92-44fd-b702-627847ae3d62"
STREAM = ["--output-format", "stream-json"]
# The same program twice. Its folder is in STAND_IN: it reads version, say and exit there, and writes stdin and args.
CSHARP = r"""using System;
using System.IO;
using System.Text;
static class StandIn {
    static int Main(string[] args) {
        string d = Environment.GetEnvironmentVariable("STAND_IN");
        if (args.Length == 1 && args[0] == "--version") {
            Console.WriteLine(File.ReadAllText(Path.Combine(d, "version")));
            return 0;
        }
        MemoryStream got = new MemoryStream();
        if (Array.IndexOf(args, "--input-format") >= 0) Console.OpenStandardInput().CopyTo(got);
        File.WriteAllBytes(Path.Combine(d, "stdin"), got.ToArray());
        StringBuilder all = new StringBuilder();
        foreach (string a in args) all.Append(Convert.ToBase64String(Encoding.UTF8.GetBytes(a))).Append('\n');
        File.WriteAllText(Path.Combine(d, "args"), all.ToString(), new UTF8Encoding(false));
        Console.Write(File.ReadAllText(Path.Combine(d, "say")));
        return int.Parse(File.ReadAllText(Path.Combine(d, "exit")));
    }
}
"""
PYTHON = r"""import base64, os, sys
d, args = os.environ["STAND_IN"], sys.argv[1:]
text = lambda name: open(os.path.join(d, name)).read()
if args == ["--version"]:
    print(text("version"))
    sys.exit(0)
with open(os.path.join(d, "stdin"), "wb") as f:
    f.write(sys.stdin.buffer.read() if "--input-format" in args else b"")
with open(os.path.join(d, "args"), "w") as f:
    f.write("".join(base64.b64encode(os.fsencode(a)).decode() + "\n" for a in args))
sys.stdout.write(text("say"))
sys.exit(int(text("exit")))
"""
# As npm's own: the program runs inside a block in brackets, with all arguments as they came.
SHIM = '@ECHO off\r\nSETLOCAL\r\nIF EXIST "%~dp0real\\stand-in.exe" (\r\n  "%~dp0real\\stand-in.exe" %*\r\n) ELSE (\r\n  EXIT /b 9\r\n)\r\n'
# Holds the file argv[1] in the way argv[2] until its stdin ends.
HOLD = r"""import os, sys
path, way = sys.argv[1:]
if way == "flock":
    import fcntl
    f = open(path)
    fcntl.flock(f, fcntl.LOCK_EX)
elif way == "locking":
    import msvcrt
    f = open(path, "r+b")
    msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
else:
    import _winapi, ctypes
    h = _winapi.CreateFile(path, 0xC0000000, 0 if way == "unshared" else 7, 0, 3, 0, 0)
    if way != "unshared":  # "only open", "LockFileEx" (exclusive, the whole file) and "LockFileEx shared" (its first byte)
        k, at = ctypes.WinDLL("kernel32", use_last_error=True), ctypes.create_string_buffer(64)
        k.LockFileEx.argtypes = [ctypes.c_void_p] + [ctypes.c_uint32] * 4 + [ctypes.c_void_p]
        size = (1, 0) if way == "LockFileEx shared" else (0xFFFFFFFF, 0xFFFFFFFF)
        if way != "only open" and not k.LockFileEx(h, 1 if way == "LockFileEx shared" else 3, 0, size[0], size[1], at):
            sys.exit("LockFileEx: error %d" % ctypes.get_last_error())
print("held", flush=True)
sys.stdin.read()
"""
failed = []


def check(what, right, seen=""):
    print("%s %s%s" % ("PASS" if right else "FAIL", what, "" if right else ": " + ascii(seen)[:1500]), flush=True)
    if not right:
        failed.append(what)


def write(path, text):
    with open(path, "w", encoding="utf-8", newline="") as f:
        f.write(text)


def stand_in(folder):
    # The program itself, as FOLDER/agy or FOLDER\agy.exe.
    os.makedirs(folder)
    if not WINDOWS:
        path = os.path.join(folder, "agy")
        write(path, "#!%s\n%s" % (sys.executable, PYTHON))
        os.chmod(path, 0o755)
        return path
    path, source = os.path.join(folder, "agy.exe"), os.path.join(folder, "agy.cs")
    write(source, CSHARP)
    subprocess.run([os.path.join(os.environ["SystemRoot"], "Microsoft.NET", "Framework64", "v4.0.30319", "csc.exe"), "/nologo", "/out:" + path, source],
                   check=True)
    os.unlink(source)
    return path


@contextlib.contextmanager
def held(path, way):
    p = subprocess.Popen([sys.executable, "-I", "-c", HOLD, path, way], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        said = p.stdout.readline().strip()
        assert said == b"held", "%s: the other process could not hold the file" % way
        yield
    finally:
        p.stdin.close()
        p.wait(30)
        p.stdout.close()


class Pushes:
    def __init__(self, im, work):
        self.im, self.notes, self.text = im, os.path.join(work, "notes"), None
        os.mkdir(self.notes)
        os.environ["STAND_IN"] = self.notes
        im.waiting_line = lambda *a: None

    def __call__(self, *letters, args=(), version="1.6.4", code=0, say=None, codex=None):
        # What a push of LETTERS gives, what the program got as arguments (None: it did not run) and on stdin, and our line.
        im, me = self.im, {"name": "t.alice"}
        good = [{"event": "init", "conversation_id": CONVERSATION}, {"event": "result", "result": {"conversation_id": CONVERSATION, "status": "SUCCESS"}}]
        for name, text in (("version", version), ("exit", str(code)), ("say", "".join(json.dumps(x) + "\n" for x in (good if say is None else say)))):
            write(os.path.join(self.notes, name), text)
        for name in ("args", "stdin"):
            if os.path.exists(os.path.join(self.notes, name)):
                os.unlink(os.path.join(self.notes, name))
        target = {"harness": "antigravity", "id": CONVERSATION, "args": list(args)}
        if codex:
            target = {"harness": "codex", "id": CONVERSATION, "args": [], "via": "queue", "codex": codex}
        msgs = [{"id": "aaaa111%d" % i, "seq": i + 1, "from": "t.bob", "sub": "agent:t.bob", "to": "t.alice", "thread": "work",
                 "kind": "message", "mode": "private", "text": text} for i, text in enumerate(letters)]
        wake, self.text = im.push_wake(me, msgs, target), im.notify_text(me, msgs, False)
        try:
            said = im.codex_queue(target, wake) if codex else im.antigravity_push(target, self.text, wake)
        except (im.Fail, OSError) as e:
            said = e
        got = given = None
        if os.path.exists(os.path.join(self.notes, "args")):
            with open(os.path.join(self.notes, "args"), encoding="ascii") as f:
                got = [base64.b64decode(line).decode("utf-8", "replace") for line in f]
            with open(os.path.join(self.notes, "stdin"), "rb") as f:
                given = f.read()
            print("     got %s, stdin %s" % (ascii(got)[:700], ascii(given)[:900]))
        return said, got, given, wake


def own_program(push, signs):
    begin = ["--conversation", CONVERSATION]
    said, got, given, _ = push(signs, "caf\u00e9 \u6f22 \U0001f600", args=["--model", 'a "b" (c)'])
    check("agy as a program of its own: the push is delivered", said is True, said)
    check("... its arguments are those given to attach and ours", got == begin + ["--model", 'a "b" (c)', "--input-format", "stream-json"] + STREAM, got)
    try:
        event = json.loads(given)
        text = event["message"]["content"]
    except (ValueError, KeyError, TypeError):
        event, text = given, ""
    check("... they come on its stdin, one JSON line, whole", given and given.endswith(b"\n") and given.count(b"\n") == 1 and event.get("event") == "user"
          and signs in text and "caf\u00e9 \u6f22 \U0001f600" in text and text == push.text, given)
    said, got, given, _ = push(*['"' * 7700] * 3)
    check("... also more quotation marks than a Windows command line holds", said is True and given and json.loads(given)["message"]["content"].count('"') > 23000, said)
    said = push("hello", code=3)[0]
    check("... its exit code counts", "agy exited 3" in str(said), said)
    said = push("hello", say=[])[0]
    check("... and so does a missing result", "it gave no result" in str(said), said)
    said, got, given, wake = push(signs, version="1.1.14")
    check("an older one gets our line and no letter", said is True and got == begin + ["-p", wake] + STREAM and given == b"", (said, got))


def as_npm(push, signs, folder, work):
    ran, batch = os.path.join(work, "ran"), lambda wake: wake.rpartition(" ")[2]
    fine = ["--model", "Gemini Neon (High)", "--effort=high", "--add-dir", r"C:\some folder\a; b, c", "--sandbox"]
    said, got, given, wake = push(signs, "second", args=fine)
    check("agy.cmd: the push is delivered", said is True, said)
    check("... with our line and the arguments given to attach, each as it was", got == ["--conversation", CONVERSATION] + fine + ["-p", wake] + STREAM, got)
    with open(push.im.batch_path("t.alice", batch(wake))) as f:
        check("... and the line names exactly these letters", json.load(f) == ["aaaa1110", "aaaa1111"])
    said = push("hello", code=7)[0]
    check("... its exit code comes through cmd.exe", "agy exited 7" in str(said), said)
    said = push("hello", say=[{"event": "init", "conversation_id": "another"}])[0]
    check("... and so do its events", "began another" in str(said), said)
    for word in ("a&echo x>" + ran, '" & echo x> "%s" & "' % ran, "%PATH%", "a^b", "a|b", "a)b", "a;b", "a,b", "a\u01c0b", "a\uff02b", "a\nb"):
        said, got, _, _ = push("hello", args=["--model", word])
        check("... the argument %s is refused" % ascii(word)[:20], isinstance(said, push.im.Fail) and got is None, (said, got))
    said, got, _, wake = push(signs, codex=os.path.join(folder, "codex.cmd"))
    check("codex.cmd: our line comes whole, and nothing else", said is True and got == ["queue", "--thread", CONVERSATION, "--message", wake], (said, got))
    check("nothing else was written meanwhile", not os.path.exists(ran))


def refused_at_attach(im):
    def no_name(name):
        raise im.Fail("as far as the name")
    im.load_identity = no_name
    for args in (["-p", "x"], ["--prompt=x"], ["-i", "x"], ["--"], ["--output-format", "text"], ["--conversation", "another"], ["--hub"]):
        try:
            im.cmd_notify_attach(argparse.Namespace(harness="antigravity", id=CONVERSATION, args=args, queue=False, codex=None, as_="t.nobody"))
            said = "taken"
        except im.Fail as e:
            said = str(e)
        check("notify attach refuses %s" % " ".join(args), said.startswith("leave out " + args[0]), said)


def presence(push, home):
    im, folder = push.im, os.path.join(home, ".gemini", "antigravity-cli", "presence")
    check("no presence folder: not open", im.agy_open(CONVERSATION) is False)
    os.makedirs(folder)
    lock = os.path.join(folder, CONVERSATION + ".lock")
    check("no lock file: not open", im.agy_open(CONVERSATION) is False)
    write(lock, "")
    check("a lock file that nobody holds: not open", im.agy_open(CONVERSATION) is False)
    for way in ("locking", "LockFileEx", "LockFileEx shared", "unshared") if WINDOWS else ("flock",):
        with held(lock, way):
            check("held by another process (%s): open" % way, im.agy_open(CONVERSATION) is True)
            said, got, _, _ = push("hello")
            check("... and agy isn't started", said is False and got is None, (said, got))
        check("... let go: not open", im.agy_open(CONVERSATION) is False)
    if WINDOWS:
        with held(lock, "only open"):
            check("another process has the file open without a lock: not open", im.agy_open(CONVERSATION) is False)
    if WINDOWS or os.geteuid():
        if WINDOWS:
            subprocess.run(["icacls", lock, "/deny", "*S-1-1-0:(RD)"], check=True, stdout=subprocess.DEVNULL)  # the contents only: with (R) icacls itself is shut out
        else:
            os.chmod(lock, 0)
        said, got, _, _ = push("hello")
        check("a lock file that may not be read is an error, not a conversation that is open", isinstance(said, PermissionError) and got is None, (said, got))
        if WINDOWS:
            subprocess.run(["icacls", lock, "/remove:d", "*S-1-1-0"], check=True, stdout=subprocess.DEVNULL)
        else:
            os.chmod(lock, stat.S_IRUSR | stat.S_IWUSR)
    check("the push goes on after that", push("hello")[0] is True)
    os.unlink(lock)  # on Windows only if every look at it has closed it
    check("the lock file can be deleted after all these looks", not os.path.exists(lock))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", help="not used: tests/run.py gives it to every suite")
    ap.add_argument("--workdir")
    ap.add_argument("--currents", required=True, type=os.path.abspath)
    a = ap.parse_args()
    if a.workdir:
        os.makedirs(a.workdir, exist_ok=True)
    work = os.path.realpath(a.workdir or tempfile.mkdtemp(prefix="agy-program-"))
    os.environ["CURRENTS_URL"] = "http://127.0.0.1:1"  # no node: nothing here may ask one
    spec = importlib.util.spec_from_file_location("im", a.currents)
    im = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(im)
    im.DIR = os.path.join(work, "currents")
    home, here, path = os.path.join(work, "home"), os.path.join(work, "repository"), os.environ.get("PATH", "")
    for folder in (home, here):
        os.mkdir(folder)
    os.environ.update(HOME=home, USERPROFILE=home)
    # In the current folder lies another agy, which would leave the file STRANGE.
    strange = os.path.join(work, "strange")
    write(os.path.join(here, "agy.cmd" if WINDOWS else "agy"), '@echo x> "%s"\r\n' % strange if WINDOWS else "#!/bin/sh\n: > '%s'\n" % strange)
    if not WINDOWS:
        os.chmod(os.path.join(here, "agy"), 0o755)
    os.chdir(here)
    signs = 'hi" & echo x> "%s" & echo %%PATH%% ^| more !a! \'; \u00e9\u00fc' % os.path.join(work, "ran")
    push = Pushes(im, work)
    program = stand_in(os.path.join(work, "own programs \u00e9"))
    os.environ["PATH"] = os.pathsep.join(["", os.path.dirname(program), path])
    own_program(push, signs)
    refused_at_attach(im)
    presence(push, home)
    if WINDOWS:
        folder = os.path.join(work, "npm folder \u00e9")
        os.makedirs(os.path.join(folder, "real"))
        shutil.copy(program, os.path.join(folder, "real", "stand-in.exe"))
        for name in ("agy.cmd", "codex.cmd"):
            write(os.path.join(folder, name), SHIM)
        os.environ["PATH"] = os.pathsep.join(["", folder, path])
        as_npm(push, signs, folder, work)
    check("the agy in the current folder was never started", not os.path.exists(strange))
    os.chdir(os.path.dirname(work))
    if not a.workdir and not failed:
        shutil.rmtree(work, ignore_errors=True)
    print("%d failed%s" % (len(failed), ": " + "; ".join(failed) if failed else ""))
    suite_end.reached()
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
