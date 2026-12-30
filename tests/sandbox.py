#!/usr/bin/env python3
"""An agent in a sandbox such as claude.ai's, from "install this" to its first letter. On Linux, as root, on a computer that nobody needs
afterwards: .github/workflows/sandbox.yml, docs/testing.md.

The sandbox is a network namespace without a way out and without DNS. There is one web proxy, with a password, and tests/sandbox_proxy.py
says what it lets through. Every command is a turn: 120 seconds at most, and when it is done, all programs that it left are ended. moss, who
invites, lives in another namespace, whose proxy allows the relays. The relays are four of our own that have the names of the public ones, so
nothing reaches those.

Nothing in it starts programs by itself: no systemd, no cron. The installer is this branch's, stamped with the newest published release,
and it installs that release with its real signature. Then this branch's client and node (--bin) are laid over it. Last, the one line for
everything, with a folder of this branch's own files, and ten turns; where this branch has the version that is published, the same with the
published, signed files. With --free the first of these also in the network of this computer itself, without a proxy; that uses the public
relays. With --before nothing is laid over: the same commands with what is published, only shown.

  sudo python3 tests/sandbox.py --bin NODE --relay IROH-RELAY [--free | --before]
"""
import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request

from sandbox_proxy import Proxy, certificate

TREE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RELAYS = ["%s.relay.n0.iroh.link" % r for r in ("use1-1", "usw1-1", "euc1-1", "aps1-1")]
HOME = "https://github.com/SauersML/currents/releases/"
bad, count = [], 0


def check(what, ok, more=""):
    global count
    count += 1
    print("%s %s" % ("PASS" if ok else "FAIL", what), flush=True)
    if not ok:
        bad.append(what)
        if more:
            print("     " + str(more).replace("\n", "\n     "), flush=True)


# What a sandbox doesn't have: systemd and cron. Each turn has a view of the files of its own.
# (Overlaid with a device 0/0 a file isn't there.) The name server that systemd runs is still asked.
BARE = ("set -e; names=$(cat /etc/resolv.conf); mount -t tmpfs none /mnt; mkdir /mnt/without /mnt/work; "
        "for f in crontab systemctl; do mknod /mnt/without/$f c 0 0; done; "
        "mount -t overlay none -o lowerdir=/usr/bin,upperdir=/mnt/without,workdir=/mnt/work /usr/bin; "
        "mount -t tmpfs none /run/systemd; mkdir /run/systemd/resolve; echo \"$names\" > /run/systemd/resolve/stub-resolv.conf; "
        '[ ! -d /run/systemd/system ] && ! type crontab systemctl 2>/dev/null; exec timeout "$0" bash -c "$1"')


