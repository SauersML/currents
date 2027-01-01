#!/usr/bin/env python3
"""Who gets what a person writes in the browser view (`currents ui --post`): moss reads there, and fern, a guest who joined
with an invite, has written private letters to moss. An answer goes to fern alone and arrives; to everybody goes only what
moss chose for everybody.

  python3 tests/page.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

The page runs in Chrome without a window (CURRENTS_CHROME names another one). Where there is none, only the node's part is
tested, and it says so. With SHOTS=DIR it leaves pictures there. With PAGE=FILE Chrome gets that ui.html in place of the
one built into the node, so a change to it can be tried without a build.
"""
import base64
import hashlib
import http.client
import http.server
import json
import os
import platform
import re
import select
import shutil
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib

from current import ui_req
from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

PICTURE = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGP4siQBiBggFAA5fgfhdg73uAAAAABJRU5ErkJggg==")  # 2 x 2
CHROMES = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser",
           "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"] \
    + [os.path.join(os.environ[v], "Google", "Chrome", "Application", "chrome.exe") for v in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA") if os.environ.get(v)]


def find_chrome():
    named = os.environ.get("CURRENTS_CHROME")
    return named or next((p for p in map(shutil.which, CHROMES) if p), None)


class Chrome:
    """A Chrome without a window, with a profile of its own, that reaches nothing but this computer. It is told what to do
    over two pipes (its file numbers 3 and 4), one JSON object after the other, each followed by a zero byte. On Windows,
    where Python can't wait for a pipe with a time limit, over a port of this computer that it picks itself (needs `websockets`)."""

    def __init__(self, exe, folder):
        words = [exe, "--headless=new", "--remote-debugging-" + ("port=0" if os.name == "nt" else "pipe"), "--user-data-dir=" + folder, "--no-first-run",
                 "--no-default-browser-check", "--use-mock-keychain", "--password-store=basic", "--disable-background-networking",
                 "--disable-component-update", "--disable-sync", "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1",
                 "--window-size=1200,900"] + (["--no-sandbox"] if sys.platform == "linux" else []) + ["about:blank"]
        self.buf, self.n, self.said, self.session, self.target, self.web = b"", 0, [], None, None, None
        quiet = {"stdin": subprocess.DEVNULL, "stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL, "env": dict(os.environ, HOME=folder, USERPROFILE=folder)}
        if os.name == "nt":
            # In a home without this folder Chrome can't tell whether the profile is a person's usual one, and then takes no orders.
            os.makedirs(os.path.join(folder, "AppData", "Local"))
            from websockets.sync.client import connect
            self.proc = subprocess.Popen(words, **quiet)
            def where():
                try:
                    with open(os.path.join(folder, "DevToolsActivePort")) as f:
                        port, path = f.read().split()
                    return "ws://127.0.0.1:%s%s" % (port, path)
                except (OSError, ValueError):  # not written yet, or half
                    return None
            at = wait_for(where, timeout=60, every=0.2)[0]
            if not at:
                raise RuntimeError("Chrome names no port; ended with %s" % self.proc.poll())
            self.web = connect(at, max_size=None, compression=None)
            return
        (theirs_in, self.out), (self.back, theirs_out) = os.pipe(), os.pipe()
        # The shell puts the pipes where Chrome looks for them: Python can only hand them on under their own numbers.
        self.proc = subprocess.Popen(["/bin/bash", "-c", 'exec "$@" 3<&%d 4>&%d' % (theirs_in, theirs_out), "chrome", *words],
                                     pass_fds=(theirs_in, theirs_out), **quiet)
        os.close(theirs_in)
        os.close(theirs_out)

    def tell(self, text):
        if self.web:
            self.web.send(text)
        else:
            os.write(self.out, text.encode() + b"\0")

    def hear(self, timeout=120):
        """The next thing Chrome says. One that says nothing for so long doesn't hold the suite up for ever."""
        if self.web:
            return self.web.recv(timeout=timeout)
        while b"\0" not in self.buf:
            if not select.select([self.back], [], [], timeout)[0]:
                raise TimeoutError("Chrome says nothing for %d seconds" % timeout)
            got = os.read(self.back, 1 << 20)
            if not got:
                raise RuntimeError("Chrome ended")
            self.buf += got
        raw, self.buf = self.buf.split(b"\0", 1)
        return raw

    def call(self, method, session=None, **params):
        self.n += 1
        ask = {"id": self.n, "method": method, "params": params, **({"sessionId": session} if session else {})}
        self.tell(json.dumps(ask))
        while True:
            m = json.loads(self.hear())
            if m.get("method") in ("Log.entryAdded", "Runtime.exceptionThrown", "Runtime.consoleAPICalled"):
                self.said.append(json.dumps(m["params"])[:300])
            if m.get("id") == self.n:
                if "error" in m:
                    raise RuntimeError("%s: %s" % (method, m["error"]))
                return m["result"]

    def open(self, url, first=""):
        self.target = self.call("Target.createTarget", url="about:blank")["targetId"]
        self.session = self.call("Target.attachToTarget", targetId=self.target, flatten=True)["sessionId"]
        for part in ("Page", "Runtime", "Log"):
            self.call(part + ".enable", self.session)
        self.call("Page.addScriptToEvaluateOnNewDocument", self.session, source="window.refused = []; document.addEventListener("
                  "'securitypolicyviolation', e => refused.push(e.violatedDirective + ' ' + e.blockedURI));" + first)
        self.call("Page.navigate", self.session, url=url)
        # Until then the tab has the empty document that it began with.
        if not self.until("location.href !== 'about:blank' && document.readyState === 'complete'"):
            raise RuntimeError("the page did not load")

    def js(self, code):
        r = self.call("Runtime.evaluate", self.session, expression=code, returnByValue=True)
        if "exceptionDetails" in r:
            raise RuntimeError(json.dumps(r["exceptionDetails"])[:400])
        return r["result"].get("value")

    def until(self, code, timeout=20):
        def now():
            try:
                return self.js(code)
            except RuntimeError as e:
                if "Inspected target navigated" not in str(e):
                    raise
                return False  # asked while the page was being loaded anew: not yet
        return wait_for(now, timeout=timeout, every=0.2)[0]

    def click(self, node):
        at = self.js("(() => { const n = %s; if (!n) return null; n.scrollIntoView({ block: 'center' }); "
                     "const b = n.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()" % node)
        if at:  # the mouse goes there first: Reply shows only under it
            self.call("Input.dispatchMouseEvent", self.session, type="mouseMoved", x=at[0], y=at[1])
        for kind in ("mousePressed", "mouseReleased") if at else ():
            self.call("Input.dispatchMouseEvent", self.session, type=kind, x=at[0], y=at[1], button="left", clickCount=1)
        return bool(at)

    def write(self, text):
        self.click("document.querySelector('#main textarea')")
        self.call("Input.insertText", self.session, text=text)

    def shot(self, name):
        if os.environ.get("SHOTS"):
            r = self.call("Page.captureScreenshot", self.session, format="png")
            with open(os.path.join(os.environ["SHOTS"], name + ".png"), "wb") as f:
                f.write(base64.b64decode(r["data"]))

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        if self.web:
            self.web.close()
        else:
            os.close(self.out)
            os.close(self.back)


def page_from(path, api):
    """A server that gives out the ui.html at PATH, with a policy as the node's, and hands the page's calls to the node.
    Its port."""
    class Hand(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def do_GET(self):
            with open(path, encoding="utf-8") as f:
                text = f.read()
            script, style = (base64.b64encode(hashlib.sha256(text.split("<%s>" % t)[1].split("</%s>" % t)[0].encode()).digest()).decode()
                             for t in ("script", "style"))
            self.answer(200, text.encode(), {"Content-Type": "text/html; charset=utf-8", "Content-Security-Policy":
                        "default-src 'none'; script-src 'sha256-%s'; style-src 'sha256-%s'; img-src blob:; worker-src blob:; "
                        "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'" % (script, style)})

        def do_POST(self):
            node = http.client.HTTPConnection("127.0.0.1", api, timeout=300)
            node.request("POST", self.path, self.rfile.read(int(self.headers["Content-Length"])), {"Content-Type": "application/octet-stream"})
            r = node.getresponse()
            self.answer(r.status, r.read(), {})

        def answer(self, status, data, head):
            self.send_response(status)
            for k, v in {**head, "Content-Length": str(len(data)), "Cache-Control": "no-store"}.items():
                self.send_header(k, v)
            self.end_headers()
            self.wfile.write(data)

    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Hand)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    return web.server_port


class Desk:
    """moss at the page: CHROME, the clients (CL) of moss and of heron and basil on the same computer, moss's link."""

    def __init__(self, chrome, cl, url, work):
        self.chrome, self.cl, self.url, self.work = chrome, cl, url, work
        self.js, self.until, self.click = chrome.js, chrome.until, chrome.click
        self.mark = "-%d" % (time.time() % 1e6)

    def new(self, name):
        """A thread's name that no earlier run at the same node has used."""
        return name + self.mark

    def open(self, url=None, first=""):
        before, self.chrome.target = self.chrome.target, None
        self.chrome.open(url or self.url, first)
        if before:
            self.chrome.call("Target.closeTarget", targetId=before)
        return self.until("!!S.okAt && (S.loaded || !S.cur)")

    def again(self):
        """The same tab, loaded anew."""
        self.js("window.before = 1")
        self.chrome.call("Page.reload", self.chrome.session)
        return self.until("!window.before && document.readyState === 'complete' && typeof S === 'object' && !!S.okAt && (S.loaded || !S.cur)")

    def letter(self, who, thread, text, *files):
        rc, out = self.cl(who, "send", "--to", "moss", "--thread", thread, text, *[x for f in files for x in ("--file", f)])
        if rc:
            check("%s writes in %s" % (who, thread), False, out[-300:])

    def file(self, name, data):
        folder = os.path.join(self.work, "desk")
        os.makedirs(folder, exist_ok=True)
        with open(os.path.join(folder, name), "wb") as f:
            f.write(data if isinstance(data, bytes) else data.encode())
        return os.path.join(folder, name)

    def row(self, name):
        return "[...document.querySelectorAll('#list .conv')].find(b => b.querySelector('.n').textContent === %s)" % json.dumps(name)

    def thread(self, name, text=""):
        self.until("!!" + self.row(name))
        self.click(self.row(name))
        got = self.until("S.loaded && !!V && V.head.querySelector('b').textContent === %s && V.msgs.innerText.includes(%s)" % (json.dumps(name), json.dumps(text)))
        return got or check("the page opens %s" % name, False, self.js("document.getElementById('main').innerText")[:300])

    def attach(self, *paths):
        root = self.chrome.call("DOM.getDocument", self.chrome.session)["root"]["nodeId"]
        pick = self.chrome.call("DOM.querySelector", self.chrome.session, nodeId=root, selector="#main .compose input[type=file]")["nodeId"]
        self.chrome.call("DOM.setFileInputFiles", self.chrome.session, nodeId=pick, files=list(paths))

    def key(self, key, code=0, **more):
        for kind in ("keyDown", "keyUp"):
            self.chrome.call("Input.dispatchKeyEvent", self.chrome.session, type=kind, key=key, code=key, windowsVirtualKeyCode=code, **more)

    def type(self, text):
        self.chrome.call("Input.insertText", self.chrome.session, text=text)

    def size(self, w=1200, h=900, touch=False):
        self.chrome.call("Emulation.setDeviceMetricsOverride", self.chrome.session, width=w, height=h, deviceScaleFactor=1, mobile=touch)
        self.chrome.call("Emulation.setTouchEmulationEnabled", self.chrome.session, enabled=touch, maxTouchPoints=1)
        time.sleep(0.3)


# What was wrong once in the page, one function each, with moss at an open page.

def whose_mail(d):
    d.open()
    got = d.js("[document.title, document.getElementById('brandme').innerText]")
    check("the page and its tab say whose mail it is", got == ["Mail of moss"] * 2, got)
    d.size(320, 600, True)
    d.js("V && closeCurrent()")
    check("  on a phone, too, whole", d.js("(() => { const e = document.getElementById('brandme'); return e.innerText === 'Mail of moss' && e.offsetWidth > 50 && "
                                           "e.scrollWidth <= e.clientWidth; })()"))
    d.size()


def short_names(d):
    d.cl("moss", "current", "new", "shed", "@heron")
    d.cl("heron", "current", "new", "pond", "@moss")
    d.cl("moss", "current", "accept", "heron/pond")
    d.cl("moss", "current", "new", "well", "@heron")
    d.letter("heron", "well", "a thread that has the name of moss's current")
    d.open()
    d.until("!!%s && !!%s" % (d.row("well"), d.row("heron/pond")))
    names = "[...document.querySelectorAll('#list .n')].map(n => [n.textContent, n.title])"
    got = d.js(names)
    check("a current of one's own stands without one's name, the whole name in its title", ["shed", "moss/shed"] in got, got)
    check("somebody else's keeps it", ["heron/pond", "heron/pond"] in got, got)
    check("and both keep the whole name where two would read the same", ["moss/well", "moss/well"] in got and ["well", "well"] in got, got)
    d.thread("shed")
    d.js("navigator.clipboard; window.took = null; getSelection().selectAllChildren(V.head.querySelector('b')); "
         "V.head.querySelector('b').addEventListener('copy', e => took = e.clipboardData.getData('text/plain')); document.execCommand('copy')")
    got = d.js("[V.head.querySelector('b').title, took, S.cur, V.c.ta.placeholder]")
    check("the open thread, too; copied, it is the whole name", got == ["moss/shed", "moss/shed", "moss/shed", "Message shed"], got)
    d.js("findEl.value = 'moss/sh'; renderList()")
    check("and the whole name finds it", d.js("[...document.querySelectorAll('#list .n')].map(n => n.textContent)") == ["shed"])


def what_is_written(d):
    """What is written goes where it was written, and stays until it is sent."""
    oats, barley = d.new("oats"), d.new("barley")
    d.letter("heron", oats, "about the oats")
    d.letter("basil", barley, "about the barley")
    d.open()
    d.thread(oats, "about the oats")
    d.chrome.write("only for heron")
    d.attach(d.file("oats.txt", "oats"))
    # The file takes a moment, and moss looks into another thread meanwhile.
    d.js("window.real = call; window.held = []; call = (p, b) => p === '/ui/api/files' && b ? new Promise((ok, no) => held.push(() => real(p, b).then(ok, no))) : real(p, b); 1")
    d.click("document.querySelector('#main .compose .btn')")
    check("a file is on its way", d.until("held.length === 1"))
    d.thread(barley, "about the barley")
    d.js("held.splice(0).forEach(f => f()); call = real; 1")
    time.sleep(6)
    d.thread(oats, "about the oats")
    check("what was written in one thread goes there, whatever is open when it goes out", d.until("V.msgs.innerText.includes('only for heron')", 8),
          [n for n in (oats, barley) if d.thread(n) and d.until("V.msgs.innerText.includes('only for heron')", 5)])
    d.thread(oats, "about the oats")
    d.chrome.write("a long thought")
    d.thread(barley, "about the barley")
    check("the list says where something is not sent yet", d.until("(%s || {}).innerText.includes('Not sent yet: a long thought')" % d.row(oats), 4))
    d.thread(oats, "about the oats")
    check("it stands there when one comes back", d.js("V.c.ta.value") == "a long thought", d.js("V.c.ta.value"))
    d.again()
    check("and when the page was loaded again", d.until("S.loaded && V.c.ta.value === 'a long thought'", 8) and "Answer heron" in d.js("V.c.rep.innerText"), d.js("V && V.c.ta.value"))
    d.js("V.c.ta.focus(); window.slow = null; window.real = call; call = (p, b) => p === '/ui/api/messages' && b ? new Promise((ok, no) => slow = () => real(p, b).then(ok, no)) : real(p, b); 1")
    d.click("document.querySelector('#main .compose .btn')")
    d.until("!!slow")
    d.chrome.write(" and one more")
    d.js("slow && slow(); call = real; 1")
    check("what is typed while the last goes out stays", d.until("V.msgs.innerText.includes('a long thought') && V.c.ta.value === ' and one more'", 8), d.js("V.c.ta.value"))
    d.js("V.c.ta.value = ''; V.c.keep && V.c.keep()")


def fits(d):
    """Nothing in a letter makes the thread wider than the window."""
    wide, name = d.new("wide"), "a-name-for-a-file-in-which-somebody-wrote-down-every-word-that-came-to-mind-that-morning.txt"
    table = "| " + " | ".join("column%d" % i for i in range(14)) + " |\n" + "|---" * 14 + "|\n| " + " | ".join("value%d" % i for i in range(14)) + " |"
    d.letter("heron", wide, "beds\n\n%s\n\n%s\n\n```\n%s\n```" % (table, "x" * 600, "water " * 90), d.file(name, "x"))
    d.open()
    for w, h, touch in ((1200, 900, False), (320, 560, True)):
        d.size(w, h, touch)
        d.js("V && closeCurrent()")
        d.thread(wide, "beds")
        got = d.js("[V.scroll.scrollWidth - V.scroll.clientWidth, document.documentElement.scrollWidth - innerWidth, "
                   "Math.max(...[...V.msgs.querySelectorAll('*')].filter(e => !e.closest('.wide, pre')).map(e => e.getBoundingClientRect().right)) - innerWidth]")
        check("a wide table, a long word, code and a long file name fit at %d pixels" % w, got[:2] == [0, 0] and got[2] <= 0, got)
        tall = d.js("V.msgs.querySelector('th').getBoundingClientRect().height")
        check("  and the table's words stay whole", tall < 40, tall)
    d.js("closeCurrent()")
    time.sleep(0.2)
    got = d.js("(() => { const c = document.createElement('canvas').getContext('2d'); c.font = getComputedStyle(findEl).font; const s = getComputedStyle(findEl); "
               "return findEl.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) - c.measureText(findEl.placeholder).width; })()")
    check("the search field says all that it is for", got >= 0, got)
    got = d.js("(() => { const s = whoEl.cloneNode(true); s.style.flex = 'none'; s.style.width = 'max-content'; whoEl.after(s); const w = [whoEl.offsetWidth, s.offsetWidth]; s.remove(); return w; })()")
    check("and the choice beside it, too", got[0] >= got[1], got)
    d.size()


def as_written(d):
    """A letter's text comes out as it was meant, and no text stops the page."""
    d.open()
    d.js("window.as = s => { const b = document.createElement('div'); renderText(b, s); return b; }; 1")
    got = d.js("[...as('1. dig\\n\\n2. sow\\n\\n```\\nwater\\n```\\n\\n3. wait\\n7. eat').querySelectorAll('li')].map(l => l.value)")
    check("steps keep their numbers over a gap and over code", got == [1, 2, 3, 7], got)
    got = d.js("[...as('- fruit\\n  - apple\\n    - red\\n  - pear\\n- nuts').querySelectorAll('li')].map(l => l.style.marginInlineStart)")
    check("a list in a list stands further in", got[0] == got[4] == "" and got[1] == got[3] != "" and got[2] not in got[:2], got)
    got = d.js("[as('look into __init__.py and a__b__c, __this one__').innerText, plain('snake_case, C# and 2 > 1, **so** *it* is `x`')]")
    check("names with underscores stay what they are, in the list, too", got == ["look into __init__.py and a__b__c, this one", "snake_case, C# and 2 > 1, so it is x"], got)
    for what, text in (("brackets", "'['.repeat(1e5)"), ("links without an end", "'[a](https://x'.repeat(7000)"), ("dots", "'https://' + '.'.repeat(99000) + 'x'"),
                       ("dots after a name", "'@a' + '.'.repeat(99000) + 'x'"), ("blanks below a table's head", "'| a |\\n' + ' '.repeat(99000) + 'x'"),
                       ("stars", "'*a '.repeat(33000)"), ("bars", "'| a |\\n|' + '---|'.repeat(24000) + 'x'"), ("ticks", "'`a\\n'.repeat(33000)"),
                       ("blanks in a list, and a line separator", "'- ' + ' '.repeat(99000) + 'x\\u2028x'"),
                       ("blanks in a heading, and a line separator", "'# ' + ' '.repeat(99000) + 'x\\u2028x'"),
                       ("blanks behind a box to tick, and a line separator", "'- [ ] ' + ' '.repeat(99000) + 'x\\u2028x'")):
        # The best of three: a computer may stop for a second, but a text that is slow is slow each time.
        got = min(d.js("(() => { const t = performance.now(); as(%s); plain(%s); return performance.now() - t; })()" % (text, text)) for _ in range(3))
        check("a letter of nothing but %s does not hold the page up" % what, got < 1000, "%d ms" % got)


def right_to_left(d):
    d.open()
    d.js("window.lay = s => { const b = el('div', 'text'); b.style.width = '400px'; renderText(b, s); document.body.append(b); return b; }; "
         "window.gap = e => { const r = document.createRange(); r.selectNodeContents(e); const a = r.getBoundingClientRect(), b = e.getBoundingClientRect(); return [a.left - b.left, b.right - a.right].map(Math.round); }; 1")
    peace, garden = "\u05e9\u05dc\u05d5\u05dd", "\u05d2\u05df"
    got = d.js("(() => { const b = lay(%s); return [gap(b.querySelector('p')), gap(b.querySelector('li')), getComputedStyle(b.querySelector('ul')).direction]; })()"
               % json.dumps("%s, %s!\n\n- %s" % (peace, garden, garden)))
    check("Hebrew begins at the right, its lists, too", got[0][1] == 0 and got[0][0] > 100 and got[1][1] == 0 and got[2] == "rtl", got)
    got = d.js("(() => { const b = lay('hello, garden'); return gap(b.querySelector('p')); })()")
    check("English still at the left", got[0] == 0, got)
    # inOrder: the characters of an element as they stand, from left to right, line after line.
    d.js("window.inOrder = e => { const w = document.createTreeWalker(e, NodeFilter.SHOW_TEXT), all = []; for (let n; (n = w.nextNode());) for (let i = 0; i < n.data.length; i++) { "
         "const r = document.createRange(); r.setStart(n, i); r.setEnd(n, i + 1); const b = r.getBoundingClientRect(); if (b.width) all.push([Math.round(b.top), b.left, n.data[i]]); } "
         "return all.sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(c => c[2]).join(''); }; "
         "window.broad = s => { const b = lay(s); b.style.width = '1100px'; return b; }; 1")
    away, there = "https://garden.example/%s/https://beans.example", "https://garden.example/beans"
    for what, letter, shown in (
            ("plain", "%s " + away, away), ("in bold", "%s **" + away + "**", away), ("in a list", "- %s " + away, away),
            ("in a table", "| a |\n|---|\n| %s " + away + " |", away), ("beside a link's own text", "%s [beans](" + away + ")", "beans (" + away + ")")):
        for one in (garden[0], "\u0627"):
            got = d.js("(() => { const a = broad(%s).querySelector('a'); a.onpointerdown(); return [inOrder(a), decodeURI(a.href)]; })()" % json.dumps(letter % (one, one)))
            check("an address with a letter from right to left begins with where it goes, %s" % what, got == [shown % one, away % one], ascii(got))
    thanks, hello = "\u0634\u0643\u0631\u0627", "\u0645\u0631\u062d\u0628\u0627"
    for letter, shown in (("%s %s %s." % (peace, there, garden), ".%s %s %s" % (garden[::-1], there, peace[::-1])),
                          ("%s %s %s" % (hello, there, thanks), "%s %s %s" % (thanks[::-1], there, hello[::-1])),
                          ("see %s %s %s today" % (peace, there, garden), "see %s %s %s today" % (peace[::-1], there, garden[::-1])),
                          ("see %s and 5 beans" % there, "see %s and 5 beans" % there)):
        got = d.js("inOrder(broad(%s))" % json.dumps(letter))
        check("the words around a link stay where they are", got == shown, ascii([got, shown]))
    check("the field turns with what is typed", d.js("getComputedStyle((V && V.c.ta) || document.body).direction") == "ltr"
          and d.js("V.c.ta.value = %s; getComputedStyle(V.c.ta).direction" % json.dumps(peace)) == "rtl")
    d.js("V.c.ta.value = ''; 1")


def links_as_they_go(d):
    """The address of a link reads from left to right as it is, whatever turns the text in front of it or in it."""
    d.open()
    d.js("window.turned = s => { const b = el('div', 'text'); b.style.width = '1500px'; renderText(b, s); document.body.append(b); const out = [...b.querySelectorAll('a')].map(a => { "
         "const n = a.firstChild, from = n.data.indexOf('https://'), at = []; for (let i = from; i < n.length; i++) { const r = document.createRange(); r.setStart(n, i); r.setEnd(n, i + 1); "
         "const q = r.getBoundingClientRect(); at.push([q.left, q.top]); } return at.length > 20 && at.every((p, i) => !i || p[0] > at[i - 1][0] && p[1] === at[0][1]); }); b.remove(); return out; }; 1")
    peace, link = "\u05e9\u05dc\u05d5\u05dd", "https://evil.example/moc.knab//:sptth"
    for what, text in (("nothing", link), ("Hebrew before it", peace + " " + link), ("one override", "\u202e" + link), ("70 overrides", "\u202e" * 70 + link), ("an isolate and an override", "\u2067\u202e" + link),
                       ("an override, in bold", "\u202e**" + link + "**"), ("an override, in a list", "- \u202e" + link), ("an override, in a table", "| a |\n|---|\n| \u202e%s |" % link),
                       ("Hebrew words of its own", "%s [%s](%s)" % (peace, peace, link)), ("an override in its words", "[\u202eabc](%s)" % link)):
        got = d.js("turned(%s)" % json.dumps(text))
        check("a link's address reads as it goes: %s" % what, got == [True], got)
    # What is shown and where it goes are the same characters, and nothing that can be seen is lost, nor what stands behind an address.
    d.js("window.goesTo = s => { const b = asLetterText(s), a = b.querySelector('a'); a.onpointerdown(); const own = a.textContent.match(/ \\((https:.*)\\)$/); "
         "return [own ? own[1] : a.textContent, decodeURI(a.href), !!own || b.textContent === written(s).replaceAll('**', '').replace(/(garden[^ ]*)\\u202e(?=[a-z/.])/, '$1')]; }; "
         "window.asLetterText = s => { const b = el('div', 'text'); renderText(b, s); return b; }; 1")
    beans, persian = "https://garden.example/beans", "https://garden.example/\u0645\u06cc\u200c\u0631\u0648\u062f"  # U+200C is part of that word
    for what, text, goal in (
            ("nothing", link, link), ("one override", "\u202e" + link, link), ("70 overrides", "\u202e" * 70 + link, link), ("in bold", "\u202e**" + link + "**", link),
            ("an override at its end", beans + "\u202e", beans), ("an override at its end, and words", beans + "\u202e and peas", beans), ("an override in the middle", beans + "\u202e/peas", beans + "/peas"), ("an override in the computer's name", "https://garden\u202e.example/beans", beans),
            ("an isolate round it", "\u2067" + beans + "\u2069 and peas", beans), ("a mark behind it", peace + " " + beans + "\u200f " + peace, beans),
            ("a mark behind a full stop", peace + " " + beans + ".\u200f", beans), ("Hebrew in it", peace + " " + beans + "/" + peace, beans + "/" + peace),
            ("words of its own", "%s [%s](%s)" % (peace, peace, link), link), ("an override in its words", "[\u202eabc](%s)" % link, link),
            ("words of its own, and an override at its end", "[beans](%s\u202e)" % beans, beans), ("words of its own, and an override in the middle", "[beans](%s\u202e/peas)" % beans, beans + "/peas"),
            ("words of its own, and an override in front", "[beans](\u202e%s)" % beans, beans), ("words of its own, and an override in the computer's name", "[beans](https://garden\u202e.example/beans)", beans),
            ("a Persian word in it", persian, persian), ("a Persian word in it, words of its own, and an override", "[beans](\u202e%s\u202e)" % persian, persian),
            ("characters that nobody sees", "https://gar\u200bden.example/\u2060be\ufeffans\u200b", beans), ("words of its own, and a mark", "%s [%s](%s\u200f)" % (peace, peace, beans), beans)):
        got = d.js("goesTo(%s)" % json.dumps(text))
        check("a link goes where it says: %s" % what, got == [goal, goal, True], ascii(got))
    # Hebrew within the address turns only itself: the computer it goes to stands in front.
    got = d.js("(() => { const b = el('div', 'text'); b.style.width = '1500px'; renderText(b, %s); document.body.append(b); const n = b.querySelector('a').firstChild, left = i => { const r = document.createRange(); "
               "r.setStart(n, i); r.setEnd(n, i + 1); return r.getBoundingClientRect().left; }; const at = [0, 8, 19, 24].map(left); b.remove(); return at; })()" % json.dumps(peace + " https://evil.example/" + peace + "/" + peace))
    check("  with Hebrew in it, too", got == sorted(got), got)
    got = d.js("(() => { const b = el('div', 'text'); b.style.width = '300px'; renderText(b, 'see https://garden.example/' + 'beans'.repeat(60)); document.body.append(b); "
               "const got = [b.scrollWidth, b.querySelector('a').getBoundingClientRect().height > 60]; b.remove(); return got; })()")
    check("  and a long one stays within the page's width", got == [300, True], got)


def odd_files(d):
    """Files that cannot go out say so by name before anything is sent; those that come in broken say that, too."""
    odd = d.new("odd")
    d.letter("heron", odd, "look", d.file("broken.png", "no picture"), d.file("inches.csv", 'what,wide\npipe,5" or so\nrope,"2, or 3"\n'),
             d.file("long.log", "\n".join("line %d" % i for i in range(20007))), d.file("rows.csv", "n\n" + "\n".join(map(str, range(5003)))))
    d.open()
    d.thread(odd, "look")
    d.js("V.scroll.scrollTop = 1e6; 1")
    check("a picture that is none leaves only its card", d.until("!document.querySelector('#main .pic')") and d.js("document.querySelectorAll('#main .fcard').length") == 4)
    card = "[...document.querySelectorAll('#main .fcard')].find(x => x.innerText.includes(%s))"
    shut = "document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))"
    for name, words, what in (("broken.png", "not a picture", "opened, it says so"), ("inches.csv", '5" or so', "a table with inches in it"),
                              ("long.log", "7 more lines are in the file", "a long file says that there is more"), ("rows.csv", "4 more rows are in the file", "a long table, too")):
        d.click(card % json.dumps(name))
        got = d.until("(document.querySelector('.reader .body') || { innerText: '' }).innerText.includes(%s)" % json.dumps(words))
        check(what, got, d.js("(document.querySelector('.reader .body') || { innerText: '' }).innerText.slice(0, 200)"))
        if name == "inches.csv":
            check("  has all its cells", d.js("document.querySelectorAll('.reader td').length") == 4)
        d.js(shut)
    names = ["f%d.txt" % i for i in range(11)]
    d.attach(*[d.file(n, "x") for n in names], d.file("empty.txt", ""), d.file("big.bin", b"\0" * ((16 << 20) + 1)))
    d.until("!!document.querySelector('.staged .chip')")
    got = d.js("[document.querySelectorAll('.staged .chip').length, V.c.note.innerText]")
    check("ten files go with a letter; what is too much, empty or too big says so by name", got[0] == 10 and all(x in got[1] for x in ("f10.txt is one", "empty.txt is empty", "big.bin is over 16.0 MB")), got)
    d.js("[...document.querySelectorAll('.staged .chip button')].forEach(() => document.querySelector('.staged .chip button').click())")
    d.attach(d.file("full.bin", os.urandom(16 << 20)))
    d.until("!!document.querySelector('.staged .chip')")
    d.click("document.querySelector('#main .compose .btn')")
    got = d.until("[...document.querySelectorAll('#main .fcard')].some(c => c.innerText.includes('full.bin') && c.innerText.includes('16.0 MB'))", 60)
    check("a file of just 16 MB goes out", got, d.js("V.c.note.innerText"))


def picture(n, w=1, h=1):
    """A grey picture, another one for each N."""
    part = lambda t, x: struct.pack(">I", len(x)) + t + x + struct.pack(">I", zlib.crc32(t + x))  # noqa: E731
    return (b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 0, 0, 0, 0)) + part(b"tEXt", b"n\0%d" % n)
            + part(b"IDAT", zlib.compress((b"\0" + bytes([n % 256]) * w) * h)) + part(b"IEND", b""))


