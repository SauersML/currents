#!/usr/bin/env python3
"""The client's identity commands (docs/identity-rotation.md), on three nodes, with a standby host (its own
CURRENTS_DIR, no node) holding alice's rotation keys.

- The standby makes a rotation key (identity next) and alice at a incepts against its commitment; the witnesses
  proposed by default are the other nodes trusted in full, b and c. A guest is no witness.
- Rotation, standby flow: a builds the rotation (K, P) with the revealed key the standby names; the standby adds R
  (sign-rotation) and refuses a second, different rotation at the same sn; a submits it, b and c receipt it, and
  alice's client moves to the new key. Mail she then sends reaches bob at b, also once a's owner has revoked the old key.
- Offline-file flow: the rotation key file at hand (--rotation-key), the following one written to --next-out.
- A kill ends the key at once; a --compromised rotation brings her back.
- The spent rotation key signs a second rotation: her key signs nothing, and her next rotation settles it.
- Recovery: the witnesses' operators vouch (identity vouch); a node that is no witness refuses; it is pending 72 h, and
  asked for again it is not made anew. Nor is it, where the identity file was lost, before every witness has said that it
  vouched for none: one may have, with its word still on its way.
- Refusals: a rotation key file in the identities folder; a node behind the identity's log (rollback).

  python3 tests/identity.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]
"""
import json
import os
import re
import socket
import subprocess
import sys
import time

from two_nodes import Network, check, client_env, free_port, report, req, run, suite_args, wait_for, write_private_json