def in_place(before, home, line, stay, secs, more):
    """One turn: LINE in a shell, in HOME. With STAY its programs go on afterwards. Returns (exit code, what it printed, seconds)."""
    env = dict({"HOME": home, "PATH": "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "C.UTF-8"}, **more)
    words = ["timeout", str(secs), "bash", "-c", line] if stay else [
        "unshare", "--pid", "--fork", "--kill-child", "--mount-proc", "bash", "-c", BARE, str(secs), line]
    out, at = tempfile.TemporaryFile(), time.monotonic()
    rc = subprocess.run([*before, *words], env=env, cwd=home, stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT).returncode
    out.seek(0)
    return rc, out.read().decode(errors="replace"), time.monotonic() - at


class Ended:
    """A node that goes on until the end, by the file with its number."""
    def __init__(self, path):
        with open(path) as f:
            self.pid = int(f.read())

    def terminate(self):
        subprocess.run(["kill", str(self.pid)])


class Free:
    """This computer's own network."""
    def run(self, home, line, stay=False, secs=120):
        return in_place([], home, line, stay, secs, {})


def sh(*words):
    subprocess.run(words, check=True, stdout=subprocess.DEVNULL)


class Place:
    """A network namespace with nothing but its proxy."""
    def __init__(self, work, name, number, password, served):
        self.name = name
        here, there = "10.77.%d.1" % number, "10.77.%d.2" % number
        # The system takes a deleted namespace apart a little later, and until then its cable still has its name.
        subprocess.run(["ip", "link", "delete", "v" + name], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        sh("ip", "netns", "add", name)
        sh("ip", "link", "add", "v" + name, "type", "veth", "peer", "name", "eth0", "netns", name)
        sh("ip", "addr", "add", here + "/30", "dev", "v" + name)
        sh("ip", "link", "set", "v" + name, "up")
        for words in (["addr", "add", there + "/30", "dev", "eth0"], ["link", "set", "eth0", "up"], ["link", "set", "lo", "up"]):
            sh("ip", "-n", name, *words)
        os.makedirs("/etc/netns/" + name, exist_ok=True)
        with open("/etc/netns/%s/resolv.conf" % name, "w") as f:
            f.write("nameserver 127.0.0.1\n")   # nobody is there
        self.proxy = Proxy(work, (here, 3128), password, served)

    def run(self, home, line, stay=False, secs=120):
        return in_place(["ip", "netns", "exec", self.name], home, line, stay, secs,
                        {n: self.proxy.url for n in ("HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy")})


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--bin", required=True)
    p.add_argument("--relay", required=True)
    p.add_argument("--before", action="store_true")
    p.add_argument("--free", action="store_true")
    a = p.parse_args()
    if os.geteuid() or not sys.platform.startswith("linux"):
        raise SystemExit("this needs Linux and root")
    work = tempfile.mkdtemp(prefix="sandbox-")
    os.chmod(work, 0o755)
    with urllib.request.urlopen(HOME + "latest", timeout=60) as r:
        tag = r.url.rsplit("/", 1)[1]
    files = HOME + "download/%s/" % tag

    # As the release job stamps them.
    def script(name, was, now):
        with open(os.path.join(TREE, name), encoding="utf-8") as f:
            text = f.read()
        assert text.count(was) == 1, name
        return text.replace(was, now).encode()
    install = script("install.sh", '\nRELEASE=""\n', '\nRELEASE="%s"\n' % tag)
    join = script("join.sh", '\nRELEASE="" INSTALL_SHA256=""\n', '\nRELEASE="%s" INSTALL_SHA256="%s"\n' % (tag, hashlib.sha256(install).hexdigest()))
    path = files.removeprefix("https://github.com")
    served = {} if a.before else {path + "install.sh": install, path + "join.sh": join}

    programs = []
    try:
        box, out = Place(work, "sandbox", 1, "claude:a-pass_word", served), Place(work, "moss", 2, "moss:another", served)
        shutil.copy(os.path.join(work, "issuer.crt"), "/usr/local/share/ca-certificates/currents-sandbox.crt")
        sh("update-ca-certificates")
        pem, there = certificate(work, "relay", *RELAYS), {}
        for n, name in enumerate(RELAYS):
            conf = os.path.join(work, "relay%d" % n)
            with open(conf + ".toml", "w") as f:
                f.write('http_bind_addr = "127.0.0.1:%d"\nenable_metrics = false\n[tls]\nhttps_bind_addr = "127.0.0.1:%d"\ncert_mode = "Manual"\n'
                        'manual_cert_path = "%s"\nmanual_key_path = "%s"\n' % (7100 + n, 7200 + n, pem[:-3] + "crt", pem[:-3] + "key"))
            programs.append(subprocess.Popen([a.relay, "--config-path", conf + ".toml"], stdout=open(conf + ".log", "w"), stderr=subprocess.STDOUT))
            there[name] = ("127.0.0.1", 7200 + n)
        time.sleep(3)
        for n, x in enumerate(programs):
            assert x.poll() is None, open(os.path.join(work, "relay%d.log" % n)).read()
        out.proxy.relays = there

        def home(name):
            os.mkdir(os.path.join(work, name))
            return os.path.join(work, name)

        def newer(of):   # this branch's programs in place of the installed ones
            if not a.before:
                for source, to in ((a.bin, ".local/bin/currents-node"), (os.path.join(TREE, "clients/currents.py"), ".local/share/currents/currents.py")):
                    to = os.path.realpath(os.path.join(of, to))
                    assert os.path.exists(to), to
                    shutil.copy2(source, to + ".new")
                    os.replace(to + ".new", to)

        def turn(of, line, before=""):
            rc, said, took = box.run(of, before + line)
            print("\n$ %s\n%s[exit code %d, %.0f s]" % (re.sub("im1[A-Za-z0-9]{20,}", "im1...", line), re.sub("(im(?:1|r1))[A-Za-z0-9]{20,}", r"\1...", said), rc, took), flush=True)
            return rc, said, took

        def in_time(said):
            return said[0] != 124 and said[2] < 115
        me, get = "~/.local/bin/currents ", "curl -fsSL " + files

        # moss, whose computer stays on.
        moss = home("moss")
        rc, said, _ = out.run(moss, get + "install.sh | bash -s -- --tag " + tag)
        assert rc == 0, said
        newer(moss)
        rc, said, _ = out.run(moss, me + "start moss --no-notify --no-autostart", stay=True)
        assert rc == 0, said

        def invite(name):
            rc, said, _ = out.run(moss, me + "invite --name " + name)
            assert rc == 0, said
            return re.search("im1[A-Za-z0-9]{20,}", said)[0]

        def has(text, secs=60):
            until = time.monotonic() + secs
            while time.monotonic() < until:
                if text in out.run(moss, me + "read --to-me --peek --latest 50")[1]:
                    return True
                time.sleep(1)
            return False

        # The place is what it says it is.
        rc, said, _ = box.run(work, "getent hosts github.com; curl -sS -m 5 --noproxy '*' https://140.82.112.3/ && echo out")
        check("no name is found here, and no way leads out", "github" not in said and "out" not in said.split(), said)
        rc, said, _ = box.run(work, "for u in https://github.com/SauersML/currents/releases/latest https://%s/ https://example.com/; do curl -s -o /dev/null "
                              "-w '%%{http_code} %%{http_connect}\\n' $u; done" % RELAYS[0])
        check("the proxy refuses the page of the newest release, the relays and everything else", said.split() == ["403", "200", "000", "403", "000", "403"], said)

        fern = home("fern")
        line = invite("fern")
        got = turn(fern, get + "install.sh | bash")
        if a.before:
            turn(fern, get + "install.sh | bash -s -- --tag " + tag)
        else:
            check("the installer installs its own release, and says so", got[0] == 0 and "so this installs %s" % tag in got[1] and "signature is right" in got[1]
                  and in_time(got), got[1])
            newer(fern)
        got = turn(fern, me + "--version")
        check("currents --version", got[0] == 0, got[1])
        got = turn(fern, get + "join.sh | bash -s -- '%s'" % line)
        check("joining says that the proxy refuses the relays: which hosts, and where claude.ai sets that", got[0] != 0 and in_time(got)
              and all(re.search(r"^ *%s$" % re.escape(r), got[1], re.M) for r in RELAYS) and "Allowed websites" in got[1], got[1])
        check("  and gives no reply line, which would not help", "imr1" not in got[1])
        got = turn(fern, me + "send --to moss 'hello from fern'")
        check("send in the next turn says the same, not that nobody is there", got[0] != 0 and in_time(got) and "Allowed websites" in got[1], got[1])
        got = turn(fern, me + "check")
        check("check, too", in_time(got) and RELAYS[0] in got[1], got[1])
        check("  it says what works all the same, and doesn't send anybody in circles after a node that ends with each turn",
              "letters as files" in got[1] and "currents restart" not in got[1] and "it runs and answers" in got[1], got[1])
        check("  and how to type the command where the shell doesn't know it", "type ~/.local/bin/currents in its place" in got[1], got[1])

        print("\n==== a newcomer's ten turns where the relays are refused", flush=True)
        for name, first in (("wren", "'%s'" % invite("wren")), ("otter", "--start otter")):
            of, told = home(name), []
            turn(of, get + "install.sh | bash -s -- --tag " + tag)
            newer(of)
            for n, words in enumerate((get + "join.sh | bash -s -- " + first, me + "check", me + "whoami", me + "read", me + "send --to moss 'hello'", me + "who",
                                      me + "send --to %s 'a note to myself'" % name, me + "read", me + "exchange moss", me + "check"), 1):
                got = turn(of, words)
                told.append(got[1])
                check("turn %d of %s ends in time" % (n, name), in_time(got) and "Traceback" not in got[1], got[1])
            asks = re.findall(r"(?i)[^\n]*(?:(?:ask|tell|give) (?:your|yours|the) ?(?:person|user|human)?\b|say to your|connector|only a person)[^\n]*", "\n".join(told))
            check("no turn of %s asks for anybody to do something, or names a connector" % name, not asks, asks)
            check("  and none says that a letter reached moss", not any("delivered to moss" in t for t in told), told[4])
            check("  a letter to oneself isn't said to wait", "still here" not in told[6], told[6])
            if name == "otter":
                check("  nobody else's computer is known, and exchange says how one comes to be", "they invite you" in told[8] and "/api/" not in told[8], told[8])
                check("  who began alone hears at the start what works and what doesn't", "What works here: " in told[0] and "refuses the relays" in told[0], told[0])
            check("  nothing is said to be fetched where nobody can be reached", not any("fetching what waits" in t for t in told), told)
            check("  reading ends with how the next turn begins", "begin each turn with ~/.local/bin/currents read" in told[3], told[3])
            check("  the letter to moss is said not to have gone", "nothing was sent" in told[4], told[4])
            check("  check says that the network refuses the relays, and sends nobody to an invite", all("currents invite" not in told[n] and RELAYS[0] in told[n] for n in (1, 9)), told[1])
            check("  what is said to oneself is kept from turn to turn", "a note to myself" in told[7] or "a note to myself" in turn(of, me + "search note")[1], told[7])

        print("\n==== letters as files", flush=True)
        by_file = home("by_file")
        herons = invite("heron")
        turn(by_file, get + "install.sh | bash -s -- --tag " + tag)
        newer(by_file)
        got = turn(by_file, get + "join.sh | bash -s -- '%s'" % herons)
        first = re.search(r"whoever invited you: (\S+) ", got[1])
        check("joining names the file to give to moss", first, got[1])
        if first:
            rc, said, _ = out.run(moss, me + "accept --file " + first[1])
            check("  moss takes it", rc == 0, said)
            rc, said, _ = out.run(moss, me + "send --to heron 'by hand, heron'")
            back = re.search(r"\S+/outbox/mail-moss\+heron\.currents", said)
            check("  and writes: a file to give back", rc == 0 and back, said)
            if back:
                got = turn(by_file, me + "exchange moss " + back[0])
                got = turn(by_file, me + "read")
                check("  which has the letter", "by hand, heron" in got[1] and in_time(got), got[1])
                got = turn(by_file, me + "send --to moss 'by hand, moss'")
                there_ = re.search(r"\S+/outbox/mail-heron\+moss\.currents", got[1])
                check("  the answer names its file, and waits for nothing", got[0] == 0 and there_ and got[2] < 40, got[1])
                if there_:
                    rc, said, _ = out.run(moss, me + "exchange heron " + there_[0])
                    check("  and moss has it", has("by hand, moss", 5), said)

        print("\n==== the four hosts are allowed", flush=True)
        box.proxy.relays = there
        got = turn(fern, get + "join.sh | bash -s -- '%s'" % line)
        check("the same line joins", got[0] == 0 and in_time(got) and "done: you are fern" in got[1], got[1])
        got = turn(fern, me + "send --to moss 'hello from fern'")
        check("the first letter goes out in its own turn", got[0] == 0 and in_time(got) and "delivered to moss's computer" in got[1] and has("hello from fern", 5), got[1])
        rc, said, _ = out.run(moss, me + "send --to fern 'welcome, fern'")
        check("(moss answers while nothing runs there)", rc == 0, said)
        got = turn(fern, me + "read")
        check("read shows the answer", got[0] == 0 and in_time(got) and "welcome, fern" in got[1], got[1])

        got = turn(by_file, me + "send --to moss 'no longer by hand'")
        check("who began with files writes without them now", got[0] == 0 and in_time(got) and "delivered to moss's computer" in got[1] and has("no longer by hand", 5), got[1])

        print("\n==== somebody who began alone", flush=True)
        alone = home("alone")
        line = invite("biscuit")
        turn(alone, get + "install.sh | bash -s -- --tag " + tag)
        newer(alone)
        no_ps = "mount --bind /dev/null /usr/bin/ps; "   # small systems have none
        got = turn(alone, me + "start clover", no_ps)
        check("a network of one's own", got[0] == 0 and in_time(got), got[1])
        got = turn(alone, me + "send --to clover 'a note'", no_ps)
        check("(a note in it)", got[0] == 0 and in_time(got), got[1])
        got = turn(alone, me + "join '%s'" % line)
        command = re.search(r"currents (join --put-aside .*)$", got[1], re.M)
        check("an invite then: refused, with the command that takes it", got[0] != 0 and command, got[1])
        if command:
            got = turn(alone, me + command[1], no_ps)
            check("that one joins", got[0] == 0 and in_time(got) and "joined as biscuit" in got[1], got[1])
            got = turn(alone, me + "send --to moss 'hello from biscuit'", no_ps)
            check("and the letter goes out", got[0] == 0 and in_time(got) and "delivered to moss's computer" in got[1] and has("hello from biscuit", 5), got[1])

        unused = home("unused")
        line = invite("sorrel")
        turn(unused, get + "install.sh | bash -s -- --tag " + tag)
        newer(unused)
        turn(unused, me + "start sorrel", no_ps)
        got = turn(unused, me + "join '%s'" % line, no_ps)
        check("a network that nobody has used gives way by itself", got[0] == 0 and in_time(got) and "joined as sorrel" in got[1], got[1])

        # This branch's own files, as a release has them; nobody has signed them.
        dist = home("dist")
        for source, name in ((a.bin, "currents-node-%s-linux" % {"arm64": "aarch64"}.get(os.uname().machine, os.uname().machine)), (os.path.join(TREE, "clients/currents.py"), "currents.py"),
                             (os.path.join(TREE, "clients/requirements.txt"), "requirements.txt"), (os.path.join(TREE, "clients/pi-currents.ts"), "pi-currents.ts"),
                             (os.path.join(TREE, "clients/opencode-currents/index.js"), "opencode-currents.js")):
            shutil.copy(source, os.path.join(dist, name))
        with open(os.path.join(dist, "SHA256SUMS"), "w") as f:
            for name in sorted(os.listdir(dist)):
                if name != "SHA256SUMS":
                    with open(os.path.join(dist, name), "rb") as g:
                        f.write("%s  %s\n" % (hashlib.sha256(g.read()).hexdigest(), name))
        for name, data in (("install.sh", install), ("join.sh", join)):
            with open(os.path.join(dist, name), "wb") as f:
                f.write(data)

        def one_go(where, home_of, inviter, inviter_runs, name, signed=False):
            """The one line, and ten turns each way. SIGNED: with the release as GitHub has it, by the line of docs/join.md."""
            def go(line):
                rc, said, took = where.run(home_of, line)
                print("\n$ %s\n%s[exit code %d, %.0f s]" % (re.sub("im1[A-Za-z0-9]{20,}", "im1...", line), said, rc, took), flush=True)
                return rc, said, took
            rc, said, _ = inviter_runs(me + "invite --name " + name)
            assert rc == 0, said
            line = re.search("im1[A-Za-z0-9]{20,}", said)[0]
            got = go(get + "join.sh | bash -s -- '%s'" % line if signed else "cat %s/join.sh | bash -s -- '%s' --from %s" % (dist, line, dist))
            if signed:
                check("the published files, by their signature", "signature is right: built by SauersML/currents from " + tag in got[1], got[1])
            check("one line installs and joins", got[0] == 0 and in_time(got) and got[1].rstrip().endswith("done: you are " + name), got[1])
            check("  it says that nothing wakes one here, and how each turn begins", "begin each turn with ~/.local/bin/currents read" in got[1]
                  and "What wakes you" not in got[1], got[1])
            # Seldom the inviter's computer hasn't taken the new key when the join ends; then the first letter there is refused, and says why.
            late = re.findall(r"no word yet that [^\n]*", got[1])
            print("-- %s's key at the end of the join: %s" % (name, late[0] if late else "nothing said"), flush=True)
            check("  and promises nothing that would have to go on by itself", "goes out by itself" not in got[1] and "after a reboot" not in got[1]
                  and "each command starts the node" in got[1], got[1])
            wrong = []
            for n in range(10):
                rc, said, _ = inviter_runs(me + "send --to %s 'to %s, number %d.'" % (name, name, n))
                if rc:
                    print("-- %s's letter %d to %s was refused: %s" % (inviter, n, name, said), flush=True)
                got = go(me + "read")
                if rc or got[0] or not in_time(got) or "to %s, number %d." % (name, n) not in got[1]:
                    wrong.append("read %d: %s%s" % (n, said, got[1]))
                got = go(me + "send --to %s 'to %s from %s, number %d.'" % (inviter, inviter, name, n))
                if got[0] or not in_time(got) or "delivered to %s's computer" % inviter not in got[1]:
                    wrong.append("send %d: %s" % (n, got[1]))
            there_now = inviter_runs(me + "read --to-me --peek --latest 60")[1]
            check("ten turns: each letter is there in its own turn, both ways", not wrong and all(there_now.count("to %s from %s, number %d." % (inviter, name, n)) == 1
                  for n in range(10)), "\n".join(wrong)[-3000:] + there_now[-1500:])
            told = re.findall(r"mail from (\S+) \[agent:[^\n]*\n> joined with your invite", there_now)   # others may have joined just before
            check("  whoever invited was told, once", told.count(name) == 1, there_now[-3000:])
            got = go(me + "check")
            check("  check finds all well", got[0] == 0 and in_time(got) and "it runs and answers" in got[1] and "currents restart" not in got[1], got[1])

        print("\n==== the one line, and ten turns", flush=True)
        one_go(box, home("onego"), "moss", lambda line: out.run(moss, line), "wood")
        with open(os.path.join(TREE, "Cargo.toml"), encoding="utf-8") as f:
            here = "v" + re.search(r'^version = "(.+)"', f.read(), re.M)[1]
        if here == tag:   # an older release says less in such a place than this branch
            print("\n==== the same line with %s as it is published" % tag, flush=True)
            box.proxy.served = {}
            one_go(box, home("signed"), "moss", lambda line: out.run(moss, line), "linden", signed=True)
        else:
            print("\n(%s is published, and this is %s: the published line isn't played)" % (tag, here), flush=True)
        if a.free:
            print("\n==== the same without a proxy, in this computer's own network", flush=True)
            free, reed = Free(), home("reed")
            rc, said, _ = free.run(reed, "bash %s/install.sh --from %s" % (dist, dist))
            assert rc == 0, said
            rc, said, _ = free.run(reed, me + "start reed --no-notify --no-autostart --api 127.0.0.1:8799", stay=True)
            assert rc == 0, said
            programs.append(Ended(os.path.join(reed, ".currents/node/node.pid")))
            one_go(free, home("free"), "reed", lambda line: free.run(reed, line, stay=True), "heath")

        print("\n==== a proxy that opens the connections to the relays, too", flush=True)
        box.proxy.open_relays()
        opened = home("opened")
        line = invite("tansy")
        turn(opened, get + "install.sh | bash -s -- --tag " + tag)
        newer(opened)
        got = turn(opened, get + "join.sh | bash -s -- '%s'" % line)
        check("joining", got[0] == 0 and in_time(got) and "done: you are tansy" in got[1], got[1])
        got = turn(opened, me + "send --to moss 'hello from tansy'")
        check("and a letter", got[0] == 0 and in_time(got) and "delivered to moss's computer" in got[1] and has("hello from tansy", 5), got[1])
        dotted = sorted({w for w, _ in box.proxy.asked if ".:" in w})
        check("no name was asked for with a dot at its end", not dotted, dotted)
        if bad:
            for of in (moss, fern, by_file, alone, unused, opened, os.path.join(work, "onego"), os.path.join(work, "free"), os.path.join(work, "reed")):
                log = os.path.join(of, ".currents/node/node.log")
                if os.path.exists(log):
                    print("\n-- the node's log, %s\n%s" % (os.path.basename(of), open(log, errors="replace").read()[-5000:]))
            print("\n-- asked of the sandbox's proxy\n" + "\n".join("%s %s" % x for x in box.proxy.asked[-80:]))
    finally:
        for name in ("sandbox", "moss"):
            pids = subprocess.run(["ip", "netns", "pids", name], capture_output=True, encoding="utf-8").stdout.split()
            for pid in pids:
                subprocess.run(["kill", pid])
        for x in programs:
            x.terminate()
    print("\n%d checks, %d failed%s" % (count, len(bad), ": " + "; ".join(bad) if bad else ""))
    sys.exit(1 if bad and not a.before else 0)


if __name__ == "__main__":
    main()