def nobody_waits(d):
    """Neither many pictures nor a call that went nowhere keep the page from what somebody does there."""
    many, next_door = d.new("many"), d.new("next-door")
    d.letter("heron", many, "a day at the lake", *[d.file("p%d.png" % i, picture(int(d.mark[1:]) + i)) for i in range(10)])
    d.letter("heron", next_door, "come over")
    d.open(first="const real = window.fetch; window.lost = 0; window.way = 'ok'; window.fetch = (u, o) => way === 'ok' ? real(u, o) : way === 'off' ? Promise.reject(new TypeError('no')) "
                 ": new Promise((ok, no) => { lost++; if (o.signal) o.signal.addEventListener('abort', () => no(new DOMException('late', 'AbortError'))); });")
    d.thread(many, "a day at the lake")
    d.click("document.querySelector('#main .filesbtn')")
    d.until("document.querySelectorAll('.reader .tile').length === 10")
    d.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))")
    t = time.time()
    d.click(d.row(next_door))
    got = d.until("S.loaded && V.msgs.innerText.includes('come over')", 40)
    check("ten pictures on their way do not hold up the next thread", got and time.time() - t < 6, "%.1fs" % (time.time() - t))
    d.js("PATIENCE = 2000; way = 'lost'; 1")
    check("calls get lost, as when the computer slept", d.until("lost > 5", 25))
    d.js("way = 'ok'; 1")
    d.letter("heron", next_door, "are you awake?")
    check("afterwards new mail comes again", d.until("V.msgs.innerText.includes('are you awake?')", 20))
    d.js("way = 'off'; 1")
    d.click(d.row(many))
    check("a thread that was open before has its letters also while the node is away", d.until("V.msgs.innerText.includes('a day at the lake')", 2), d.js("V.msgs.innerText"))
    line = "(V.since.hidden ? '' : V.since.textContent)"
    check("and says under them that the node does not answer, and from when they are",
          d.until("/^The node does not answer. This is as of .*\\d.*; newer letters may be missing.$/.test(%s)" % line, 10), d.js(line))
    d.js("way = 'ok'; 1")
    check("which goes when it answers again", d.until("!%s" % line, 10), d.js(line))
    d.js("way = 'off'; 1")
    d.click(d.row(next_door))
    d.js("HELD.clear(); 1")
    d.click(d.row(many))
    check("a thread that is opened while the node is away says so", d.until("V.msgs.innerText.includes('the node does not answer')", 10), d.js("V.msgs.innerText"))
    d.js("way = 'ok'; 1")
    check("and opens when it is back", d.until("S.loaded && V.msgs.innerText.includes('a day at the lake')", 10), d.js("V.msgs.innerText"))
    d.js("way = 'off'; 1")
    d.chrome.write("is anybody there?")
    d.click("document.querySelector('#main .compose .btn')")
    check("a letter that finds nobody stays in the field, and that is said in plain words", d.until("V.c.note.innerText.includes('The node does not answer')", 10)
          and d.js("V.c.ta.value") == "is anybody there?", d.js("V.c.note.innerText"))
    d.js("V.c.ta.value = ''; V.c.keep && V.c.keep(); way = 'ok'; 1")
    d.js("Object.defineProperty(document, 'hidden', { value: true, configurable: true }); 1")
    d.letter("heron", many, "while you were elsewhere")
    d.until("V.msgs.innerText.includes('while you were elsewhere')")
    unread = "(S.currents.find(r => r.id === %s) || {}).unread" % json.dumps(many)
    d.until("%s === 1" % unread, 15)
    d.js("delete document.hidden; 1")
    check("what came while the page was out of sight counts as read when moss looks again", d.until("%s === 0" % unread, 15), d.js(unread))


