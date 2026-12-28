#!/usr/bin/env python3
"""A scoped invitation and a conversation with no direct addresses and no working relay."""
import base64
import json
import os
from pathlib import Path
import re
import signal
import socket

from two_nodes import check, client_env, free_port, owner_only, report, run_client, suite_args, wait_for


def main():
    a, work = suite_args("currents")
    root = Path(work)
    folder = root / "shared"
    folder.mkdir()
    ports = {h: free_port() for h in ("moss", "fern")}

    def cli(h, *args, shared=False, fail=False, url=None, other=None):
        env = client_env(str(root / h), ports[h], CURRENTS_EPHEMERAL="1" if h == "fern" else "0",
                         PATH=os.path.dirname(a.bin) + os.pathsep + os.environ["PATH"])
        for key in ("CODEX_THREAD_ID", "CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "CURRENTS_EXCHANGE_DIR", "CURRENTS_EXCHANGE_WITH"):
            env.pop(key, None)
        if shared:
            env.update(CURRENTS_EXCHANGE_DIR=str(folder), CURRENTS_EXCHANGE_WITH="moss" if h == "fern" else "fern")
        if url:
            env["CURRENTS_URL"] = url
        if other:
            env["CURRENTS_EXCHANGE_WITH"] = other
        rc, out = run_client(a.currents, env, *map(str, args), timeout=100)
        if bool(rc) != fail:
            raise AssertionError((h, args[0], rc, out[-800:]))
        return out

    def setup(h, *args):
        return cli(h, *args, "--bin", a.bin, "--api", "127.0.0.1:%d" % ports[h], "--no-notify")

    def pid(h):
        return int((root / h / "node" / "node.pid").read_text())

    def stop(h):
        try:
            os.kill(pid(h), signal.SIGTERM)
        except OSError:
            pass

    try:
        setup("moss", "start", "moss", "--relay", "http://127.0.0.1:%d" % free_port())
        invite = cli("moss", "invite", "--name", "fern").splitlines()[0]
        answer = setup("fern", "join", invite, "--wait", "2")
        reply = answer.splitlines()[0]
        key = root / "fern" / "outbox" / "join-mail-fern+moss.currents"
        check("join provides a reply and a private file with public keys", reply.startswith("imr1") and owner_only(key))
        check("a file cannot admit a node", all(
            x in cli("moss", "exchange", "fern", key, fail=True) for x in ("no other computer has the name fern here", "currents accept --file")))
        check("trust alone did not exchange keys", "agent:moss" not in cli("fern", "who"))
        missing = cli("fern", "send", "--to", "moss", "not sent", fail=True)
        check("missing key offers a file without claiming delivery", "nothing was sent" in missing
              and "mail-fern+moss.currents" in missing, missing)
        broken = root / "broken"
        text = key.read_text().splitlines()[1]
        broken.write_text(text[:20] + ("A" if text[20] != "A" else "B") + text[21:])
        cli("moss", "accept", "--file", key)
        check("the sender now knows the recipient", "agent:fern" in cli("moss", "who"))
        check("changed file refused", "changed" in cli("moss", "exchange", "fern", broken, fail=True))
        cli("moss", "accept", reply)  # Same answer by the old route is idempotent.
        sent = cli("moss", "send", "--to", "fern", "first private letter")
        check("file ready is distinct from delivery", "delivery unconfirmed" in sent and "mail-moss+fern.currents" in sent)
        cli("moss", "send", "--to", "moss", "--thread", "aside", "my own note")
        letter = root / "moss" / "outbox" / "mail-moss+fern.currents"
        data = base64.urlsafe_b64decode(letter.read_bytes().split(b".")[1] + b"===")
        packet = json.loads(data)
        check("only their sealed letter, no plaintext", len(packet["letters"]) == 1 and b"first private letter" not in data
              and b"my own note" not in data and packet["letters"][0]["v"] == 2)
        envelope = packet["letters"][0]["id"]
        out = cli("moss", "--as", "moss", "exchange", "fern", "--include", envelope)
        check("retry verifies the stored letter without sending again", "delivery unconfirmed" in out
              and "1 sealed letter in" in out, out)
        check("wrong direction refused", "wrong peer" in cli("moss", "exchange", "fern", letter, fail=True))
        check("one new letter", "1 new" in cli("fern", "exchange", "moss", letter))
        marked = root / "marked"
        marked.write_bytes(b"\xef\xbb\xbf" + letter.read_bytes())
        check("a mark that an editor puts in front does no harm", "0 new" in cli("fern", "exchange", "moss", marked))
        marked.write_bytes(b"\xff\xfe" + letter.read_bytes())
        out = cli("fern", "exchange", "moss", marked, fail=True)
        check("a file with other bytes is refused in words", "is no mail file of Currents" in out and "Traceback" not in out, out)
        out = cli("fern", "exchange", "moss", letter, url="http://localhost:%d" % ports["fern"])
        check("localhost is this computer, too", "0 new" in out, out)
        check("replay harmless", "0 new" in cli("fern", "exchange", "moss", letter))
        old = pid("fern")
        stop("fern")

        def stopped():
            with socket.socket() as sock:
                return sock.connect_ex(("127.0.0.1", ports["fern"])) != 0
        check("the hosted node stopped between turns", wait_for(stopped, timeout=10, every=0.2)[0])
        read = cli("fern", "read", "--to-me")
        check("read brings it back with the same mail", old != pid("fern") and read.count("first private letter") == 1, read[-600:])
        mid = re.search(r"(?m)^([a-z2-7]+) .*from moss ", read)
        if not mid:
            raise AssertionError(read[-600:])
        cli("fern", "reply", mid[1], "a reply from another turn")
        back = root / "fern" / "outbox" / "mail-fern+moss.currents"
        cli("moss", "exchange", "fern", back)
        check("the answer arrives without a shared folder", "a reply from another turn" in cli("moss", "read", "--to-me"))
        check("a regular mail file cannot grant membership", "no invite reply" in cli("moss", "accept", "--file", back, fail=True))
        folder.rmdir()
        out = cli("fern", "reply", mid[1], "unsent reply", shared=True, fail=True)
        check("a missing folder stops an answer to its peer", "nothing was sent" in out and "no shared mail directory" in out, out)
        out = cli("fern", "send", "--to", "moss", "unsent letter", shared=True, fail=True)
        check("send says it stopped before posting", "nothing was sent" in out and "no shared mail directory" in out, out)
        out = cli("moss", "send", "--to", "moss", "--thread", "aside", "still local", shared=True)
        own = re.search(r"^sent ([a-z2-7]+) ", out)
        check("other mail still goes through", own and not folder.exists(), out)
        if own:
            answer = cli("moss", "reply", own[1], "also local", shared=True)
            out = cli("moss", "get", answer.split()[1], shared=True)
            check("other replies still work and reads explain the outage", "also local" in out and "file exchange failed" in out, out[-600:])
        folder.mkdir()
        cli("fern", "send", "--to", "moss", "via shared folder", shared=True)
        check("shared directory brings a letter back", "via shared folder" in cli("moss", "read", "--to-me", shared=True))
        cli("moss", "send", "--to", "fern", "--thread", "second", "another letter", shared=True)
        check("automatic exchange both ways", "another letter" in cli("fern", "read", "--to-me", shared=True))
        theirs, ours = folder / "mail-moss+fern.currents", folder / "mail-fern+moss.currents"
        good = theirs.read_text()
        for what, bad in (("half of it", good[:len(good) // 2]), ("something else", "no mail file"), ("nothing", "")):
            theirs.write_text(bad)
            ours.unlink()
            out = cli("fern", "read", "--to-me", shared=True)
            check("a spoilt file in the shared folder doesn't stop read (%s)" % what,
                  "another letter" in out and "the file from moss in the shared folder can't be used" in out and "Traceback" not in out, out[-800:])
            check("and ours is written all the same (%s)" % what, ours.exists() and ours.read_text().startswith("cm1."))
        out = cli("fern", "send", "--to", "moss", "sent beside a spoilt file", shared=True)
        check("only one warning about the incoming file per send", out.count("can't be used") == 1, out)
        before = ours.read_bytes()
        out = cli("fern", "exchange", "moss", "--folder", folder, "--include", envelope, fail=True)
        check("a letter in the other direction cannot satisfy a retry", "does not include" in out
              and "Pass that file" not in out and ours.read_bytes() == before, out)
        (folder / "mail-juniper+fern.currents").write_text(good)
        out = cli("fern", "read", "--to-me", shared=True, other="juniper")
        check("where the file isn't at fault, the true reason is said and nobody is asked for a new one",
              "no other computer has the name juniper here" in out and "can't be used" not in out and "another letter" in out, out[-800:])
        check("nor does it stop send", "sent beside a spoilt file" in cli("moss", "read", "--to-me", shared=True))
    finally:
        for h in ports:
            stop(h)
    report(work)


if __name__ == "__main__":
    main()