def main():
    a, work = suite_args("currents")
    hosts = {"a": "alice", "b": "bob", "c": "carol"}
    net = Network(a.bin, work, {h: [name] + ["erin", "hugo"] * (h == "c") for h, name in hosts.items()}, 2, a.currents)
    for h in hosts:
        # The client finds its node's config where join puts it (for the default witnesses and refused folders).
        os.makedirs(os.path.join(net.dir(h), "node"))
        with open(os.path.join(net.dir(h), "node", "config.json"), "w") as f:
            json.dump(net.nodes[h].cfg, f)
    path_env = os.path.dirname(a.bin) + os.pathsep + os.environ["PATH"]

    def cl(h, *args):
        # h: a host's agent client, or "standby" (no node of its own). Returns its exit code, stdout and stderr.
        env = client_env(net.dir(h), net.api[h] if h in net.api else free_port(), PATH=path_env)
        p = subprocess.run([sys.executable, a.currents, *args], env=env, capture_output=True, text=True, timeout=120, cwd=work)
        return p.returncode, p.stdout.strip(), p.stderr.strip()

    def state(h):
        code, body = req("GET", net.api[h], "/api/kel?name=alice")
        return body if code == 200 else None

    ident_path = net.ident("a", "alice")

    def ident():
        with open(ident_path) as f:
            return json.load(f)

    def hint(err):
        # identity next's line naming the key to reveal now
        line = [l for l in err.splitlines() if "--reveal" in l][-1]
        return line.split("--reveal=")[1].split()[0]

    offhost = os.path.join(work, "offhost")
    try:
        net.start()
        for h in hosts:
            check("%s is certified at %s" % (hosts[h], h), cl(h, "whoami")[0] == 0)

        rc, out, err = cl("a", "identity", "incept", "--next-out", os.path.join(work, "client-a", "identities", "n.json"))
        check("a rotation key in the identities folder is refused", rc != 0 and "must not go in" in err, err[-200:])
        check("and nothing was sent", state("a") is None)

        # A computer let in with an invite: it is told nothing of key events, so as a witness it would hold up every rotation.
        guest = run(a.bin, "keygen", os.path.join(work, "keys", "guest.seed"))

        def with_guest(body):
            body["nodes"].append({"name": "g", "key": guest, "addrs": ["127.0.0.1:%d" % free_port(socket.SOCK_DGRAM)], "names": ["dan"]})
            body["scoped"] = [{"key": guest}]
        net.trust("a", hosts, seq=2, change=with_guest)

        def reached():
            nodes = req("GET", net.api["a"], "/api/readers", token=net.token("a"))[1]["nodes"]
            return {net.pub["b"], net.pub["c"]} <= {n["key"] for n in nodes if n["witness"]}
        check("alice's node has heard from b and c", wait_for(reached, timeout=30)[0])
        rc, out, err = cl("a", "identity", "incept", "--no-rotation-key", "--witness", net.pub["b"], "--witness", guest)
        check("a guest is refused as a witness", rc != 0 and "is a guest here" in err, out + err)
        check("and no log is begun with it", state("a") is None)

        rc, c1, err = cl("standby", "identity", "next", "--for", "alice")
        check("the standby makes a rotation key and prints only its commitment", rc == 0 and len(c1) == 43, c1 + err)
        rc, out, err = cl("a", "identity", "incept", "--next=" + c1)
        s = state("a")
        check("alice incepts against the standby's commitment", rc == 0 and s and s["sn"] == 0, out + err)
        check("she is told what two witnesses mean", "only two witnesses" in out and "--witness KEY" in out, out)
        check("the default witnesses are the other nodes trusted in full",
              s and sorted(s["witnesses"]) == sorted([net.pub["b"], net.pub["c"]]) and s["tr"] == 2 and s["tv"] == 2, s and s["witnesses"])
        entry = ident().get("kel", {}).get(net.id, {})
        check("the identity records its log under the network", entry.get("aid") == s["aid"] and entry.get("sn") == 0, entry)
        check("no rotation key on alice's host", not os.path.isdir(os.path.join(work, "client-a", "next")))
        ok, _ = wait_for(lambda: state("b") and state("c"), timeout=30)
        check("b and c hold alice's log", ok)

        # A stray rotation key in the identities folder: not an identity for the client, refused by the node.
        stray = os.path.join(work, "client-a", "identities", "stray.json")
        write_private_json(stray, {"role": "next", "name": "alice", "seed": "00" * 32})
        rc, out, err = cl("a", "whoami")
        check("a stray rotation key file is not taken for an identity", rc == 0, err[-200:])

        def refused():
            with open(os.path.join(work, "a.log"), errors="replace") as f:
                return "holds a rotation key" in f.read()
        check("the node refuses to hold it", wait_for(refused, timeout=20)[0])
        os.unlink(stray)

        rc, out, err = cl("b", "send", "--to", "alice", "before the rotation")

        def alice_reads(text):
            rc, out, _ = cl("a", "read", "--json", "--latest", "20")
            return rc == 0 and any(m.get("text") == text for m in json.loads(out))
        check("bob's mail reaches alice", wait_for(lambda: alice_reads("before the rotation"), timeout=40, every=0.5)[0])

        # Standby flow.
        old_id = ident()["id"]
        rc, c2, err = cl("standby", "identity", "next", "--for", "alice")
        reveal = hint(err)
        unsigned = os.path.join(work, "rot1.event")
        rc, out, err = cl("a", "identity", "rotate", "--reveal=" + reveal, "--next=" + c2, "--out", unsigned)
        check("alice builds the rotation for the standby", rc == 0 and os.path.exists(unsigned), out + err)
        check("and is told again of the two witnesses", "only two witnesses" in out, out)
        check("and is told that the old key still counts for a while, and how to end it", "still counts" in out
              and "currents-node revoke CONFIG alice" in out, out)
        rc, signed, err = cl("standby", "identity", "sign-rotation", unsigned)
        check("the standby adds the rotation key's signature", rc == 0 and len(signed) > 100, err[-300:])
        rc, again, err = cl("standby", "identity", "sign-rotation", unsigned)
        check("asked again for the same event, it answers the same", rc == 0 and again == signed, err[-200:])
        other = json.loads(subprocess.run([a.bin, "kel"], input=json.dumps({
            "op": "rotate", "head": state("a")["head"], "seed": os.urandom(32).hex(), "reveal": reveal, "next": c2,
            "witnesses": [net.pub["b"], net.pub["c"]]}), capture_output=True, text=True, check=True).stdout)["event"]
        rc, out, err = cl("standby", "identity", "sign-rotation", other)
        check("a second, different rotation at the same sn is refused", rc != 0 and "freeze" in err, err[-200:])
        rc, out, err = cl("a", "identity", "submit", signed, "--wait", "0")
        check("alice submits it", rc == 0, out + err)
        ok, _ = wait_for(lambda: state("a")["sn"] == 1, timeout=60)
        check("it stands with b's and c's receipts", ok and (ident()["id"] == old_id) == ("rotation sent" in out), out)

        def node_row(h="a", *who):
            rc, out, err = cl(h, *who, "check", "--json")
            return next(((c["state"], c["code"], c["says"]) for c in json.loads(out)["checks"] if c["what"] == "node"), None)
        before, row = open(ident_path).read(), node_row()
        check("check doesn't call a new key a wrong one", row[:2] in (("note", None), ("good", None)), row)
        check("and changes nothing", open(ident_path).read() == before)
        check("the next command takes the new key", cl("a", "whoami")[0] == 0 and node_row()[0] == "good", node_row())
        i = ident()
        check("the identity holds the new key and keeps the old one for opening",
              i["id"] != old_id and i["previous"][0]["id"] == old_id and "pending" not in i
              and i["kel"][net.id]["sn"] == 1)
        ok, _ = wait_for(lambda: all((state(h) or {}).get("signing") == i["id"] for h in hosts), timeout=30)
        check("every node follows the rotation", ok)
        check("alice still reads mail sealed to her old key", alice_reads("before the rotation"))
        rc, out, err = cl("a", "send", "--to", "bob", "rotated hello")
        check("alice writes with the new key", rc == 0, err[-200:])

        def bob_got():
            rc, out, _ = cl("b", "read", "--json", "--latest", "10")
            return rc == 0 and any(m.get("text") == "rotated hello" for m in json.loads(out))
        ok, took = wait_for(bob_got, timeout=40, every=0.5)
        check("bob reads it at b", ok, "%.1fs" % took)

        # The owner of a's node ends the old key now, before its window is over; alice goes on with the new one.
        p = subprocess.run([a.bin, "revoke", os.path.join(net.dir("a"), "node", "config.json"), "alice"], capture_output=True, text=True)
        check("currents-node revoke ends the old key and names the one she goes on with", p.returncode == 0
              and "revoked alice " + old_id in p.stdout and "alice goes on with " + i["id"] in p.stdout, p.stdout + p.stderr)
        rc, out, err = cl("a", "send", "--to", "bob", "after the revocation")
        check("alice still writes", rc == 0, err[-200:])
        check("and bob reads it", wait_for(lambda: "after the revocation" in cl("b", "read", "--json", "--latest", "10")[1],
                                           timeout=40, every=0.5)[0])

        # hugo has a log, and the owner of c's node ends his only key: no command puts that right, so check goes on calling it wrong.
        hugo = lambda *args: cl("c", "--as", "hugo", *args)  # noqa: E731
        check("hugo is certified at c", hugo("whoami")[0] == 0)
        rc, out, err = hugo("identity", "incept", "--next-out", os.path.join(offhost, "hugo0.json"))
        check("hugo begins a log, and check finds nothing wrong", rc == 0 and node_row("c", "--as", "hugo")[0] == "good", out + err)
        p = subprocess.run([a.bin, "revoke", os.path.join(net.dir("c"), "node", "config.json"), "hugo"], capture_output=True, text=True)
        check("his key is ended", p.returncode == 0 and "revoked hugo" in p.stdout, p.stdout + p.stderr)
        for when in ("at once", "after a command that was refused"):
            row = node_row("c", "--as", "hugo")
            check("check says that the node doesn't take his key, " + when, row[:2] == ("wrong", "N7"), row)
            rc, out, err = hugo("whoami")
            check("and it doesn't", rc != 0 and "revoked" in err, out + err)

        # Offline-file flow: the standby's key file is brought to alice's host for this one rotation.
        keyfile = [os.path.join(work, "client-standby", "next", f) for f in os.listdir(os.path.join(work, "client-standby", "next"))]
        keyfile = [p for p in keyfile if json.load(open(p)).get("seed")]
        check("one unspent rotation key on the standby", len(keyfile) == 1)
        next3 = os.path.join(offhost, "alice-next-3.json")
        rc, out, err = cl("a", "identity", "rotate", "--rotation-key", keyfile[0], "--next-out", next3, "--wait", "60")
        check("a rotation with the key file at hand", rc == 0 and "rotated to" in out and "looked up" not in err, out + err)
        check("the used key file is spent (no seed left)", not json.load(open(keyfile[0])).get("seed"))
        rc, out, err = cl("a", "identity", "show")
        check("identity show prints the log", rc == 0 and "sn 2" in out and "live" in out and "looked up" not in err, out + err)

        # Post-quantum: a rotation to a hybrid key (Ed25519 + ML-DSA-65). Tokens, certify proofs and mail then carry
        # both halves (the client signs through currents-node), and every node verifies both.
        next3h = os.path.join(offhost, "alice-next-3h.json")
        rc, out, err = cl("a", "identity", "rotate", "--hybrid", "--rotation-key", next3, "--next-out", next3h, "--wait", "60")
        check("alice rotates to a hybrid key", rc == 0 and "rotated to" in out and ident().get("suite") == "hyb65", out + err)
        next3 = next3h
        check("the log's key is hybrid on every node", wait_for(lambda: all((state(h) or {}).get("signing", "").startswith("hyb65:")
                                                                         for h in hosts), timeout=30)[0])
        rc, out, err = cl("a", "whoami")
        check("alice signs in with a v4h token", rc == 0, err[-300:])
        rc, out, err = cl("a", "send", "--to", "bob", "hybrid hello")
        check("alice writes with both halves", rc == 0, err[-200:])

        def bob_reads(text):
            rc, out, _ = cl("b", "read", "--json", "--latest", "20")
            return rc == 0 and any(m.get("text") == text for m in json.loads(out))
        check("bob reads it at b (the hybrid signature verified there)", wait_for(lambda: bob_reads("hybrid hello"), timeout=40, every=0.5)[0])
        i = ident()
        i["suite"] = "ed25519"
        write_private_json(ident_path, i)
        rc, out, err = cl("a", "whoami")
        check("a classical token by the hybrid key is refused", rc != 0, err[-200:])
        i["suite"] = "hyb65"
        write_private_json(ident_path, i)

        # A rolled-back node (or another node's URL) is caught.
        i = ident()
        i["kel"][net.id]["sn"] = 7
        write_private_json(ident_path, i)
        rc, out, err = cl("a", "identity", "show")
        check("a node behind the identity's log is refused", rc != 0 and "rolled back" in err, err[-200:])
        i["kel"][net.id]["sn"] = 3
        write_private_json(ident_path, i)

        rc, out, err = cl("a", "identity", "kill")
        check("alice kills her current key", rc == 0 and "killed" in out, out + err)
        rc, out, err = cl("a", "whoami")
        check("the killed key no longer signs in, and the client says why", rc != 0 and "its key was killed" in err, err[-300:])
        ok, _ = wait_for(lambda: (state("b") or {}).get("signing", "x") is None, timeout=30)
        check("b has the kill", ok)
        with open(next3) as f:
            copied = json.load(f)["seed"]  # what someone has who copied this rotation key before it was spent
        before_it = state("a")["head"]
        rc, out, err = cl("a", "identity", "rotate", "--rotation-key", next3, "--next-out", os.path.join(offhost, "n4.json"),
                          "--compromised", "--wait", "60")
        check("a compromised rotation brings alice back", rc == 0 and "rotated to" in out and "still counts" not in out, out + err)
        check("alice signs in again with the newest key", cl("a", "whoami")[0] == 0)

        # The spent key signs a second rotation: the log is frozen. Alice's has the witnesses' receipts, so her next
        # rotation settles it, and the other branch cannot go on.
        def tool(**request):
            return json.loads(subprocess.run([a.bin, "kel"], input=json.dumps(request), capture_output=True, text=True, check=True).stdout)

        def other_branch(what, head, rotation_seed, taken):
            # A rotation after HEAD, sent to b: the event, its key and the seed that signs the next one.
            seed, following = os.urandom(32).hex(), os.urandom(32).hex()
            event = tool(op="rotate", head=head, seed=seed, suite="hyb65", reveal=tool(op="key", seed=rotation_seed)["key"],
                         next=tool(op="key", seed=following)["commitment"], witnesses=[net.pub["b"], net.pub["c"]])["event"]
            event = tool(op="sign-rotation", event=event, seed=rotation_seed)["event"]
            code, body = req("POST", net.api["b"], "/api/kel", body={"objects": [event]})
            check(what, code == 200 and (body["results"] == ["new"]) == taken, body)
            return event, tool(op="key", seed=seed, suite="hyb65")["id"], following
        ok, _ = wait_for(lambda: all((state(h) or {}).get("signing_id") == ident()["id"] for h in hosts), timeout=30)
        check("every node follows that rotation", ok)
        fork, other1, following = other_branch("b takes a second rotation by the spent key", before_it, copied, True)
        ok, _ = wait_for(lambda: all((state(h) or {}).get("status") == "frozen" for h in hosts), timeout=30)
        check("a second rotation by the spent key freezes the log everywhere", ok)
        rc, out, err = cl("a", "whoami")
        check("alice's key signs nothing now, and the client says why", rc != 0 and "it is frozen" in err, out + err)
        _, other2, _ = other_branch("b takes nothing that follows it", fork, following, False)
        rc, out, err = cl("a", "identity", "rotate", "--rotation-key", os.path.join(offhost, "n4.json"),
                          "--next-out", os.path.join(offhost, "n4b.json"), "--wait", "60")
        check("alice's next rotation settles it", rc == 0 and "rotated to" in out, out + err)
        rc, out, err = cl("a", "whoami")
        check("alice signs in with it", rc == 0, out + err)
        rc, out, err = cl("a", "send", "--to", "bob", "past the fork")
        check("alice writes", rc == 0, err[-300:])
        check("and bob reads it at b", wait_for(lambda: bob_reads("past the fork"), timeout=40, every=0.5)[0])

        def alices(h):
            code, body = req("GET", net.api[h], "/api/agents", token=net.token(h, hosts[h]))
            return [x["key"] for x in body["agents"] if x["name"] == "alice"] if code == 200 else ["%d %s" % (code, body)]
        ok, _ = wait_for(lambda: all(alices(h) == [ident()["id"]] for h in ("b", "c")), timeout=30)
        check("b and c know alice by that key only", ok and not {other1, other2} & set(alices("b") + alices("c")), [alices(h) for h in ("b", "c")])

        time.sleep(12)  # past alice's readers baseline (taken after the first trust sync; what precedes it is not news)
        # Recovery: alice lost both keys. Her new key, vouched by b's and c's operators, takes effect in 72 hours.
        rec_file = os.path.join(work, "rec.event")
        rc, out, err = cl("a", "identity", "recover", "--out", rec_file, "--next-out", os.path.join(offhost, "n5.json"))
        check("alice builds a recovery for her witnesses' operators", rc == 0 and os.path.exists(rec_file), out + err)
        rc, out, err = cl("a", "identity", "vouch", rec_file, "--config", os.path.join(work, "client-a", "node", "config.json"))
        check("a node that is not a witness does not vouch", rc != 0 and "not one of" in err, err[-200:])
        for h in ("b", "c"):
            rc, out, err = cl(h, "identity", "vouch", rec_file, "--config", os.path.join(work, "client-%s" % h, "node", "config.json"))
            check("%s's operator vouches" % h, rc == 0 and "vouched" in out, out + err)
        ok, _ = wait_for(lambda: (state("a") or {}).get("pending_recovery"), timeout=30)
        check("alice's node sees the recovery pending for 72 hours", ok, state("a") and state("a").get("pending_recovery"))
        waiting = ident()["pending"]
        rc, out, err = cl("a", "identity", "recover", "--out", rec_file + "2", "--next-out", os.path.join(offhost, "n6.json"))
        check("a second recovery is refused, and the key of the first is kept", rc != 0 and "2 of the 2 witnesses it needs have vouched" in err
              and ident().get("pending") == waiting and not os.path.exists(rec_file + "2"), out + err)
        rc, out, err = cl("a", "identity", "show")
        check("identity show says when it takes effect", rc == 0 and "takes effect" in out, out + err)

        def told():
            rc, out, _ = cl("a", "read", "--json", "--latest", "20")
            return rc == 0 and any(m.get("thread") == "readers" and "recovery" in m.get("text", "") for m in json.loads(out))
        check("alice's node tells her, while she can still stop it with her rotation key", wait_for(told, timeout=60, every=1)[0])

        # carol, then bob, lost the identity file with both keys. The new file knows of the recovery it was made for.
        def lose(h, name):
            def reached():   # a node that has just started takes nobody for a witness whom it hasn't reached yet
                nodes = req("GET", net.api[h], "/api/readers", token=net.token(h, name))[1].get("nodes", [])
                return {net.pub[o] for o in hosts if o != h} <= {n["key"] for n in nodes if n["witness"]}
            check("%s has reached the witnesses" % h, wait_for(reached, timeout=60)[0])
            rc, out, err = cl(h, "--as", name, "identity", "incept", "--next-out", os.path.join(offhost, name + "0.json"))
            check("%s begins a log" % name, rc == 0, out + err)
            os.rename(net.ident(h, name), os.path.join(work, name + ".lost"))

        def recover(h, name, n, *more):
            return cl(h, "--as", name, "identity", "recover", "--out", os.path.join(work, "%s%d.event" % (name, n)),
                      "--next-out", os.path.join(offhost, "%s%d.json" % (name, n)), *more)

        def file(h, name):
            with open(net.ident(h, name)) as f:
                return json.load(f)

        def vouch(h, name="carol"):
            return cl(h, "identity", "vouch", os.path.join(work, name + "1.event"), "--config",
                      os.path.join(work, "client-%s" % h, "node", "config.json"))

        def carol():
            return req("GET", net.api["c"], "/api/kel?name=carol")[1]
        lose("c", "carol")
        rc, out, err = recover("c", "carol", 1)
        check("without her file carol builds a recovery", rc == 0, out + err)
        made = file("c", "carol")
        ok, _ = wait_for(lambda: vouch("a")[0] == 0, timeout=30, every=2)
        check("a's operator vouches for carol", ok)
        ok, _ = wait_for(lambda: len(carol()["objects"]) >= 3, timeout=30)  # the inception, the recovery, a's word
        rc, out, err = recover("c", "carol", 2)
        check("a second is refused, with how far the first is, and its key is kept", ok and rc != 0
              and "1 of the 2 witnesses it needs have vouched" in err and file("c", "carol") == made, out + err)
        os.rename(net.ident("c", "carol"), os.path.join(work, "carol.aside"))
        rc, out, err = recover("c", "carol", 2)
        check("nor where the file is lost once more: too few witnesses are left", rc != 0 and "1 of its 2 witnesses vouched for one already" in err
              and not os.path.exists(net.ident("c", "carol")), out + err)
        os.rename(os.path.join(work, "carol.aside"), net.ident("c", "carol"))
        rc, out, err = vouch("b")
        ok, _ = wait_for(lambda: carol().get("pending_recovery"), timeout=30)
        check("with b's word it is on its way", rc == 0 and ok, out + err)
        os.rename(net.ident("c", "carol"), os.path.join(work, "carol.lost2"))
        rc, out, err = recover("c", "carol", 3)
        check("where the file is lost once more, no other is begun", rc != 0 and "not made with this file" in err
              and not os.path.exists(net.ident("c", "carol")), out + err)

        # a's operator vouches for bob's while neither b nor c hears it, and then a is off.
        def older(h, name):
            # As if the recovery had been made eleven minutes ago.
            i = file(h, name)
            i["pending"]["made"] = int(time.time()) - 660
            write_private_json(net.ident(h, name), i)
            return i
        lose("b", "bob")
        ok, _ = wait_for(lambda: all(req("GET", net.api[h], "/api/kel?name=bob")[0] == 200 for h in hosts), timeout=30)
        rc, out, err = recover("b", "bob", 1)
        check("without his file bob builds a recovery", ok and rc == 0, out + err)
        made = file("b", "bob")
        check("the file has the key of that alone", made["id"] == made["pending"]["id"] and "previous" not in made)
        rc, out, err = recover("b", "bob", 2)
        check("a second is refused at once, with the time left", rc != 0 and re.search(r"others still can for 9 min \d+ s", err)
              and file("b", "bob") == made, out + err)
        ahead = file("b", "bob")
        ahead["pending"]["made"] = int(time.time()) + 60
        write_private_json(net.ident("b", "bob"), ahead)
        rc, out, err = recover("b", "bob", 2)
        check("also where the clock was set back since", rc != 0 and "others still can for 10 min 0 s" in err and file("b", "bob") == ahead, out + err)
        write_private_json(net.ident("b", "bob"), made)
        net.nodes["b"].stop()
        net.nodes["c"].stop()
        rc, out, err = vouch("a", "bob")
        check("a's operator vouches for bob", rc == 0, out + err)
        net.nodes["a"].stop()
        net.start("b", "c")
        made = older("b", "bob")
        rc, out, err = recover("b", "bob", 2)
        check("after them too, while a can't be asked", rc != 0 and "isn't known whether %s vouched" % net.pub["a"] in err
              and file("b", "bob") == made, out + err)
        net.start("a")
        rc, out, err = recover("b", "bob", 2)
        check("a is back: its word is heard, and too few are left for a second", rc != 0 and "1 of its 2 witnesses vouched for one already" in err
              and file("b", "bob") == made, out + err)

        # Nobody has vouched for erin's.
        check("erin is certified at c", cl("c", "--as", "erin", "whoami")[0] == 0)
        lose("c", "erin")
        rc, out, err = recover("c", "erin", 1)
        check("erin builds a recovery", rc == 0, out + err)
        old = older("c", "erin")
        rc, out, err = recover("c", "erin", 2)
        made = file("c", "erin")
        check("and another, when all witnesses have said that they vouched for none", rc == 0 and made["id"] == made["pending"]["id"] != old["id"]
              and "previous" not in made, out + err)
        older("c", "erin")
        net.nodes["a"].stop()
        rc, out, err = recover("c", "erin", 3)
        check("not while a is off", rc != 0 and net.pub["a"] in err and file("c", "erin")["id"] == made["id"], out + err)
        rc, out, err = recover("c", "erin", 4, "--replace")
        check("nor with --replace: without a there are too few witnesses", rc != 0 and "too few witnesses for another" in err
              and file("c", "erin")["id"] == made["id"], out + err)
    finally:
        net.stop()
    report(work)


if __name__ == "__main__":
    main()