def ways_back(d):
    """The browser's Back goes one step back in the page, and a new link opens in the same tab."""
    here, there = d.new("here"), d.new("there")
    d.letter("heron", here, "I am here", d.file("note.txt", "a note"))
    d.letter("heron", there, "I am there")
    d.open()
    d.size(390, 700, True)
    d.js("V && closeCurrent(); window.mine = 1")
    back = "history.back(); 1"
    side = "getComputedStyle(document.querySelector('.side')).display !== 'none'"
    d.thread(here, "I am here")
    d.js(back)
    check("on a phone, Back leads from a thread to the list", d.until("window.mine === 1 && !S.cur && %s" % side, 5))
    if not d.js("window.mine === 1"):
        d.open()
        d.size(390, 700, True)
        d.js("V && closeCurrent()")
    d.thread(here, "I am here")
    d.click("document.querySelector('#main .fcard')")
    d.until("!!document.querySelector('.reader .src')")
    d.js(back)
    check("from an open file to its thread", d.until("window.mine === 1 && !document.querySelector('.reader') && S.cur === %s" % json.dumps(here), 5))
    d.js("(document.querySelector('.back') || {click() {}}).click()")
    check("the arrow in the page does as Back does", d.until("!S.cur && %s" % side, 5))
    d.size()
    d.thread(here, "I am here")
    d.thread(there, "I am there")
    d.js(back)
    check("on a wide screen, to the thread before", d.until("window.mine === 1 && S.cur === %s && V.msgs.innerText.includes('I am here')" % json.dumps(here), 8))
    d.chrome.write("half a sentence")
    d.click("document.querySelector('#main .fcard')")
    d.until("!!document.querySelector('.reader .src')")
    d.js("C.id = new Uint8Array(16); 1")
    d.until("!!document.querySelector('.gate')")
    got = d.js("[document.querySelector('.gate').innerText, document.elementFromPoint(innerWidth / 2, innerHeight / 2).closest('.gate') !== null]")
    check("when the link has expired, that stands over all, with the command for another one like it", got[1] and "currents ui --post" in got[0] and "CONFIG" not in got[0], got)
    new = d.cl("moss", "ui", "--post")[1].split()[0].split("#")[1]
    d.js("window.before = 1; location.hash = %s; 1" % json.dumps(new))
    got = d.until("!window.before && document.readyState === 'complete' && typeof S === 'object' && !!S.okAt && !document.querySelector('.gate')", 15)
    check("the new link works in the same tab", got)
    if got:
        d.thread(here, "I am here")
    check("and what was half written is there", got and d.js("V.c.ta.value") == "half a sentence", d.js("V && V.c && V.c.ta.value"))
    d.js("V && V.c && (V.c.ta.value = '', V.c.keep && V.c.keep()); 1")
    d.chrome.said.clear()  # the refusal of the old link


def without_a_mouse(d):
    """All of it by keyboard, and for whoever hears the page instead of seeing it."""
    keys, other = d.new("keys"), d.new("other")
    d.letter("heron", keys, "press me", d.file("a.txt", "file a"), d.file("b.txt", "file b"))
    d.letter("heron", other, "another one")
    d.open()
    d.thread(keys, "press me")
    d.js("document.querySelector('.back').focus(); document.activeElement.blur(); V.head.tabIndex = -1; V.head.focus(); 1")
    seen = []
    for _ in range(8):
        d.key("Tab", 9)
        seen.append(d.js("[document.activeElement.className, getComputedStyle(document.activeElement).opacity, document.activeElement.getAttribute('aria-label') || document.activeElement.innerText]"))
        if seen[-1][0] == "rep":
            break
    check("Reply is reached with the Tab key, shows then, and says to what", seen[-1][:2] == ["rep", "1"] and seen[-1][2] == "Reply to heron: press me", seen)
    d.key("Enter", 13, text="\r")
    check("  Enter there goes to the field, which says to whom one answers", d.until("document.activeElement === V.c.ta", 3)
          and "Replying to heron: press me" in (d.js("(document.getElementById(V.c.ta.getAttribute('aria-describedby')) || {}).innerText") or ""))
    d.js("document.querySelector('#main .fcard').focus(); 1")
    d.key("Enter", 13, text="\r")
    d.until("!!document.querySelector('.reader .src')")
    got = d.js("(() => { const r = document.querySelector('.reader .sheet'); return [r.getAttribute('role'), r.getAttribute('aria-label'), r.contains(document.activeElement)]; })()")
    check("an open file is a window of its own, with its name, and has the focus", got == ["dialog", "a.txt", True], got)
    held = []
    for _ in range(9):
        d.key("Tab", 9)
        held.append(d.js("document.activeElement === document.body || !!document.activeElement.closest('.reader')"))
    check("  the Tab key stays in it", all(held), held)
    d.key("ArrowRight", 39, modifiers=1)
    check("  Alt and an arrow are the browser's, not the next file's", d.js("document.querySelector('.reader .rh b').textContent") == "a.txt")
    d.key("Escape", 27)
    check("  and Escape leads back to where one was", d.until("!document.querySelector('.reader') && document.activeElement.classList.contains('fcard')", 3),
          d.js("document.activeElement.className"))
    d.click("document.querySelector('#main .filesbtn')")
    d.click("document.querySelectorAll('.reader .tile')[1]")
    d.until("!!document.querySelector('.reader .src')")
    d.js("window.asked = document.querySelector('.reader .nav a'); queue('/ui/api/ping'); 1")
    got = d.js("(() => { const p = document.querySelector('.reader .nav a'); const s = [...document.querySelectorAll('.reader .nav button')].find(b => b.textContent.includes('prev')); s.click(); "
               "const h = p.getAttribute('href'); return p.hidden || (h || '').startsWith('blob:'); })()")
    check("Download is there only when there is something to load down", got)
    d.key("Escape", 27)
    row = d.row(other)
    d.js("%s.focus(); 1" % row)
    d.letter("heron", other, "it moves up")
    d.until("%s.innerText.includes('it moves up')" % row)
    check("a thread that moves up in the list keeps the focus", d.js("document.activeElement === %s" % row))
    check("the list says which thread is open", d.js("%s.getAttribute('aria-current')" % d.row(keys)) == "true")
    bare = d.js("[...document.querySelectorAll('button, input:not([type=file]), select, textarea, nav')].filter(e => !e.closest('[hidden]') && !(e.getAttribute('aria-label') || e.innerText.trim())).map(e => e.outerHTML.slice(0, 90))")
    check("everything that can be pressed or filled in has a name", not bare, bare)


def on_a_phone(d):
    phone = d.new("phone")
    d.letter("heron", phone, "\n\n".join("line %d" % i for i in range(60)) + "\n\nthe last line")
    d.open()
    d.size(390, 700, True)
    d.js("V && closeCurrent(); 1")
    d.thread(phone, "the last line")
    d.chrome.write("one")
    d.key("Enter", 13, text="\r")
    d.type("two")
    time.sleep(3)
    check("Enter on a phone's keyboard begins a new line", d.js("V.c.ta.value") == "one\ntwo", d.js("[V.c.ta.value, V.c.note.innerText]"))
    below = "V.scroll.scrollHeight - V.scroll.clientHeight - V.scroll.scrollTop"
    d.type("\n3\n4\n5\n6")
    time.sleep(0.3)
    check("the last letter stays in sight while the field grows", d.js(below) < 2, d.js(below))
    d.size(390, 420, True)
    check("and when the keyboard takes its room", d.js(below) < 2, d.js(below))
    # An iPhone's keyboard lies over the page; only visualViewport tells.
    d.size(390, 700, True)
    d.js("Object.defineProperty(visualViewport, 'height', { value: 380, configurable: true }); visualViewport.dispatchEvent(new Event('resize')); 1")
    time.sleep(0.3)
    got = d.js("[V.c.wrap.getBoundingClientRect().bottom, %s]" % below)
    check("the field stands above a keyboard that lies over the page", got[0] <= 380 and got[1] < 2, got)
    d.js("delete visualViewport.height; visualViewport.dispatchEvent(new Event('resize')); V.c.ta.value = ''; V.c.keep && V.c.keep(); closeCurrent(); 1")
    got = d.js("[...document.querySelectorAll('.side input, .side select')].map(e => parseFloat(getComputedStyle(e).fontSize))")
    check("no field is so small that an iPhone zooms in on it", min(got) >= 16, got)
    d.size()


def stays_put(d):
    """What somebody reads does not move away while older letters, pictures or a new day arrive."""
    old = d.new("old")
    d.letter("heron", old, "the first of all")
    d.letter("heron", old, "a tall picture", d.file("tall.png", picture(int(d.mark[1:]), 40, 300)))
    for i in range(8):
        d.letter("heron" if i % 2 else "basil", old, "\n\n".join("part %d of letter %d" % (k, i) for k in range(9)))
    d.open()
    # The page asks for few, so that there are older ones to ask for.
    d.js("window.real = call; call = (p, b, l) => real(p.replace('limit=200', 'limit=3'), b, l); V && closeCurrent(); 1")
    # The picture stays on its way until go(): from here on, as it may be in sight with the first older letters.
    d.js("window.go = null; const f = fileData; fileData = (...a) => new Promise(ok => go = () => ok(f(...a))); 1")
    d.thread(old, "letter 7")
    place = "[...V.msgs.querySelectorAll('.msg p')].find(p => p.textContent === 'part 4 of letter 5').getBoundingClientRect().top"
    d.js("V.scroll.scrollTop = 0; 1")
    time.sleep(0.3)
    a = d.js(place)
    d.click("V.more")
    b = d.until("V.msgs.innerText.includes('letter 2')") and d.js(place)
    check("older letters come above what one reads, and it stays where it is", b and abs(a - b) < 2, (a, b))
    while d.js("S.more"):
        n = d.js("S.msgs.length")
        d.click("V.more")
        d.until("S.msgs.length > %d" % n)
    past = "V.scroll.scrollTop += document.querySelector('#main .pic').getBoundingClientRect().top - V.scroll.getBoundingClientRect().top + %d; 1"
    # First into sight, or it isn't asked for; again until it is, as the letters that came last may still move what one reads into its place.
    check("a picture that comes into sight is asked for", d.until("(() => { %s; return !!window.go; })()" % (past % -20)))
    d.js(past % 60)
    time.sleep(0.3)
    first = "[...V.msgs.querySelectorAll('.msg p')].find(p => p.textContent === 'part 4 of letter 0').getBoundingClientRect().top"
    a = d.js(first)
    card = "document.querySelector('#main .fcard .fm').textContent"
    said = d.js(card)
    d.js("go(); 1")
    d.until("document.querySelector('#main .pic').naturalHeight === 300 && document.querySelector('#main .pic').offsetHeight > 200")
    b = d.js(first)
    check("a picture above it does not push it down", abs(a - b) < 3, (a, b))
    check("while a picture is on its way its card says so, and then no more", "loading" in said and "loading" not in d.js(card), (said, d.js(card)))
    d.js("window.Then = Date; Date = class extends Then { constructor(...a) { if (a.length) super(...a); else super(Then.now() + 864e5); } }; 1")
    got = d.until("[...V.msgs.querySelectorAll('.day')].at(-1).textContent === 'Yesterday'", 10)
    check("after midnight, Today is Yesterday", got, d.js("[...V.msgs.querySelectorAll('.day')].map(x => x.textContent)"))


def begun(d):
    """A new conversation, and files dropped or pasted."""
    club, near = d.new("club"), d.new("near")
    d.letter("heron", near, "over here")
    d.open()
    d.until("!!%s" % d.row(near))
    d.click("document.getElementById('new')")
    d.type("heron, basil, nobody.here")
    d.chrome.write("shall we meet?")
    d.thread(near, "over here")
    d.click("document.getElementById('new')")
    got = d.js("[document.querySelector('#main .to').value, document.querySelector('#main textarea').value]")
    check("a conversation that was begun is there when one comes back", got == ["heron, basil, nobody.here", "shall we meet?"], got)
    d.js("document.querySelector('#main .to').value = 'heron, basil, nobody.here'; document.querySelector('#main textarea').value = 'shall we meet?'; "
         "document.querySelector('#main .rname').value = %s; window.alerts = 0; alert = () => alerts++; window.real = call; window.no = 1; "
         "call = (p, b, l) => p === '/ui/api/messages' && b && no-- > 0 ? Promise.reject(new Error('not now')) : real(p, b, l); 1" % json.dumps(club))
    send, note = "document.querySelector('#main .compose .btn')", "document.querySelector('#main .note').innerText"
    d.click(send)
    d.until("%s.includes('not now')" % note)
    d.click(send)
    check("a group whose first letter did not go out gets it the second time", d.until("S.cur === %s && V.msgs.innerText.includes('shall we meet?')" % json.dumps("moss/" + club), 15), d.js(note))
    check("who is missing stands in the page", d.js("[alerts, %s]" % note) == [0, "Not on this network yet, so without this letter: nobody.here"], d.js("[alerts, %s]" % note))
    d.thread(near, "over here")
    d.js("window.bring = (kind, at, more) => { const t = new DataTransfer(); t.items.add(new File(['x'], 'dropped.txt')); for (const [k, v] of more || []) t.setData(k, v); "
         "const e = kind === 'paste' ? new ClipboardEvent(kind, { clipboardData: t, bubbles: true, cancelable: true }) : new DragEvent(kind, { dataTransfer: t, bubbles: true, cancelable: true }); "
         "at.dispatchEvent(e); return [e.defaultPrevented, document.querySelectorAll('#main .chip').length]; }; 1")
    got = d.js("bring('drop', listEl)")
    check("a file dropped beside the thread does not take the page away", got == [True, 0], got)
    got = d.js("bring('drop', V.scroll)")
    check("on the thread it goes to the letter", got == [True, 1], got)
    got = d.js("bring('paste', V.c.ta, [['text/html', '<b>1</b>'], ['text/plain', '1']])")
    check("cells copied from a table are pasted as text, not as a picture of them", got == [False, 1], got)
    got = d.js("bring('paste', V.c.ta)")
    check("a copied picture is pasted as a file", got == [True, 2], got)
    d.js("[1, 2].forEach(() => document.querySelector('#main .chip button').click()); 1")
    d.click("document.getElementById('new')")
    got = d.js("bring('drop', document.querySelector('#main .blank'))")
    check("in a new conversation, too", got == [True, 1], got)
    d.js("document.querySelector('#main .chip button').click(); 1")


def asks_somebody(d):
    """"Waiting on you" stands only where somebody asks something, as `currents whoami` counts; who left is gone; no keys."""
    asks, tells, answered, asked = d.new("asks"), d.new("tells"), d.new("answered"), d.new("asked")
    d.letter("heron", asks, "are the beans in?")
    d.letter("heron", tells, "the beans are in")
    d.letter("heron", answered, "tea or soup?")
    d.cl("moss", "send", "--to", "heron", "--thread", answered, "soup")
    d.cl("moss", "send", "--to", "heron", "--thread", asked, "which soup?")
    d.letter("basil", d.new("key"), "joined with your invite (node ed25519:%s)" % ("Ab-_" * 11)[:43])
    club = d.new("choir")
    d.cl("moss", "current", "new", club, "@heron", "@basil")
    d.cl("heron", "current", "accept", "moss/" + club)
    d.cl("heron", "current", "send", "moss/" + club, "la la")
    d.cl("heron", "current", "leave", "moss/" + club)
    d.open()
    d.until("!!%s && !!%s" % (d.row(asks), d.row(club)))
    says = lambda name: d.js("(%s.querySelector('.wait') || { innerText: '' }).innerText" % d.row(name))  # noqa: E731
    got = [says(t) for t in (asks, tells, answered, asked)]
    check("a question waits on moss, a statement and an answered one do not, moss's own waits on heron", got == ["Waiting on you", "", "", "Waiting on heron"], got)
    d.thread(d.new("key"), "joined")
    got = d.js("[V.msgs.querySelector('.text').innerText.trim(), %s.querySelector('.s').innerText]" % d.row(d.new("key")))
    check("somebody has joined, without the key of their computer", got == ["joined with your invite", "basil: joined with your invite"], got)
    d.thread(club, "la la")
    got = d.js("[V.head.querySelector('.title span, .title .sub').innerText, V.head.querySelectorAll('.av').length, %s.querySelector('.p').innerText]" % d.row(club))
    check("who has left stands neither at the top nor in the list", all("heron" not in x for x in (got[0], got[2])) and got[1] == 2, got)
    check("what the node says itself is called that", d.until("/notices? of this node/.test(document.querySelector('.alerts').textContent)", 3), d.js("alertsEl.textContent"))
    check("no line says who vouched for computers", "vouched" not in d.js("listEl.innerText"))


def as_in_safari(d):
    """Safari gives a button that the mouse pressed no focus; a file that was opened so still gives it back there."""
    seed = os.path.join(d.work, "seed.txt")
    with open(seed, "w", encoding="utf-8") as f:
        f.write("beans")
    d.cl("heron", "send", "--to", "moss", "--thread", d.new("safari"), "see this", "--file", seed)
    d.open()
    d.thread(d.new("safari"), "see this")
    d.js("document.addEventListener('mousedown', ev => ev.preventDefault(), true); document.activeElement.blur(); 1")
    d.click("document.querySelector('#main .fcard')")
    d.until("!!document.querySelector('.reader')")
    d.key("Escape", 27)
    got = d.js("[!document.querySelector('.reader'), document.activeElement.className]")
    check("after a file is closed the focus is on what opened it", got == [True, "fcard"], got)


def quiet_links(d):
    """A link in a letter has its address only from when it is pressed; mouse and keyboard then open it."""
    d.letter("heron", d.new("links"), "[the garden](https://garden.example/a) and " + " and ".join("https://garden.example/" + x for x in "bcd"))
    d.open()
    d.thread(d.new("links"), "the garden")
    d.js("window.went = []; document.addEventListener('click', ev => { const a = ev.target.closest('.text a'); "
         "if (a && !ev.defaultPrevented) { went.push([a.href, a.target, a.rel]); ev.preventDefault(); } }); 1")
    links = "V.msgs.querySelectorAll('.text a')"
    got = d.js("[...%s].map(a => [a.hasAttribute('href'), a.getAttribute('role'), a.tabIndex, a.textContent])" % links)
    check("a link says where it goes, and has no address yet", got == [[False, "link", 0, "the garden (https://garden.example/a)"],
                                                                                 *([False, "link", 0, "https://garden.example/" + x] for x in "bcd")], got)
    d.click(links + "[0]")
    d.js("%s[1].focus()" % links)
    d.key("Enter", 13, text="\r")
    d.js("%s[2].click()" % links)
    got = d.js("(() => { const a = %s[3]; a.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })); return a.href; })()" % links)
    check("its menu has the address to copy", got == "https://garden.example/d", got)
    got = d.js("went")
    check("pressed, by mouse, by Enter and by a screen reader, it opens once",
          got == [["https://garden.example/" + x, "_blank", "noopener noreferrer"] for x in "abc"], got)


def a_no_is_heard(d):
    """Where nothing can be marked as read (ui_listen answers 404), the page asks once; where the node was away, again."""
    d.letter("heron", d.new("read"), "the kettle is on")
    d.open()
    d.js("V && closeCurrent(); S.readAt = ''; window.marks = 0; window.busy = false; window.real = call; call = (p, b, l) => p !== '/ui/api/read' ? real(p, b, l) : "
         "(marks++, busy ? Promise.reject(Object.assign(new Error('busy'), { status: 503 })) : real('/ui/api/nothing', b, l)); 1")
    d.thread(d.new("read"), "the kettle")
    d.until("marks > 0")
    time.sleep(8)
    got = d.js("marks")
    check("a thread that can't be marked as read is asked about once", got == 1, got)
    d.js("busy = true; V && closeCurrent(); S.readAt = ''; 1")
    d.thread(d.new("read"), "the kettle")
    check("one the node was too busy for is tried again", d.until("marks >= 3", 15), d.js("marks"))


def in_time(ordinary, now, play):
    """PLAY(the time of an ordinary letter) -> (whether it kept to its limit, what it took). ORDINARY was measured minutes ago, and a machine
    with other work is slower by now: what is over the limit is played up to twice more, each time right after an ordinary letter (NOW).
    It is too slow only if it is over both times."""
    said = []
    for yard in (lambda: ordinary, now, now):
        ok, took = play(yard())
        said.append(took)
        if ok:
            break
    return ok, "; again: ".join(said)


def not_held_up(d):
    """No letter and no file makes the browser stand still while it lays it out: 100,000 characters of each, beside an ordinary letter."""
    d.letter("heron", d.new("long"), "a place to try")
    d.open()
    d.thread(d.new("long"), "a place")
    d.js("window.lay = (s, how) => { const t = performance.now(), box = how(s); box.classList.add('text'); V.msgs.append(box); box.getBoundingClientRect(); V.scroll.scrollHeight; "
         "return [performance.now() - t, box]; }; window.took = (s, how) => { const [ms, box] = lay(s, how); box.remove(); return ms; }; "
         "window.asLetter = s => { const x = el('div'); renderText(x, s); return x; }; window.asTable = s => csvTable(s, ','); 1")
    best = lambda text, how="asLetter": min(d.js("took(%s, %s)" % (text, how)) for _ in range(2))  # noqa: E731
    letter = "'The beans are up, all of them. '.repeat(3200)"
    now = lambda: best(letter)  # noqa: E731
    ordinary = now()

    def row(text, how, steps=False):
        def play(ordinary):
            some = best(text.replace("N", "25000"), how)
            all_ = best(text.replace("N", "100000"), how) if some < 20 * ordinary + 500 else None
            # 20,000 steps are 20,000 rows, which take a slow Mac 2 to 3 s: there it counts that the time grows with the length alone.
            rows = steps and all_ is not None and all_ < min(6 * some, 5000)
            return all_ is not None and all_ < 20 * ordinary + 500 or rows, "%s ms, a quarter of it %d ms, an ordinary letter %d ms" % (all_ and round(all_), some, ordinary)
        return play

    # The yardstick itself: on a machine that got slower meanwhile nothing is red, and what is slow is, on any machine.
    clock = iter([300, 310])
    check("a machine that got twice as slow is not taken for a slow page", in_time(149, lambda: next(clock), lambda o: (4690 < 20 * o + 500, "%d" % o)) == (True, "149; again: 300"))
    clock = iter([149, 160])
    check("what is over the limit beside an ordinary letter, twice, is too slow", in_time(149, lambda: next(clock), lambda o: (4690 < 20 * o + 500, "%d" % o)) == (False, "149; again: 149; again: 160"))
    # A tenth of the letter is the yardstick for this one, which takes three times its limit or more: that costs seconds, not a minute.
    short = letter.replace("3200", "320")
    d.js("window.asSlow = s => { for (let i = 0; i < s.length / 1000; i++) took(%s, asLetter); const end = performance.now() + s.length / 66; while (performance.now() < end) ; return asLetter('a'); }; 1" % short)
    ok, took = in_time(best(short), lambda: best(short), row("'a'.repeat(N)", "asSlow"))
    check("a row made slow on purpose is found", not ok and took.count("again") == 2, took)
    both, arabic = "'a\\u05d0'.repeat(N / 2)", "'\\u0627\\u0628\\u062a\\u062b '.repeat(N / 5)"
    # A quarter of the length first: what is slow as it was once would hold up the test, too.
    for what, text, how in (
            ("a row of bars", "'| a |\\n|---|\\n' + '|'.repeat(N)", "asLetter"), ("a table's head of bars", "'|'.repeat(N / 2) + '\\n|--|\\n'", "asLetter"),
            ("code marks", "'`a` '.repeat(N / 4)", "asLetter"), ("numbered steps", "'1. a\\n'.repeat(N / 5)", "asLetter"),
            ("Hebrew and English in turns", both, "asLetter"), ("Arabic", arabic, "asLetter"), ("the same in code", "'```\\n' + " + both + " + '\\n```'", "asLetter"),
            ("the same in bold", "'**' + " + both + " + '**'", "asLetter"), ("the same in a cell", "'| a |\\n|---|\\n| ' + " + both + " + ' |'", "asLetter"),
            ("all of it in turns", "('**a** `b` http://c.example \\u05d0 a \\u05d1\\n| x | y |\\n|--|--|\\n| 1 | \\u05d0 |\\n1. a\\n- b\\n> c\\n\\n').repeat(N / 77)", "asLetter"),
            ("Chinese characters with blanks", "'\\u6f22 '.repeat(N / 2)", "asLetter"), ("Japanese", "'\\u6f22\\u5b57\\u306e\\u6587\\u7ae0\\u3067\\u3059\\u3002'.repeat(N / 8)", "asLetter"),
            ("mathematical signs with blanks", "'\\u2200 '.repeat(N / 2)", "asLetter"), ("emoji with blanks", "'\\u{1f600} '.repeat(N / 3)", "asLetter"),
            ("letters no font of the page has", "'\\u014b \\u0180 \\u0080 '.repeat(N / 6)", "asLetter"), ("emoji in a cell", "'a\\n' + '\\u{1f600} '.repeat(N / 3)", "asTable"),
            ("Thai", "'\\u0e01\\u0e34\\u0e19\\u0e02\\u0e49\\u0e32\\u0e27'.repeat(N / 7)", "asLetter"), ("Chinese characters in a cell", "'\\u6f22 '.repeat(N / 2)", "asTable"),
            ("a table file's row", "','.repeat(N)", "asTable"), ("a table file's cell in turns", both, "asTable"), ("a text file's line in turns", both, "sourceView"),
            ("an HTML file's row", "'<table><tr>' + '<td>a</td>'.repeat(N / 10)", "htmlView"), ("an HTML file's paragraph in turns", "'<p>' + " + both, "htmlView"),
            ("an HTML file's bold words in turns", "'<p>' + '\\u05d0a <b>a</b>'.repeat(N / 11)", "htmlView"),
            ("an HTML file's cell over the row's width in turns", "'<table><tr>' + '<td>a</td>'.repeat(100) + '<td>' + " + both, "htmlView"),
            ("an HTML file's link in turns in a bold word", "'<p><b><a href=\"https://garden.example/' + " + both + " + '\">a</a></b>'", "htmlView"),
            ("an HTML file's picture's words in turns in a bold word", "'<table><tr><td><b><img alt=\"' + " + both + " + '\"></b>'", "htmlView"),
            ("an HTML file's marks in marks", "'<b><i>'.repeat(250) + " + both, "htmlView")):
        check("%s of 100,000 characters does not hold the page up" % what, *in_time(ordinary, now, row(text, how, what == "numbered steps")))
    got = d.js("(() => { const x = asLetter('| a | b |\\n|---|---|\\n| 1 | 2 | 3 | 4 |\\n\\n' + Array.from({ length: 700 }, (_, i) => (i + 1) + '. step').join('\\n')); "
               "return [[...x.querySelectorAll('td')].map(c => c.textContent), [...x.querySelectorAll('li')].every((l, i) => l.value === i + 1), x.querySelectorAll('li').length]; })()")
    check("what is over a table's width stays readable, and the steps count on", got == [["1", "2 | 3 | 4"], True, 700], got)
    # An honest long letter looks as before: nothing is plain in it, cut, or in parts.
    got = d.js("['| ' + 'c | '.repeat(20) + '\\n|' + '--|'.repeat(20) + '\\n' + ('| ' + '12 | '.repeat(20) + '\\n').repeat(300), '```\\n' + 'a line of a log\\n'.repeat(5000) + '```', "
               "'The beans are up. '.repeat(5000), '\\u05d0\\u05d1 '.repeat(1300)].map(s => { const x = asLetter(s); return [x.querySelectorAll('.over, .part').length, x.querySelectorAll('td').length]; })")
    check("a large table, a long log, long prose and a Hebrew letter are laid out as ever", got == [[0, 6000], [0, 0], [0, 0], [0, 0]], got)
    got = d.js("(() => { const row = (c, n) => ('| ' + c + ' ').repeat(n) + '|\\n', table = (c, n, k) => row('c', n) + row('--', n) + row(c, n).repeat(k), "
               "all = asLetter(table('`12`', 20, 300)), bold = asLetter(table('**' + '\\u05d0a '.repeat(1000) + '**', 2, 1)), page = htmlView('<table><tr><td><b>' + '\\u05d0a '.repeat(1000) + '</b></td></tr></table>'); "
               "return [all.querySelectorAll('code').length, all.querySelectorAll('.over').length, bold.querySelectorAll('strong').length, page.querySelectorAll('strong, b').length]; })()")
    check("a mark in each of 6,000 cells is shown, and a long bold one in a cell is laid out in parts", got == [6000, 0, 0, 0], got)
    got = d.js("(() => { const x = asLetter('`a` '.repeat(4000)); return [x.querySelectorAll('code').length, (x.querySelector('.over') || {}).textContent || '', x.lastChild.textContent.match(/a/g).length]; })()")
    check("after very many marks it goes on as plain text, says so, and nothing is lost", got[0] == 3000 and "plain text" in got[1] and got[2] == 4000, got)
    got = d.js("(() => { const s = ('\\u05d0\\u05d1\\u05d2 one two. ').repeat(900) + '\\nand here it is English ' + 'word \\u05d0. '.repeat(900) + 'https://garden.example/a and on', x = lay(s, asLetter)[1], p = [...x.querySelectorAll('.part')], "
               "r = getSelection(); r.selectAllChildren(x); const copied = r.toString().replace(/\\s+/g, ' ').trim(); r.removeAllRanges(); const way = e => { const g = document.createRange(); g.selectNodeContents(e); "
               "const b = [...g.getClientRects()], q = e.getBoundingClientRect(), low = Math.max(...b.map(z => z.bottom)), z = b.filter(z => z.bottom > low - 5); "
               "return Math.min(...z.map(z => z.left)) - q.left < 2 ? 'ltr' : q.right - Math.max(...z.map(z => z.right)) < 2 ? 'rtl' : '?'; }; const out = [p.length > 3, x.textContent === s, copied === s.replace(/\\s+/g, ' ').trim(), "
               "p.map(way).join(' '), x.querySelectorAll('[role=link], a').length, Math.max(...p.map(e => e.textContent.length))]; x.remove(); return out; })()")
    check("long Hebrew is laid out in parts, each in its line's direction, and copied whole", got[:3] == [True, True, True] and re.fullmatch("(rtl ?)+(ltr ?)+", got[3]) and got[4] == 1 and got[5] <= 4000, got)
    got = d.js("(() => { const s = '\\u6f22\\u5b57\\u306e\\u6587\\u7ae0\\u3067\\u3059\\u3002'.repeat(2000), x = asLetter(s), p = [...x.querySelectorAll('.part')]; return [p.length, x.textContent === s, p.every(e => e.textContent.endsWith('\\u3002'))]; })()")
    check("long Japanese is laid out in parts, each to the end of a sentence, and whole", got == [4, True, True], got)
    # The whole length of a file, 500 marks in one another round it.
    file = "'<b><i>'.repeat(250) + '%s '.repeat(%d)"
    for what, sign, times in (("Chinese", "\\u6f22", 245000), ("emoji", "\\u{1f600}", 163000)):
        def play(ordinary):
            some = best(file % (sign, times // 10), "htmlView")
            all_, plain_ = (best(file % (c, times), "htmlView") if some < 20 * ordinary + 500 else None for c in (sign, "a"))
            return all_ is not None and all_ < 20 * plain_ + 1500, "%s ms, in English %s ms, a tenth of it %d ms" % (all_ and round(all_), plain_ and round(plain_), some)
        check("an HTML file of 490,000 characters, %s in 500 marks, does not hold the page up" % what, *in_time(ordinary, now, play))
    got = d.js("(() => { const ten = ('The beans are up, all of them. '.repeat(64) + '\\u{1f331} ').repeat(10), parts = s => asLetter(s).querySelectorAll('.part').length; "
               "return [ten.length, parts(ten), parts('w\\u0119\\u017cszy, \\u201e\\u017c\\u00f3\\u0142ty\\u201d \\u2013 ko\\u0144. '.repeat(1000)), parts('The beans \\u2192 up. '.repeat(499)), parts('The beans \\u2192 up. '.repeat(501))]; })()")
    check("a long English letter with ten emoji is one block, and Polish, too", got[0] > 19000 and got[1:4] == [0, 0, 0] and got[4] > 1, got)
    got = d.js("(() => { const flag = '\\u{1f3f4}\\u{e0067}\\u{e0062}\\u{e0065}\\u{e006e}\\u{e0067}\\u{e007f}', out = []; for (const [words, line, name] of [['\\tx', '\\tx'], [flag + '!', flag + '!'], "
               "['\\u{1f3f4}\\u{e006f}\\u{e0062}\\u{e007f}', '\\u{1f3f4}'], ['\\u{845b}\\u{e0100}', '\\u{845b}\\u{e0100}'], ['\\u05d0!\\u200f\\u200e \\u05d1', '\\u05d0!\\u200f \\u05d1'], ['no\\u200f such', 'no such'], "
               "['\\u05d0\\u202e\\u05d1\\u200b', '\\u05d0\\u202e\\u05d1\\u202c', '\\u05d0\\u05d1'], ['\\u2066a\\n\\u202eb\\u202c', '\\u2066a\\u2069\\n\\u202eb\\u202c', 'a\\nb'], ['\\u{e0069}', '']]) "
               "if (written(words) !== line || shown(words) !== (name ?? line) || (line && asLetter('`' + words.split('\\n').pop() + '`').textContent !== line.split('\\n').pop())"
               " || (line && brief(plain('a' + words)).textContent !== ('a' + line).replace(/\\s+/g, ' ').trim())) out.push([words, written(words), shown(words)]); return out; })()")
    check("a flag's letters, a kanji's variant, a direction mark and what turns the text stay in a letter; hidden text doesn't, and a name keeps nothing that turns it", got == [], got)
    # Where no sentence, blank or line ends, a cut is still between two whole characters, and nothing is copied that was not there.
    got = d.js("(() => { const signs = new Intl.Segmenter(undefined, { granularity: 'grapheme' }), out = []; "
               "for (const [what, one] of Object.entries({ thai: '\\u0e01\\u0e34\\u0e19\\u0e02\\u0e49\\u0e32\\u0e27', hindi: '\\u0915\\u094d\\u0937\\u093f\\u0928\\u0940', tamil: '\\u0ba8\\u0bbf\\u0b95\\u0bcd', family: '\\u05d0\\u{1f469}\\u200d\\u{1f33e}', "
               "flags: '\\u05d0\\u{1f1ef}\\u{1f1f5}\\u{1f1ef}\\u{1f1f5}', skin: '\\u05d0\\u{1f44d}\\u{1f3fd}', rare: '\\u{20000}\\u{20001}', accents: '\\u05d0e\\u0301\\u0323' })) "
               "for (const before of ['', 'x', 'xy', 'xyz']) { const s = before + one.repeat(9000 / one.length), x = asLetter(s), p = [...x.querySelectorAll('.part')], ends = new Set([...signs.segment(s)].map(c => c.index)); let at = 0; "
               "const whole = p.every(e => { const ok = !at || ends.has(at); at += e.textContent.length; return ok; }); if (p.length < 3 || at !== s.length || x.textContent !== s || !whole) out.push(what + ' after ' + before.length); } return out; })()")
    check("a cut leaves each character whole, with its signs", got == [], got)
    # And each of these at every place of the first cut: nothing is cut between its first sign and its last.
    got = d.js("(() => { const out = []; for (const one of ['\\u0e04\\u0e33', '\\u0e40\\u0e01', '\\u0ec0\\u0e81', '\\u0915\\u094d\\u0937', '\\u0938\\u094d\\u0924\\u094d\\u0930\\u0940', '\\u1780\\u17d2\\u1781', "
               "'\\u{1f468}\\u200d\\u{1f469}\\u200d\\u{1f467}\\u200d\\u{1f466}', '\\u{1f44b}\\u{1f3fd}', '\\u{1f1fa}\\u{1f1f8}', '\\u1112\\u1161\\u11ab', '\\u06001', '\\u6f22\\u{e0100}', '\\u2764\\ufe0f']) "
               "for (let k = 0; k <= one.length; k++) { const s = '\\u05d0'.repeat(4000 - k) + one + '\\u05d0'.repeat(3000); let at = 0; "
               "for (const e of asLetter(s).querySelectorAll('.part')) { if (at > 4000 - k && at < 4000 - k + one.length) out.push([one, k]); at += e.textContent.length; } if (at !== s.length) out.push([one, 'lost', at, s.length]); } return out; })()")
    check("also a vowel before its letter, joined letters, families and flags, at every place of a cut", got == [], got)
    got = d.js("(() => { const s = '\\u0915\\u094d\\u0937 \\u0928\\u0964 '.repeat(2000), p = [...asLetter(s).querySelectorAll('.part')]; return [p.length > 2, p.every(e => e.textContent.endsWith('\\u0964 '))]; })()")
    check("Hindi is cut at the end of a sentence", got == [True, True], got)
    got = d.js("(() => { const he = '\\u05d0\\u05d1\\u05d2 one two. ', copy = x => { const r = getSelection(); r.selectAllChildren(x); const s = r.toString(); r.removeAllRanges(); return s; }, "
               "ways = { paragraph: s => asLetter(s), code: s => asLetter('```\\n' + s + '\\n```'), item: s => asLetter('- ' + s), cell: s => asTable('a\\n' + s), html: s => htmlView('<p>' + s), source: s => sourceView(s) }, out = []; "
               "for (const k in ways) for (const [n, s] of ['x' + he.repeat(900) + 'end', '\\u0e01\\u0e34\\u0e19\\u0e02\\u0e49\\u0e32\\u0e27'.repeat(1500)].entries()) { const x = lay(s, ways[k])[1], p = [...x.querySelectorAll('.part')].map(e => e.getBoundingClientRect()); "
               "if (p.length < 3 || !copy(x).replace(/\\n$/, '').endsWith(s)) out.push([k, n, 'copied']); if (p.some((b, i) => i && b.top < p[i - 1].bottom - 1)) out.push([k, n, 'beside each other']); x.remove(); } return out; })()")
    check("copied, a text laid out in parts is the letter's own, and no part stands on another", got == [], got)
    got = d.js("(() => { const s = '\\u05d0a '.repeat(3000), x = htmlView('<table><tr>' + '<td>b</td>'.repeat(99) + '<td>' + s + '</td><td>' + s + '</td></tr></table>'), c = x.querySelectorAll('td'), p = [...c[99].querySelectorAll('.part')]; "
               "return [c.length, c[99].textContent.trim() === (s + ' | ' + s).trim(), Math.max(...p.map(e => e.textContent.length)), x.querySelectorAll('.part .part').length, p.map(e => e.textContent).join('') === c[99].textContent]; })()")
    check("cells over a row's width are laid out in parts, once, and nothing is lost", got == [100, True, got[2], 0, True] and got[2] <= 2000, got)
    got = d.js("(() => { const x = asTable((','.repeat(99) + '\\n').repeat(1500)); return [x.querySelectorAll('tr').length, x.querySelector('.cut').textContent]; })()")
    check("of a very large table file it shows the first rows, and says so", got[0] == 1000 and got[1].startswith("The first 1000 rows. 500 more rows are"), got)
    got = d.js("[sourceView('a'.repeat(700000)), asTable('a'.repeat(700000)), htmlView('<p>' + 'a'.repeat(700000)), sourceView('a\\n'.repeat(300000))].map(x => (x.querySelector('.cut') || {}).textContent || '')")
    check("one very long line of a file ends, too, and it says so", all(g.startswith("The first 500000 characters. 20000") for g in got[:2]) and got[2].startswith("The first 500000 characters.")
          and got[3].startswith("The first 20000 lines. 280000 more lines"), got)
    big = os.path.join(d.work, "big.md")
    with open(big, "w", encoding="utf-8") as f:
        f.write("# Beds\n\n" + "beans\n\n" * 100000)
    d.cl("heron", "send", "--to", "moss", "--thread", d.new("long"), "a long file", "--file", big)
    card = "[...document.querySelectorAll('#main .fcard')].find(c => c.innerText.includes('big.md'))"
    d.until("!!" + card)
    d.click(card)
    d.until("!!document.querySelector('.reader h3')")
    got = d.js("[(document.querySelector('.reader .cut') || {}).textContent || '', document.querySelectorAll('.reader p').length]")
    check("of a very long markdown file, too", got[0].startswith("The first 499") and got[1] < 75000, got)


def in_a_long_thread(d):
    """Where the new letters begin, the way to an old one and back, and a thread that was open before."""
    long, other = d.new("ages"), d.new("aside")
    d.letter("basil", other, "a short aside")
    out = d.cl("heron", "send", "--to", "moss", "--thread", long, "the very first letter")[1]
    first = re.search(r"sent (\w{8}) ", out).group(1)
    for i in range(12):
        d.letter("basil" if i % 2 else "heron", long, "\n\n".join("part %d of old letter %d" % (k, i) for k in range(6)))
    d.open()
    d.thread(long, "old letter 11")
    d.until("(S.currents.find(r => r.id === S.cur) || {}).unread === 0")
    d.thread(other, "a short aside")
    d.until("S.currents.every(r => !r.unread || r.id !== %s)" % json.dumps(long))
    d.js("HELD.clear(); 1")
    rc, out = d.cl("heron", "reply", first, "about the first one, again")
    check("heron answers the first letter", rc == 0, out[-200:])
    d.letter("basil", long, "the news of today")
    d.until("(S.currents.find(r => r.id === %s) || {}).unread === 2" % json.dumps(long), 20)
    d.js("window.real = call; call = (p, b, l) => real(p.replace(/limit=(200|60|100)\\b/, 'limit=4'), b, l); 1")
    d.thread(long, "the news of today")
    got = d.js("[...V.msgs.querySelectorAll('.since')].map(e => [e.textContent, e.closest('.msg').innerText.includes('the news of today')])")
    check("a line stands where the new letters begin", got == [["New from here", True]], got)
    d.letter("heron", long, "do you still have it?")
    d.until("V.msgs.innerText.includes('do you still have it?')", 20)
    # Its place, as a quote or a letter that was found gives it. Counted back from the list's last letter it was wrong as soon as the list had the newest.
    d.js("window.place = 0; call('/ui/api/messages?' + qs({ current: S.cur, limit: 50 })).then(r => { place = (r.j.messages.find(m => m.id === %s) || {}).seq; }); 1" % json.dumps(first))
    check("the node says where the first letter stands", d.until("place > 0"), d.js("place"))
    d.js("window.ask = S.msgs.find(m => m.text === 'do you still have it?'); jumpTo(%s, place); 1" % json.dumps(first))
    got = d.until("(() => { const n = document.querySelector('.here'); if (!n || !n.innerText.includes('the very first letter')) return false; const b = n.getBoundingClientRect(); return b.top > 0 && b.bottom < innerHeight; })()", 12)
    check("an old letter is found with one press, and is in sight", got, d.js("[S.msgs.map(m => m.text.slice(0, 20)), V.said.textContent]"))
    check("and those that came after it follow", d.js("!V.later.hidden && !S.tail"))
    d.click("V.later")
    check("one press after the other", d.until("V.msgs.innerText.includes('old letter 4')", 10), d.js("S.msgs.map(m => m.text.slice(0, 24))"))
    check("the way back is there, and says where it goes", d.js("!V.way.hidden && V.way.textContent") == "To the newest", d.js("V.way.textContent"))
    d.click("V.way")
    # V.tall: the view, which is a new one now, has been laid out.
    check("and leads to the end", d.until("S.tail && V.pinned && V.tall && V.msgs.innerText.includes('do you still have it?')", 10))
    d.js("V.tall = undefined; V.scroll.scrollTop = 0; 1")
    check("who scrolls up right after it was opened, before its height was measured, stays there", d.until("!V.pinned", 5))
    d.js("V.tall = V.scroll.clientHeight; V.scroll.scrollTop = V.scroll.scrollHeight; 1")
    check("and at the end follows it again", d.until("V.pinned", 5))
    d.js("call = real; 1")
    d.js("V.scroll.scrollTop = 0; 1")
    time.sleep(0.3)
    d.letter("basil", long, "one more for the end")
    got = d.until("V.way.textContent === 'New messages below' && !V.way.hidden", 20)
    check("who reads further up is told of a new letter below, and nothing moves", got and d.js("V.scroll.scrollTop") == 0, d.js("[V.way.textContent, V.scroll.scrollTop]"))
    d.click("V.way")
    check("and gets to it", d.until("(() => { const n = document.querySelector('.here'); return !!n && n.innerText.includes('one more for the end') && V.way.hidden; })()", 5), d.js("V.way.textContent"))
    d.thread(other, "a short aside")
    d.click(d.row(long))
    check("a thread that was open before is there at once", d.js("S.loaded && V.msgs.innerText.includes('one more for the end')"))
    d.letter("heron", long, "while you looked")
    check("and gets what comes", d.until("V.msgs.innerText.includes('while you looked')", 15))
    got = d.js("(() => { const old = S.msgs.slice(), at = S.maxSeq; for (let i = 0; i < 900; i++) { const m = Object.assign({}, old[0], { env: 'x' + i, id: 'x' + i, seq: at, ts: new Date(Date.parse(old[0].ts) - 1e6 + i).toISOString(), text: 'n' + i, "
               "reply_to: null, quote: null, order_ts: null, files: [] }); S.byEnv.set(m.env, m); } S.msgs = displayOrder([...S.byEnv.values()]); V.pinned = true; const had = S.msgs.length; trim(); sync(); "
               "return [had > 900, S.msgs.length, V.msgs.querySelectorAll('.msg').length, S.more, S.msgs[S.msgs.length - 1].text]; })()")
    check("who follows a thread all day has its last letters here, not all", got[0] and 400 <= got[1] < 420 and got[2] == got[1] and got[3] is True and got[4] == "while you looked", got)


def rows_keep_still(d):
    """While somebody is about to choose a thread, the rows stay where they are."""
    a, b = d.new("early"), d.new("late")
    d.letter("heron", a, "came first")
    d.letter("heron", b, "came second")
    d.open()
    d.until("!!%s && !!%s" % (d.row(a), d.row(b)))
    top = "%s.getBoundingClientRect().top"
    order = "[...document.querySelectorAll('#list .conv .n')].map(n => n.textContent).filter(n => %s.includes(n))" % json.dumps([a, b])
    check("the newest thread stands first", d.js(order) == [b, a], d.js(order))
    x, y = d.js("(() => { const r = %s.getBoundingClientRect(); return [r.left + 50, r.top + 10]; })()" % d.row(b))
    d.js("window.passing = setInterval(() => listEl.dispatchEvent(new PointerEvent('pointermove')), 500); 1")
    d.letter("basil", a, "and now this is the newest")
    came = d.until("%s.innerText.includes('and now this')" % d.row(a), 20)
    check("a letter that comes in moves no row under the pointer", came and d.js(order) == [b, a], (came, d.js(order)))
    d.js("clearInterval(passing); 1")
    check("and when the pointer rests, the newest is first again", d.until(order + "[0] === " + json.dumps(a), 15), d.js("[%s, Date.now() - still, S.currents.map(r => r.id + ' ' + (r.last || {}).ts + ' ' + waitingOn(r))]" % order))


def closed_before_it_was_seen(d):
    """The browser tells which letters are in view a little later. By then the thread can be closed, or another one open."""
    one, two = d.new("shut"), d.new("next")
    d.letter("heron", one, "in view")
    d.letter("heron", two, "in the other")
    d.open(first="window.TOLD = []; { const Real = IntersectionObserver; window.IntersectionObserver = class extends Real { constructor(f, o) { super(f, o); TOLD.push(f); } }; }")
    d.until("!!%s && !!%s" % (d.row(one), d.row(two)))
    d.thread(one)
    # The report as the browser gives it, for the letter in ONE; the page's error, or none.
    d.js("window.LATE = TOLD.at(-1); window.IT = V.msgs.querySelector('.msg'); window.late = () => { try { LATE([{ isIntersecting: true, target: IT }]); return ''; } catch (e) { return String(e); } }; 1")
    d.js("closeCurrent(); 1")
    said = d.js("late()")
    check("a thread closed before the browser tells what was in view: no error", said == "", said)
    d.thread(two)
    env = d.js("(() => { const e = IT.dataset.env; S.unseen.add(e); return e; })()")
    said = d.js("late()")
    check("  and with another thread open it counts for nothing there", said == "" and d.js("S.unseen.delete(%s)" % json.dumps(env)) is True, said)


def pressed_while_it_changes(d):
    """What the node answers between press and release takes no click away: neither in the list nor in the head of a thread."""
    town, field = d.new("press"), d.new("other")
    d.letter("heron", town, "the first one", d.file("press.txt", "a line\n"))
    d.letter("heron", field, "beside it")
    d.open()
    d.until("!!%s && !!%s" % (d.row(town), d.row(field)))
    # An answer of the node at HOLD.path that has HOLD.text waits until the test lets it in.
    d.js("(() => { const real = exchange; window.HOLD = {}; exchange = async q => { const out = await real(q), h = HOLD; "
         "if (h.path && q.path.startsWith(h.path) && td.decode(out.data).includes(h.text)) { h.path = ''; await new Promise(go => { h.go = go; }); } return out; }; return 1; })()")
    mouse = lambda kind: lambda at: d.chrome.call("Input.dispatchMouseEvent", d.chrome.session, type=kind, x=at[0], y=at[1], button="left", clickCount=1)
    touch = lambda kind: lambda at: d.chrome.call("Input.dispatchTouchEvent", d.chrome.session, type=kind, touchPoints=[{"x": at[0], "y": at[1]}] if kind == "touchStart" else [])
    space = lambda kind: lambda at: d.chrome.call("Input.dispatchKeyEvent", d.chrome.session, type=kind, key=" ", code="Space", windowsVirtualKeyCode=32,
                                                  **({"text": " "} if kind == "keyDown" else {}))
    ways = {"the mouse": (mouse("mousePressed"), mouse("mouseReleased")), "a finger": (touch("touchStart"), touch("touchEnd")), "the space bar": (space("keyDown"), space("keyUp"))}
    n = [0]

    def press(what, node, by, path, done):
        n[0] += 1
        text = "it came in between, %d." % n[0]
        d.js("HOLD = { path: %s, text: %s }; 1" % (json.dumps(path), json.dumps(text)))
        d.letter("heron", town, text, d.file("press%d.txt" % n[0], text))  # one with a file changes the head of the thread, too
        there = d.until("!!HOLD.go", 30)
        at = d.js("(() => { const n = %s; n.scrollIntoView({ block: 'center' }); n.focus(); const b = n.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()" % node)
        down, up = ways[by]
        down(at)
        d.js("HOLD.go(); 1")
        time.sleep(0.15)
        up(at)
        check("%s, pressed with %s while an answer comes in: it counts" % (what, by), there and d.until(done, 5), (there, d.js("[S.cur, document.getElementById('main').innerText.slice(0, 80)]")))
        check("  and what came in is shown then", d.until("document.getElementById('app').innerText.includes(%s)" % json.dumps(text), 20))
    for phone in (False, True):
        d.size(*(390, 700, True) if phone else ())
        for by in ("a finger",) if phone else ("the mouse", "the space bar"):
            d.js("(S.cur || fresh) && closeCurrent(); 1")
            # On the row's name, which is made anew with each letter.
            press("a thread in the list", d.row(town) + (".querySelector('.n')" if by != "the space bar" else ""), by, "/ui/api/currents", "S.loaded && V.head.innerText.includes(%s)" % json.dumps(town))
            d.js("S.cur || openCurrent(%s); 1" % json.dumps(town))  # so that the rest is looked at all the same
            d.until("S.loaded")
            if phone:
                press("Back", "document.querySelector('#main .back')", by, "/ui/api/messages?", "!S.cur")
            else:
                press("the files button above a thread", "document.querySelector('#main .filesbtn')", by, "/ui/api/messages?", "!!document.querySelector('.reader')")
                d.key("Escape", 27)
    d.size()
    # The page's own drawing waits, too, and every end of a press lets it go on, also one without a click.
    d.js("S.cur && closeCurrent(); 1")
    begin = "listEl.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, button: 0 }))"
    name = "S.names = { ...S.names, threads: { ...(S.names.threads || {}), [S.currents[0].id]: 'named %d' }}; renderList()"
    for i, (what, end) in enumerate((("the finger scrolls", "document.body.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true }))"), ("a menu opens", "document.body.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true }))"),
                                     ("it is let go elsewhere", "document.documentElement.dispatchEvent(new PointerEvent('pointerup', { bubbles: true }))"), ("the window is left", "dispatchEvent(new Event('blur'))"),
                                     ("something is chosen in Everyone", "whoEl.dispatchEvent(new Event('change', { bubbles: true }))"))):
        shown = "listEl.innerText.includes('named %d')" % i
        before = d.js("(() => { %s; %s; return %s; })()" % (begin, name % i, shown))
        d.js(end + "; 1")
        check("a press draws nothing in the list, and when %s it is drawn" % what, before is False and d.until(shown, 3), before)
    # The search field sends its change when a thread is pressed after typing: that is no end.
    d.js("S.names = { ...S.names, threads: {} }; renderList(); findEl.focus(); 1")
    d.chrome.call("Input.insertText", d.chrome.session, text="press")
    d.until("!!%s && !%s" % (d.row(town), d.row(field)))
    d.js("window.CHANGED = 0; findEl.addEventListener('change', () => { CHANGED++; }); 1")
    at = d.js("(() => { const b = %s.getBoundingClientRect(); return [b.x + b.width / 2, b.y + b.height / 2]; })()" % d.row(town))
    mouse("mousePressed")(at)
    time.sleep(0.15)
    held = d.js("[CHANGED, !!press]")
    mouse("mouseReleased")(at)
    check("a thread pressed right after typing in the search field stays pressed, and opens", held == [1, True] and d.until("S.cur && V.head.innerText.includes(%s)" % json.dumps(town), 5), held)
    d.js("closeCurrent(); findEl.value = ''; findEl.dispatchEvent(new Event('input', { bubbles: true })); 1")


def from_letter_to_letter(d):
    """With the keys alone: the letters are one stop, and the arrows go through them. Everybody in a current can be seen."""
    many = d.new("steps")
    for i in range(6):
        d.letter("basil" if i % 2 else "heron", many, "letter number %d" % i)
    d.open()
    d.thread(many, "letter number 5")
    got = d.js("[...V.msgs.querySelectorAll('.msg, .rep')].filter(e => e.tabIndex === 0).map(e => e.className.split(' ')[0])")
    check("for the Tab key the letters are one stop, with its Reply", got == ["msg", "rep"], got)
    d.js("V.c.ta.focus(); 1")
    d.key("Tab", 9, modifiers=8)
    for _ in range(4):
        if d.js("document.activeElement.classList.contains('msg')"):
            break
        d.key("Tab", 9, modifiers=8)
    said = "document.activeElement.innerText.match(/number \\d/)"
    check("Shift and Tab lead from the field to the last letter", d.js("(%s || [''])[0]" % said) == "number 5", d.js("document.activeElement.outerHTML.slice(0, 200)"))
    d.key("ArrowUp", 38)
    d.key("ArrowUp", 38)
    check("the arrows go from letter to letter", d.js("(%s || [''])[0]" % said) == "number 3", d.js("document.activeElement.innerText"))
    check("each says whose it is", d.js("document.activeElement.getAttribute('aria-label')").startswith("basil, "), d.js("document.activeElement.getAttribute('aria-label')"))
    d.key("Tab", 9)
    d.key("Enter", 13, text="\r")
    check("and the next stop is its Reply", d.until("V.c.replyTo === S.msgs.find(m => m.text === 'letter number 3').id", 3), d.js("document.activeElement.outerHTML.slice(0, 200)"))
    d.js("setReply(null); 1")
    d.js("everybody(Array.from({ length: 60 }, (_, i) => 'finch' + i)); 1")
    check("everybody in a current is in one list", d.js("document.querySelectorAll('.reader .folk li').length") == 60)
    d.key("Escape", 27)
    d.size(320, 640, True)
    got = d.js("(() => { const t = V.c.ta; return [getComputedStyle(t).whiteSpaceCollapse + ' ' + getComputedStyle(t).textWrapMode, t.scrollHeight <= t.clientHeight + 1]; })()")
    check("on a narrow screen the field's own words stay in one line", "nowrap" in got[0] and got[1], got)
    d.size()


def finds_letters(d):
    """The field above the list finds letters by their words, and leads to them."""
    place = d.new("tins")
    d.letter("heron", place, "The marrow seeds%s are in the blue tin." % d.mark)
    for i in range(3):
        d.letter("basil", place, "\n\n".join("part %d of filler %d" % (k, i) for k in range(12)))
    d.open()
    d.js("findEl.focus(); 1")
    d.type("marrow seeds%s" % d.mark)
    got = d.until("document.querySelectorAll('#list .hit').length === 1", 12)
    check("a letter is found by its words", got and "blue tin" in d.js("document.querySelector('#list .hit').innerText"), d.js("listEl.innerText")[:300])
    d.click("document.querySelector('#list .hit')")
    got = d.until("(() => { const n = document.querySelector('.here'); if (!n || !n.innerText.includes('blue tin')) return false; const b = n.getBoundingClientRect(); return b.top >= 0 && b.bottom <= innerHeight; })()", 12)
    check("and a press on it shows it in its thread", got, d.js("mainEl.innerText")[:200])
    d.js("findEl.value = 'no such words at all'; find(); 1")
    check("where nothing is found, it says so", d.until("listEl.innerText.includes('No letter has these words.')", 12), d.js("listEl.innerText")[:200])
    # Hits as the node gives them: one that stands beside a thread of the list, whose name it has, and two in threads that the list leaves out.
    d.js("window.real = call; call = async (...a) => a[0].startsWith('/ui/api/search?') ? { j: { more: false, hits: ['mail:' + S.cur, 'oldest', 'older'].map((t, i) => "
         "({ id: 'x' + i, seq: i + 1, ts: new Date().toISOString(), from: 'heron', thread: i ? t : S.cur, line: 'tin ' + i, ...(i ? {} : { shown_in: t }) })) } } : real(...a); "
         "findEl.value = 'tin'; find(); 1")
    got = d.until("listEl.innerText.includes('3 letters with these words are in threads that are not in this list.')", 12)
    check("a letter found in a thread that the list leaves out is told of, and none is put in a thread that only has its name",
          got and d.js("!document.querySelector('#list .hit') && !listEl.innerText.includes('No letter has')"), d.js("listEl.innerText")[:300])
    d.js("call = real; 1")
    d.js("findEl.value = ''; find(); 1")
    check("an empty field shows the threads alone", d.js("!document.querySelector('#list .hit') && !listEl.innerText.toLowerCase().includes('in letters')"))


def where_from(d):
    """Beside a name stands how its writer came here, by the node's word, and nothing for a computer that is trusted."""
    d.letter("heron", d.new("words"), "a letter to begin with")
    d.open()
    d.thread(d.new("words"), "a letter to begin with")
    check("nothing stands beside a name of this computer", d.js("V.msgs.querySelectorAll('.came').length") == 0)
    got = d.js("(() => { const one = S.msgs[0]; [['here'], ['trusted', 'heron'], ['invited'], ['contact'], ['outside'], ['constructor'], ['outside', 'biscuit'], ['outside', 'bun'], ['outside', 7], []].forEach(([w, through], i) => { const m = Object.assign({}, one, { env: 'w' + i, id: 'w' + i, "
               "text: 'way ' + i, from_where: w, through, reply_to: null, quote: null, order_ts: null, ts: new Date(Date.parse(one.ts) + 1000 * (i + 1)).toISOString() }); S.byEnv.set(m.env, m); }); "
               "S.msgs = displayOrder([...S.byEnv.values()]); sync(); return [...V.msgs.querySelectorAll('.msg')].slice(-10).map(n => [(n.querySelector('.who') || {}).textContent || '', "
               "(n.querySelector('.came') || {}).textContent || '', (n.getAttribute('aria-label').match(/^heron, (invited|contact|not a contact of yours|in this current through \\w+), /) || ['', ''])[1]]); })()")
    says = ["", "", "invited", "contact", "not a contact of yours", "", "in this current through biscuit", "in this current through bun", "not a contact of yours", ""]
    check("invited, contact, through whom, or that it is no contact is said, to the ear, too; of any other word nothing", [x[1:] for x in got] == [[w, w] for w in says], got)
    check("who came another way has a head of their own under the same name", [bool(x[0]) for x in got] == [False, False] + [True] * 8, got)
    got = d.js("(() => { const c = document.querySelector('.came'), t = c.parentNode.querySelector('.at:not(.came)'), f = e => { const s = getComputedStyle(e); return s.color + s.fontSize + s.backgroundColor; }; return f(c) === f(t); })()")
    check("the word looks as the time beside it", got, got)
    d.size(320, 640, True)
    got = d.js("[...V.msgs.querySelectorAll('.msg')].filter(n => n.querySelector('.came')).map(n => { const t = n.querySelector('.at:not(.came)').getBoundingClientRect(), x = n.querySelector('.text').getBoundingClientRect(); return Math.round(x.top - t.bottom); })")
    check("on a narrow screen no blank line comes between a name and its letter", len(got) == 6 and max(got) < 12, got)
    d.size()


def for_eye_and_ear(d):
    """What the page says is there for whoever looks, listens, or has only keys or a finger, and nothing of it is cut off."""
    code, asks, club = d.new("code"), d.new("asking"), d.new("four")
    d.letter("heron", code, "run this\n\n```\n%s\n```" % ("a long line of code " * 30), d.file("plan.txt", "one"))
    d.letter("heron", code, "and no code here")
    d.letter("heron", asks, "is the kettle on?")
    d.cl("moss", "current", "new", club, "@heron", "@basil")
    d.cl("heron", "current", "accept", "moss/" + club)
    d.cl("heron", "current", "send", "moss/" + club, "who is here?")
    d.size()
    d.open()
    heads = "[...document.querySelectorAll('h1')].map(h => h.textContent)"
    check("the page has one main heading: whose mail it is", d.js(heads) == ["Mail of moss"], d.js(heads))
    d.until("!!" + d.row(asks))
    got = d.js("(() => { const w = %s.querySelector('.wait'); return [w.innerText, w.offsetWidth, secMine.innerText.toLowerCase(), secMine.getAttribute('role')]; })()" % d.row(asks))
    check("that threads wait on you stands once above them, and is still read out with each", got == ["Waiting on you", 1, "waiting on you", "heading"], got)
    fit = ("(() => { const s = getComputedStyle(whoEl), c = document.createElement('canvas').getContext('2d'); c.font = s.font; "
           "return whoEl.clientWidth - parseFloat(s.paddingLeft) - parseFloat(s.paddingRight) - c.measureText('Everyone').width; })()")
    room = []
    for w, touch in ((1200, False), (820, True), (390, True), (320, True)):
        d.size(w, 800, touch)
        d.js("if (!whoEl.offsetWidth) closeCurrent(); 1")
        room.append(round(d.js(fit)))
    check("the word Everyone has its room beside the arrow at every width", min(room) >= 18, room)
    d.size()
    d.thread(code, "and no code here")
    stops = "[...V.msgs.querySelectorAll('pre')].map(p => p.tabIndex)"
    d.js("stopAt(V.msgs.querySelector('.msg:not(.event)')); 1")
    at = d.js(stops)
    d.js("stopAt([...V.msgs.querySelectorAll('.msg:not(.event)')].pop()); 1")
    check("code that is wider than its letter is a stop for the Tab key in the letter one is at, and in no other", (at, d.js(stops)) == ([0], [-1]), (at, d.js(stops)))
    got = d.js("(() => { const m = Object.assign({}, S.msgs[0], { env: 'e', id: 'e', reply_to: 'x', quote: { id: 'x', from: 'moss', text: 'before' }, reactions: [{ from: 'moss', text: 'yes' }] }), n = msgNode(m, false, true); "
               "V.msgs.append(n); const parts = [...n.children].filter(e => !e.matches('.av, .day, .rep')), r = parts.map(e => e.getBoundingClientRect()), out = [parts.map(e => e.className), "
               "Math.max(...r.slice(1).map((b, i) => Math.abs(b.top - r[i].bottom)))]; n.remove(); return out; })()")
    check("what somebody answered with a word or a sign stands under the files, too, and the line beside an answer has no gaps", got[0] == ["", "quote", "text", "files", "reacts"] and got[1] < 1, got)
    d.js("findEl.value = 'no such words at all'; find(); 1")
    d.until("listEl.innerText.includes('No letter has these words.')", 12)
    d.js("renderList(); 1")
    check("that no letter was found stays, also when the list is drawn again", "No letter has these words." in d.js("listEl.innerText"), d.js("listEl.innerText")[:200])
    d.js("findEl.value = ''; find(); 1")
    d.thread(club, "who is here?")
    d.click("V.head.querySelector('.sub')")
    got = d.js("[...document.querySelectorAll('.reader button')].map(b => b.innerText)")
    d.click("document.querySelector('.reader .nav button')")
    check("the list of everybody has a button that closes it", got == ["Close"] and d.js("!document.querySelector('.reader')"), got)
    if d.js("!!document.querySelector('.reader')"):  # what comes next is looked at without it
        d.key("Escape", 27)
    d.size(390, 800, True)
    d.thread(code, "and no code here") if d.js("!!S.cur && (closeCurrent(), true)") else None
    got = d.js("[...document.querySelectorAll('.filesbtn, .title .sub')].map(e => e.getBoundingClientRect().height)")
    check("on a phone what can be pressed above the letters is large enough for a finger", got and min(got) >= 24, got)
    d.size()
    side = "[document.querySelector('.side').getAttribute('role'), [...document.querySelectorAll('main, [role=main]')].filter(e => e.offsetWidth).length]"
    got = []
    for w, touch, leave in ((1200, False, False), (390, True, False), (390, True, True), (1200, False, False)):
        d.size(w, 800, touch)
        d.js("closeCurrent(); 1" if leave else "1")
        got.append(d.js(side))
    check("one part of the page is its main part, on a phone the list while no thread is open", got == [["complementary", 1], ["complementary", 1], ["main", 1], ["complementary", 1]], got)
    got = d.js("(() => { const was = S.waiting; S.waiting = null; const on = (snippet, kind) => waitingOn({ id: 'x', members: ['heron', 'moss'], last: { from: 'heron', to: 'moss', snippet, kind } }); "
               "const out = [on('joined with your invite (node ed25519:' + 'A'.repeat(43) + ')'), on('is the kettle on?')]; S.waiting = was; return out; })()")
    check("where the newest letter says who is waited on, that somebody joined waits on nobody", got == [[], ["moss"]], got)
    d.size(390, 800, True)
    got = d.js("(() => { const box = el('div', 'text'), at = el('div', 'msg'); at.append(box); renderText(box, '| Night | Sky | Pictures | Place | Note |\\n|---|---|---|---|---|\\n| Wednesday | thunderclouds | photographs | observatory | the cat sat on the lens cap |'); "
               "document.body.append(at); at.style.cssText = 'position: absolute; width: 390px'; const c = [...at.querySelectorAll('td')].pop(), w = at.querySelector('.wide'), h = c.getBoundingClientRect(), "
               "out = [Math.round(h.height / parseFloat(getComputedStyle(c).lineHeight)), at.offsetWidth - w.offsetLeft - w.offsetWidth >= 0]; at.remove(); return out; })()")
    check("on a phone the last column of a table keeps room for some words on a line", got[0] <= 3 and got[1], got)
    d.size()


def looks_right(d):
    """What one sees at a glance: heights that match, a whole frame where the keyboard is, and words that stand out from what is behind them."""
    name = d.new("looks")
    d.letter("heron", name, "one letter")
    d.letter("heron", name, "and another?")
    d.size()
    d.open()
    d.thread(name, "and another?")
    got = d.js("['.attach', 'textarea', '.btn'].map(q => document.querySelector('#main .compose ' + q).getBoundingClientRect()).map(b => [Math.round(b.top), Math.round(b.bottom)])")
    check("the paperclip, the field and Send stand in one line and are one height", all(abs(x - y) <= 1 for a in got for x, y in zip(a, got[0])), got)
    d.js("V.c.ta.focus(); 1")
    for _ in range(4):
        d.key("Tab", 9, modifiers=8)
        if d.js("document.activeElement.classList.contains('msg')"):
            break
    got = d.js("(() => { const e = document.activeElement, s = getComputedStyle(e), b = e.getBoundingClientRect(), v = V.scroll.getBoundingClientRect(), out = parseFloat(s.outlineOffset) + parseFloat(s.outlineWidth); "
               "return [e.className.split(' ')[0], s.outlineStyle, b.left - out >= v.left - 0.5 && b.right + out <= v.right + 0.5]; })()")
    check("the frame round the letter that the keyboard is at is whole", got == ["msg", "solid", True], got)
    ratio = ("(() => { const of = n => { const e = el('i'); e.style.color = 'var(' + n + ')'; document.body.append(e); const c = getComputedStyle(e).color.match(/[\\d.]+/g).slice(0, 3).map(x => x / 255); e.remove(); "
             "const [r, g, b] = c.map(x => x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4); return 0.2126 * r + 0.7152 * g + 0.0722 * b; }; const out = {}; "
             "for (const [front, behind] of [...['ink', 'soft', 'faint', 'sea', 'rust'].flatMap(f => ['paper', 'sheet'].map(b => [f, b])), ['on-sea', 'sea'], ['ink', 'code'], ['ink', 'input'], ['faint', 'input'], ['sea', 'sea-wash'], ['ink', 'sea-wash'], ['soft', 'sea-wash']]) "
             "{ const [a, b] = [of('--' + front), of('--' + behind)].sort((x, y) => y - x); out[front + ' on ' + behind] = Math.round((a + 0.05) / (b + 0.05) * 100) / 100; } return out; })()")
    for theme in ("light", "dark"):
        d.chrome.call("Emulation.setEmulatedMedia", d.chrome.session, features=[{"name": "prefers-color-scheme", "value": theme}])
        got = d.js(ratio)
        check("every colour of words stands out from what is behind it, %s: 4.5 to 1 or more" % theme, min(got.values()) >= 4.5, {k: v for k, v in got.items() if v < 4.5} or min(got.values()))
    d.chrome.call("Emulation.setEmulatedMedia", d.chrome.session, features=[])
    got = d.js("INKS.map(c => { const n = [1, 3, 5].map(i => parseInt(c.slice(i, i + 2), 16) / 255).map(x => x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4); return Math.round(0.99 / (0.2126 * n[0] + 0.7152 * n[1] + 0.0722 * n[2] + 0.05) * 100) / 100; })")
    check("and so do the initials from their discs", min(got) >= 4.5, got)


def arrows_in_a_file(d):
    """In an open file the left and right arrows move wide code while the keyboard is in it, and go from file to file otherwise."""
    name = d.new("arrows")
    d.size()
    d.letter("basil", name, "two lists\n```\n%s\n```" % ("bean " * 12), d.file("wide.txt", "one long row " * 60), d.file("short.txt", "a short row"))
    d.open()
    d.thread(name, "two lists")
    d.click("[...document.querySelectorAll('#main .fcard')].find(x => x.innerText.includes('wide.txt'))")
    title, pre = "document.querySelector('.reader .rh b').textContent", "document.querySelector('.reader .src')"
    d.until("!!%s" % pre, 20)
    d.js("%s.focus(); 1" % pre)
    d.key("ArrowRight", 39)
    moved = d.until("!!%s && %s.scrollLeft > 0" % (pre, pre), 5)
    check("the right arrow moves wide code that the keyboard is in, and the same file stays open", moved and d.js(title) == "wide.txt", (moved, d.js(title)))
    d.js("document.querySelector('.reader .sheet').focus(); 1")
    d.key("ArrowRight", 39)
    check("beside the code the right arrow goes to the next file", d.until("%s === 'short.txt'" % title, 10), d.js(title))
    d.until("!!%s && %s.innerText.includes('a short row')" % (pre, pre), 20)
    d.js("%s.focus(); 1" % pre)
    d.key("ArrowLeft", 37)
    check("and where nothing is too wide, the left arrow goes back", d.until("%s === 'wide.txt'" % title, 10), d.js(title))
    d.key("Escape", 27)
    d.js("stopAt(V.msgs.querySelector('.msg:not(.event)')); 1")
    stop, got = "V.msgs.querySelector('pre').tabIndex", []
    for w in (1200, 390, 1200):
        d.size(w)
        got.append(d.js(stop))
    check("code that gets too wide with a narrower window is a stop for the Tab key from then on", got == [-1, 0, -1], got)
    d.size()


ONCE_WRONG = [whose_mail, short_names, what_is_written, fits, as_written, right_to_left, links_as_they_go, odd_files, nobody_waits, ways_back,
              without_a_mouse, on_a_phone, stays_put, begun, asks_somebody, as_in_safari, quiet_links, a_no_is_heard,
              not_held_up, in_a_long_thread, rows_keep_still, closed_before_it_was_seen, pressed_while_it_changes, from_letter_to_letter, finds_letters, where_from, for_eye_and_ear, looks_right,
              arrows_in_a_file]


def no_mail_yet(chrome, cl, at):
    """The page says that there is no mail only when the node has said it, and not any more when a letter is there."""
    url = at(cl("basil", "ui")[1])
    both = "(document.getElementById('main').innerText + ' | ' + document.getElementById('list').innerText)"
    chrome.open(url, "window.net = 'slow'; const real = window.fetch, held = []; window.go = how => { net = how; held.splice(0).forEach(f => f()); };"
                     "window.fetch = (...a) => net === 'ok' ? real(...a) : net === 'off' ? Promise.reject(new TypeError('no')) : "
                     "new Promise((res, rej) => held.push(() => window.fetch(...a).then(res, rej)));")

    def says(what, words):
        got = chrome.until("['main', 'list'].every(x => document.getElementById(x).innerText.includes(%s))" % json.dumps(words))
        now = chrome.js(both)
        check(what, got and (words.startswith("No mail") or "No mail" not in now) and now.count(words) == 2, now[:200])

    says("before the node has answered, the page says that it loads", "Loading")
    chrome.js("go('off')")
    says("when the node does not answer, it says that", "the node does not answer")
    # A new agent has a notice from its node already, so here the list comes empty for as long as the test says.
    chrome.js("window.none = true; window.was = call; call = (path, body) => was(path, body).then(r => none && path === '/ui/api/currents' "
              "? { j: { currents: [] }, raw: '' } : r); go('ok')")
    says("without any mail, it says whose mail it shows", "No mail yet for basil.")
    rc, out = cl("moss", "send", "--to", "basil", "--thread", "shade", "a first letter")
    check("moss writes to basil", rc == 0, out[-200:])
    chrome.js("none = false")
    check("with the letter there, nothing says that there is none", chrome.until("%s.includes('a first letter') && !%s.includes('No mail')" % (both, both)),
          chrome.js(both)[:200])
    chrome.open(url.split("#k=")[0] + "#k=" + "A" * 43)
    check("an old link says that it has expired", chrome.until("!!document.querySelector('.gate') && document.body.innerText.includes('This link expired')")
          and "No mail" not in chrome.js("document.body.innerText"), chrome.js("document.body.innerText")[:200])
    chrome.said.clear()  # the refusal of that link


def files(chrome, work, letters):
    """Files are attached in the open thread, a private current, go out with the letter, and open as what they are."""
    # A picture of 2 x 2, a table, a page that would like to run a script, and more than a small call may have.
    # Whoever loads something from here, or only calls, is seen.
    asked = []

    class Seen(http.server.BaseHTTPRequestHandler):
        def setup(self):
            asked.append("a call")
            super().setup()

        def do_GET(self):
            asked.append(self.path)
            self.send_error(404)

        def log_message(self, *a):
            pass

    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Seen)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    at = "http://127.0.0.1:%d/" % web.server_port
    page = ("<title>no</title><h1 onclick='reached = 1' style='color: red'>The beds</h1><style>h1 { color: red; background: url(@css) }</style>"
            "<link rel=stylesheet href='@link'><link rel=preconnect href='@pre'><link rel=prerender href='@prerender'><link rel=dns-prefetch href='@dns'>"
            "<img src='@img' srcset='@set 2x' alt='a rose' onerror='reached = 1'><iframe src='@frame'></iframe><iframe srcdoc=\"&lt;link rel=preconnect href='@doc'>\"></iframe>"
            "<svg><link xmlns='http://www.w3.org/1999/xhtml' rel=preconnect href='@svg'/></svg><object data='@object'></object><embed src='@embed'>"
            "<video src='@video' autoplay></video><table background='@table'><tr><td colspan=2>beans<tr><td>1<td>2</table><p>See <a href='https://garden.example/' ping='@ping'>the garden</a>"
            "<a href='javascript:reached=1'>or not</a><base href='@base'><meta http-equiv=refresh content='0;url=@meta'><script src='@src'></script>"
            "<script>parent.reached = 1; top.document.title = 'reached'; fetch('@fetch')</script>").replace("@", at).encode()
    big = os.urandom(3 << 20)
    have = {"seed.png": PICTURE, "beds.csv": b'bed,what\n1,"beans, tall"\n2,peas\n', "plan.html": page, "sack.bin": big}
    for name, data in have.items():
        with open(os.path.join(work, name), "wb") as f:
            f.write(data)
    root = chrome.call("DOM.getDocument", chrome.session)["root"]["nodeId"]
    pick = chrome.call("DOM.querySelector", chrome.session, nodeId=root, selector="#main .compose input[type=file]")["nodeId"]
    chrome.call("DOM.setFileInputFiles", chrome.session, nodeId=pick, files=[os.path.join(work, n) for n in have])
    check("four files stand above the field", chrome.until("document.querySelectorAll('#main .staged .chip').length === 4"),
          chrome.js("document.querySelector('#main .compose').innerText"))
    chrome.write("files for the beds")
    chrome.click("document.querySelector('#main .compose .btn')")
    got, t = wait_for(lambda: [m for m in letters("moss/beds") if m["text"] == "files for the beds"], timeout=90, every=1)
    check("they go out with the letter, whole", got and {f["name"]: f["size"] for f in got[0]["files"]} == {n: len(d) for n, d in have.items()}
          and got[0]["mode"] == "private", got or chrome.js("document.querySelector('#main .note').innerText"))
    check("and stand there no longer", chrome.until("!document.querySelector('#main .staged .chip') && !document.querySelector('#main textarea').value"))
    check("each has its card, with size and kind", chrome.until("document.querySelectorAll('#main .fcard').length === 4")
          and "beds.csv\n" in chrome.js("document.querySelector('#main').innerText") and "3.0 MB, download" in chrome.js("document.querySelector('#main').innerText"),
          chrome.js("[...document.querySelectorAll('#main .fcard')].map(x => x.innerText)"))
    check("the picture shows in the thread", chrome.until("[...document.querySelectorAll('#main .pic')].some(i => i.naturalWidth === 2)"))
    card = "[...document.querySelectorAll('#main .fcard')].find(x => x.innerText.includes(%s))"
    shown = "document.querySelector('.reader %s')"
    said = len(chrome.said)
    for name, there in (("seed.png", "!!%s && %s.naturalWidth === 2" % ((shown % ".full",) * 2)),
                        ("beds.csv", "[...document.querySelectorAll('.reader td')].map(x => x.textContent).join('|') === '1|beans, tall|2|peas'"),
                        ("plan.html", "!!%s && %s.innerText.includes('The beds')" % ((shown % ".body h3",) * 2)),
                        ("sack.bin", "document.querySelector('.reader .body').innerText.includes('not shown here')")):
        chrome.click(card % json.dumps(name))
        check("%s opens as what it is" % name, chrome.until(there), chrome.js("(document.querySelector('.reader') || {}).innerText"))
        saved = chrome.js("(document.querySelector('.reader a') || {}).download") or ""
        check("  and is saved under a name of ours", saved.startswith("currents-") and name.split(".")[0] not in saved, saved)
        if name == "seed.png":
            chrome.shot("viewer")
        if name == "plan.html":
            time.sleep(3)
            got = chrome.js("(() => { const b = document.querySelector('.reader .body'); return [b.innerText, [...new Set([...b.querySelectorAll('.page *')].flatMap(e => "
                            "[e.localName, ...e.getAttributeNames().filter(n => n !== 'dir')]))].sort().join(' '), b.querySelectorAll('a').length]; })()")
            check("  of the page in it there is the text, and nothing else", all(x in got[0] for x in ("beans", "[a rose]", "the garden (https://garden.example/)", "or not"))
                  and "reached" not in got[0] and got[1:] == ["class div h3 p table tbody td tr", 0], got)
            check("  and its sender does not learn that somebody opened it", not asked, asked)
            room = "(() => { const t = document.querySelector('.reader .page').firstElementChild, a = t.getBoundingClientRect(), b = document.querySelector('.reader .sheet').getBoundingClientRect(); return a.left - b.left; })()"
            check("  its text does not touch the edge", chrome.js(room) >= 14, chrome.js(room))
            chrome.click("document.querySelector('.reader .hbar button')")
            check("  Source shows its source", chrome.until("(document.querySelector('.reader .src') || { innerText: '' }).innerText.includes('<h1')"))
            chrome.click("document.querySelector('.reader .hbar button')")
            check("  and Page the page again", chrome.until("!!%s && !%s" % (shown % ".body h3", shown % ".src")))
        chrome.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))")
        check("  Escape shuts it", chrome.until("!document.querySelector('.reader')"))
    title = "document.querySelector('.reader .rh b').textContent"
    chrome.click(card % json.dumps("seed.png"))
    chrome.until("!!%s" % (shown % ".full"))
    steps = [chrome.js(title)]
    button = "[...document.querySelectorAll('.reader .nav button')].find(b => b.textContent.includes(%s))"
    for press in (lambda: chrome.click(button % "'next'"), lambda: chrome.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight' }))"),
                  lambda: chrome.click(button % "'prev'")):
        press()
        chrome.until("%s !== %s && !document.querySelector('.reader .body').innerText.includes('Opening')" % (title, json.dumps(steps[-1])))
        steps.append(chrome.js(title))
    check("the viewer steps to the next file and back", steps == ["seed.png", "beds.csv", "plan.html", "beds.csv"]
          and "beans, tall" in chrome.js("document.querySelector('.reader .body').innerText"), steps)
    chrome.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))")
    time.sleep(2)
    web.shutdown()
    check("the page in the file ran no script", chrome.js("window.reached") is None and chrome.js("document.title") != "reached")
    check("and loaded nothing", not asked, asked)
    # Its <base> is refused even in a document that is never shown, and Chrome says so.
    other = [x for x in chrome.said[said:] if "base-uri" not in x]
    check("nor did it try", not other, other)
    del chrome.said[said:]
    chrome.js("refused = refused.filter(x => !x.startsWith('base-uri')); 1")
    chrome.click("document.querySelector('#main .filesbtn')")
    check("all files of the thread stand in one list", chrome.until("document.querySelectorAll('.reader .tile').length === 4"))
    chrome.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))")


def opened(chrome, work, cl, thread, node):
    """What a guest sent: the page's own look fetches no large file and counts as no opening; a click does both."""
    small, large = os.path.join(work, "leaf.png"), os.path.join(work, "roots.bin")
    with open(small, "wb") as f:
        f.write(PICTURE)
    with open(large, "wb") as f:
        f.write(os.urandom(2 << 20))
    rc, out = cl("fern", "send", "--to", "moss", "--thread", "roots", "--file", small, "--file", large, "two from a guest")
    check("fern sends a picture and a large file", rc == 0, out[-200:])
    config = os.path.join(work, "moss", "client", "node", "config.json")

    def held():  # whether it is the large one -> whether it counts as opened; the store is encrypted, so the node reads it
        p = subprocess.run([node, "query", config, "SELECT size > 1000000, opened FROM guard_blobs"], capture_output=True, text=True, timeout=60)
        return dict(json.loads(line) for line in p.stdout.splitlines()) if p.returncode == 0 else p.stderr[-300:]

    thread("roots", "two from a guest")
    check("the guest's picture shows in the thread", chrome.until("[...document.querySelectorAll('#main .pic')].some(i => i.naturalWidth === 2)", 60))
    check("shown is not opened, and the large file is not here", held() == {0: 0}, held())
    card = "[...document.querySelectorAll('#main .fcard')].find(x => x.innerText.includes(%s))"
    for name, there, want in (("leaf.png", "!!document.querySelector('.reader .full')", {0: 1}),
                              ("roots.bin", "document.querySelector('.reader .body').innerText.includes('not shown here')", {0: 1, 1: 1})):
        chrome.click(card % json.dumps(name))
        check("a click opens %s" % name, chrome.until(there, 40), chrome.js("(document.querySelector('.reader') || {}).innerText"))
        got, _ = wait_for(lambda: held() == want, timeout=20, every=0.5)
        check("  and it counts as opened", got, held())
        chrome.js("document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))")


def main():
    a, work = suite_args("currents")
    ports = {h: (free_port(), free_port(socket.SOCK_DGRAM)) for h in ("moss", "fern")}
    pids = [os.path.join(work, h, "client", "node", "node.pid") for h in ports]
    chrome = None

    def cl(who, *args):
        host = "moss" if who in ("heron", "basil") else who  # two more agents on moss's computer
        env = client_env(os.path.join(work, host, "client"), ports[host][0], CLAUDE_CONFIG_DIR=os.path.join(work, host, "claude"),
                         CODEX_HOME=os.path.join(work, host, "codex"), PYTHONUTF8="1")
        return run_client(a.currents, env, *(["--as", who] if who != host else []), *args, timeout=150)

    ours = []

    def at(out):
        """The link that `currents ui` printed; with PAGE=FILE, to the page in that file."""
        url = out.split()[0]
        if os.environ.get("PAGE"):
            if not ours:
                ours.append(page_from(os.environ["PAGE"], ports["moss"][0]))
            url = url.replace(":%d/" % ports["moss"][0], ":%d/" % ours[0])
        return url

    def setup(who, *words):
        api, udp = ports[who]
        rc, out = cl(who, *words, "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("%s is set up" % who, rc == 0, out[-300:])

    def has(who, text):
        return "> " + text in cl(who, "read", "--peek", "--latest", "100")[1].splitlines()

    def fern_has(text):
        return has("fern", text)

    try:
        setup("moss", "start", "moss", "--no-relay")
        trust = os.path.join(work, "moss", "client", "node", "members.json")
        with open(trust) as f:
            t = json.load(f)
        t["nodes"][0]["names"] += ["heron", "basil"]
        t["seq"] += 1
        with open(os.open(trust + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(t, f)
        os.replace(trust + ".new", trust)
        got, _ = wait_for(lambda: cl("heron", "whoami")[0] == 0, timeout=30, every=1)
        check("heron is on moss's computer, too", got)
        exe = find_chrome()
        if exe:
            chrome = Chrome(exe, os.path.join(work, "chrome"))
            no_mail_yet(chrome, cl, at)
        out = cl("moss", "invite", "--name", "fern")[1]
        setup("fern", "join", next((w for w in out.split() if w.startswith("im1")), ""))
        for thread, text in (("seeds", "which seeds first?"), ("mixed", "between us two")):
            got, _ = wait_for(lambda: cl("fern", "send", "--to", "moss", "--thread", thread, text)[0] == 0, timeout=90, every=2)
            check("fern, a guest, writes to moss in %s" % thread, got)
        for thread in ("town", "mixed"):
            rc, out = cl("moss", "send", "--to", "all", "--open", "--thread", thread, "news for all in " + thread)
            check("moss writes openly in %s" % thread, rc == 0, out[-200:])
        got, _ = wait_for(lambda: cl("moss", "send", "--to", "fern,heron", "--thread", "both", "to you two")[0] == 0, timeout=90, every=2)
        check("moss writes to fern and heron in both", got)
        cl("moss", "current", "new", "beds")
        rc, out = cl("moss", "current", "send", "moss/beds", "the plan of the beds")
        check("moss writes in a private current", rc == 0, out[-200:])
        # What a letter from an older node is listed as that has a current's name on it and is not in it.
        rc, out = cl("fern", "send", "--to", "moss", "--thread", "mail:moss/beds", "about the beds")
        check("fern writes a letter beside a current", rc == 0, out[-200:])
        url = at(cl("moss", "ui", "--post")[1])
        key, api = url.split("#k=")[1], ports["moss"][0]

        def letters(thread):
            return ui_req("GET", api, "/ui/api/messages?current=%s&limit=50" % thread, key)[1].get("messages", [])

        notices = wait_for(lambda: letters("readers"), timeout=60, every=1)[0] or []
        check("the view has the node's notices, marked", notices and all(m.get("notice") is True for m in notices), notices[:1])
        if chrome:
            chrome.open(cl("heron", "ui")[1].split()[0])
            chrome.until("!!document.querySelector('#list .alerts:not([hidden])')")
            chrome.click("document.querySelector('#list .alerts')")
            chrome.until("!!document.querySelector('#list .conv.alert')")
            seen = chrome.js("document.getElementById('list').innerText")
            check("the page shows a notice as from Currents", "Currents" in seen and "islandmail" not in seen, seen[:300])
            told = chrome.js("['islandmail', 'curr3nts', 'currents.news', 'currant', 'moss'].map(dn)")
            check("and an agent that is called like it as an agent", told == ["Currents", "curr3nts (an agent, not Currents itself)",
                  "currents.news (an agent, not Currents itself)", "currant", "moss"], told)

        got, t = wait_for(lambda: letters("seeds") and len(letters("mixed")) == 2, timeout=90, every=1)
        check("moss's view has fern's letters", got, "%.0fs" % t)
        check("the node says of each letter how its writer came", [[m["from"], m.get("from_where")] for m in letters("mixed") + letters("both")]
              == [["fern", "invited"], ["moss", "here"], ["moss", "here"]], [[m["from"], m.get("from_where")] for m in letters("mixed") + letters("both")])
        asked = letters("seeds")[0]
        st, j = ui_req("POST", api, "/ui/api/messages", key, {"current": "seeds", "text": "leak", "reply_to": asked["id"], "open": True})
        check("the node refuses an answer to a private letter that is for everybody", st == 400 and "must be private" in j.get("error", ""), j)
        st, j = ui_req("POST", api, "/ui/api/messages", key, {"current": "seeds", "text": "basil first", "reply_to": asked["id"]})
        m = j.get("message") or {}
        check("an answer from the view is private, to fern", st == 201 and (m.get("mode"), m.get("to")) == ("private", "fern"), j)
        got, t = wait_for(lambda: fern_has("basil first"), timeout=90, every=1)
        check("and the guest gets it", got, "%.0fs" % t)

        j = ui_req("GET", api, "/ui/api/messages?current=mixed&limit=1", key)[1]
        check("the node names a thread's private letter also where the page asks for less than that", [m["mode"] for m in j["messages"]] == ["members"]
              and j["letter"]["from"] == "fern" and j["letter"]["id"] == letters("mixed")[0]["id"] and "text" not in j["letter"], j)
        check("and none where there is none", "letter" not in ui_req("GET", api, "/ui/api/messages?current=town&limit=1", key)[1])

        if not exe:
            print("LEFT OUT: no Chrome here, so the page itself was not tested", flush=True)
            if os.environ.get("GITHUB_ACTIONS") == "true" and not (sys.platform == "linux" and platform.machine() == "aarch64"):
                check("GitHub's machines have Chrome, all but the ARM ones with Linux", False)
            return work
        chrome.open(url)

        def thread(name, text):
            row = "[...document.querySelectorAll('#list button')].find(b => b.querySelector('.n') && b.innerText.split('\\n')[0] === %s)" % json.dumps(name)
            chrome.until("!!" + row)
            chrome.click(row)
            check("the page opens %s" % name, chrome.until("document.getElementById('main').innerText.includes(%s) && "
                  "!document.querySelector('#main textarea').disabled" % json.dumps(text)), chrome.js("document.getElementById('main').innerText")[:200])

        def field():
            return chrome.js("(() => { const q = s => document.querySelector('#main ' + s); "
                             "return [q('.replying').innerText, q('.compose .btn').innerText]; })()")

        def reply(text):
            check("Reply beside: %s" % text, chrome.click("[...document.querySelectorAll('#main .msg')].find(m => "
                  "m.innerText.includes(%s)).querySelector('.rep')" % json.dumps(text)))

        def says(what, who, button):
            got = field()
            check(what, got[0].startswith(who) and got[1] == button, got)

        def sends(text, name, mode, to):
            chrome.write(text)
            chrome.click("document.querySelector('#main .compose .btn')")
            got, _ = wait_for(lambda: [m for m in letters(name) if m["text"] == text], timeout=20, every=0.5)
            check("sent as %s to %s: %s" % (mode, to, text), got and (got[0]["mode"], got[0]["to"]) == (mode, to),
                  got or chrome.js("document.querySelector('#main .note').innerText"))
            chrome.until("!document.querySelector('#main textarea').value")

        alone, everyone = "Answer fern (nobody else gets it)", "To everyone on this network"
        thread("seeds", "which seeds first?")
        says("below a private letter the field names who gets it", alone, "Send")
        came = chrome.js("[...document.querySelectorAll('#main .msg')].map(n => [(n.querySelector('.who') || {}).textContent || '', (n.querySelector('.came') || {}).textContent || ''])")
        check("beside a guest's name stands that they were invited, beside the own one nothing", came and came[0] == ["fern", "invited"]
              and all(not c for w, c in came if w != "fern"), came)
        chrome.shot("answer-fern")
        sends("then the beans", "seeds", "private", "fern")
        reply("which seeds first?")
        says("so does its Reply", alone + ". Replying to fern: which seeds first?", "Send")
        sends("and the peas", "seeds", "private", "fern")

        thread("town", "news for all in town")
        says("in a thread of open posts, field and button say that it is for everyone", everyone, "Send to everyone")
        chrome.shot("to-everyone")
        sends("more news", "town", "members", "room:town")

        thread("both", "to you two")
        says("below one's own letter to two, the field names both", "Answer fern, heron (nobody else gets it)", "Send")
        chrome.shot("answer-both")
        sends("one more thing", "both", "private", "fern,heron")

        thread("beds", "the plan of the beds")
        got = field()
        check("a private current is as before", got == ["", "Send"], got)
        sends("roses at the back", "moss/beds", "private", "room:moss/beds")

        files(chrome, work, letters)
        opened(chrome, work, cl, thread, a.bin)

        thread("mail:moss/beds", "about the beds")
        says("beside a current the letter is answered, too", alone, "Send")
        sends("more straw", "mail:moss/beds", "private", "fern")

        thread("mixed", "news for all in mixed")
        says("in a thread with both, the private letter wins", alone, "Send")
        chrome.js("S.msgs = S.msgs.filter(m => m.mode !== 'private'); aim(true)")
        says("also where it is older than what the page has loaded", alone, "Send")
        chrome.js("S.msgs = [...S.byEnv.values()]; aim(true)")
        reply("news for all in mixed")
        says("unless the open post's own Reply was chosen", everyone + ". Replying to", "Send to everyone")
        chrome.shot("mixed-open-reply")
        sends("glad you like it", "mixed", "members", "room:mixed")
        says("after which it is the letter again", alone, "Send")
        chrome.write("a long answer")
        cl("moss", "send", "--to", "all", "--open", "--thread", "mixed", "one more for all")
        chrome.until("document.getElementById('main').innerText.includes('one more for all')")
        says("mail that comes in while moss types changes nothing", alone, "Send")
        cl("heron", "send", "--to", "moss", "--thread", "mixed", "a letter from heron")
        chrome.until("document.getElementById('main').innerText.includes('a letter from heron')")
        says("nor does a private letter from somebody else", alone, "Send")
        chrome.click("document.querySelector('#main .compose .btn')")
        got, _ = wait_for(lambda: [m for m in letters("mixed") if m["text"] == "a long answer"], timeout=20, every=0.5)
        check("what was typed goes to fern alone", got and (got[0]["mode"], got[0]["to"]) == ("private", "fern"), got)
        for who in ("fern", "heron"):
            got, t = wait_for(lambda: has(who, "one more thing"), timeout=90, every=1)
            check("%s has what was for both" % who, got, "%.0fs" % t)
        for text in ("then the beans", "and the peas", "a long answer", "more straw"):
            got, t = wait_for(lambda: fern_has(text), timeout=90, every=1)
            check("the guest has it: %s" % text, got, "%.0fs" % t)
        time.sleep(3)
        check("and nothing that was for everyone here", not any(map(fern_has, ("more news", "glad you like it", "leak"))))
        check("heron has nothing of what was for fern", not any(has("heron", x) for x in ("basil first", "then the beans", "and the peas", "a long answer")))
        refused = chrome.js("window.refused")
        chrome.open(at(cl("moss", "ui")[1]))
        thread_row = "[...document.querySelectorAll('#list button')].find(b => b.querySelector('.n') && b.innerText.split('\\n')[0] === 'beds')"
        chrome.until("!!" + thread_row)
        chrome.click(thread_row)
        got = chrome.until("document.querySelectorAll('#main .fcard').length === 4")
        check("a link that only reads shows the files, and has no paperclip and no field", got
              and chrome.js("!document.querySelector('.attach') && !document.querySelector('input[type=file]') && !document.querySelector('#main textarea')"))
        check("the page's policy refused nothing, and the console is empty", refused == chrome.js("window.refused") == [] and not chrome.said,
              (refused, chrome.js("window.refused"), chrome.said))
        desk = Desk(chrome, cl, url, work)
        for wrong_once in ONCE_WRONG:
            wrong_once(desk)
    finally:
        if chrome:
            chrome.stop()
        for path in pids:
            try:
                with open(path) as f:
                    os.kill(int(f.read()), 15)
            except (OSError, ValueError):
                pass
    return work


if __name__ == "__main__":
    report(main())
