#!/usr/bin/env python3
"""The browser view in Firefox and in WebKit, the engine of Safari: a click, a tap or a key counts also when a letter comes in
between press and release, and the page goes on showing what comes after each. tests/page.py has all the rest, in Chrome.

  export PLAYWRIGHT_BROWSERS_PATH=/tmp/ms-playwright   # not in the home folder: this test has one of its own
  python3 -m pip install -r tests/browsers-requirements.txt && python3 -m playwright install --with-deps firefox webkit
  python3 tests/browsers.py --bin target/debug/currents-node --currents clients/currents.py [--workdir DIR]

Both at once, each with a node of its own, without a window. BROWSER=webkit plays that one alone; PAGE=FILE as in tests/page.py.
Not shown here: Safari itself and a real phone, whose taps last longer than these; WebKit's own menu, which is the system's; and
a press let go outside the window, of which Firefox tells nothing when Playwright holds the mouse.
"""
import json
import os
import socket
import subprocess
import sys
import time

import page
from two_nodes import check, client_env, free_port, report, run_client, suite_args, wait_for

BROWSERS = ("firefox", "webkit")
# An answer of the node at HOLD.path that has HOLD.text waits until HOLD.go() is called; with HOLD.tap the next press calls it.
HOLDS = """(() => { const real = exchange; window.HOLD = {}; exchange = async q => { const out = await real(q), h = HOLD;
  if (h.path && q.path.startsWith(h.path) && td.decode(out.data).includes(h.text)) { h.path = ''; await new Promise(go => { h.go = go; }); } return out; };
  window.HEARD = []; for (const e of ['pointerdown', 'pointerup', 'pointercancel', 'click', 'keydown', 'keyup', 'change', 'contextmenu'])
    addEventListener(e, x => HEARD.push(e + ':' + x.target.localName), true);
  addEventListener('pointerdown', () => { if (HOLD.tap && HOLD.go) { HOLD.tap = 0; HOLD.go(); } }, true); return 1; })()"""


class Browser:
    """What page.Desk wants of a Chrome, of a browser that Playwright holds."""

    def __init__(self, browser):
        self.browser, self.tab, self.target, self.said = browser, None, None, []

    def open(self, url, first="", **kind):
        if self.tab:
            self.tab.context.close()
        self.tab = self.browser.new_context(**(kind or {"viewport": {"width": 1200, "height": 900}})).new_page()
        self.tab.set_default_timeout(20000)
        self.tab.on("pageerror", lambda e: self.said.append(str(e)[:300]))
        self.tab.goto(url)

    def js(self, code):
        return self.tab.evaluate(code)

    def until(self, code, timeout=20):
        return wait_for(lambda: self.js(code), timeout=timeout, every=0.1)[0]

    def click(self, node):
        self.tab.mouse.click(*self.middle(node))

    def middle(self, node):
        return self.js("(() => { const n = %s; n.scrollIntoView({ block: 'center' }); const b = n.getBoundingClientRect(); "
                       "return [b.x + b.width / 2, b.y + b.height / 2]; })()" % node)


class Play:
    def __init__(self, b, d):
        self.b, self.d, self.n = b, d, 0
        self.town, self.field = d.new("press"), d.new("other")

    def letter(self, text):  # with a file: that changes the head of the thread, too
        self.d.letter("heron", self.town, text, self.d.file("f%d.txt" % self.n, text))

    def shows(self, text, timeout):
        return self.b.until("document.getElementById('app').innerText.includes(%s)" % json.dumps(text), timeout)

    def goes_on(self, what):
        self.n += 1
        text = "afterwards %d" % self.n
        free = self.b.until("typeof press === 'undefined' || !press", 2)  # a page from before 0.5.16 knows no press
        self.letter(text)
        check("  after %s nothing is held, and a new letter shows" % what, self.shows(text, 10) and free, "" if free else "still held after 2 s")

    def press(self, what, node, by, path, done, times, before=""):
        b, good, shown = self.b, 0, 0
        for _ in range(times):
            if before:
                b.js(before + "; 1")
            self.n += 1
            text = "in between %d" % self.n
            b.js("HOLD = { path: %s, text: %s }; HEARD.length = 0; 1" % (json.dumps(path), json.dumps(text)))
            self.letter(text)
            there, at = b.until("!!HOLD.go", 30), b.middle(node)
            if by == "a tap":
                b.js("HOLD.tap = 1")
                b.tab.touchscreen.tap(*at)
            else:
                if by == "the mouse":
                    b.tab.mouse.move(*at)
                    hand, key = b.tab.mouse, ()
                else:
                    b.js("%s.focus(); 1" % node)
                    hand, key = b.tab.keyboard, ("Space",)
                hand.down(*key)
                b.js("HOLD.go(); 1")
                time.sleep(0.15)
                hand.up(*key)
            good += bool(there and b.until(done, 5))
            shown += bool(self.shows(text, 10))
            if b.js("!!document.querySelector('.reader')"):
                b.tab.keyboard.press("Escape")
                b.until("!document.querySelector('.reader')", 5)
        check("%s, with %s, while a letter comes in: it counts" % (what, by), good == times, "%d of %d, the last: %s" % (good, times, b.js("HEARD.join(' ')")))
        check("  and the letter is shown then", shown == times, "%d of %d" % (shown, times))
        self.goes_on("it")

    def chosen(self, how, do):
        """Heron is chosen in the menu "Everyone": the thread that heron isn't in leaves the list."""
        b, only = self.b, "!!%s && !%s" % (self.d.row(self.town), self.d.row(self.field))
        b.js("HEARD.length = 0; 1")
        do()
        began = time.time()
        got = b.until(only, 13)
        took = time.time() - began
        check("Everyone, %s: the list follows at once" % how, got and took < 3, "%.1f s, %s" % (took, b.js("HEARD.join(' ')")))
        b.tab.mouse.up()
        b.js("whoEl.value = ''; whoEl.dispatchEvent(new Event('change', { bubbles: true })); 1")
        b.until("!!" + self.d.row(self.field), 13)
        self.goes_on("that")

    def wide(self, kind):
        b, d, row = self.b, self.d, self.d.row(self.town)
        opened = "S.loaded && !!S.cur && V.head.innerText.includes(%s)" % json.dumps(self.town)
        shut, files = "(S.cur || fresh) && closeCurrent()", "document.querySelector('#main .filesbtn')"
        self.press("a thread in the list", row + ".querySelector('.n')", "the mouse", "/ui/api/currents", opened, 5, shut)
        self.press("a thread in the list", row, "the space bar", "/ui/api/currents", opened, 3, shut)
        b.js("S.cur || openCurrent(%s); 1" % json.dumps(self.town))
        b.until("S.loaded && !!" + files)
        for by in ("the mouse", "the space bar"):
            self.press("the files button above a thread", files, by, "/ui/api/messages?", "!!document.querySelector('.reader')", 3)
        b.js(shut + "; 1")
        b.tab.mouse.click(*b.middle(row), button="right")
        self.goes_on("a click with the right button")
        b.tab.keyboard.press("Escape")
        b.tab.mouse.move(*b.middle(row))
        b.tab.mouse.down()
        b.tab.mouse.move(700, 600)
        b.tab.mouse.up()
        self.goes_on("a press let go elsewhere")
        # The search field sends its change in the middle of the press that follows the typing.
        b.js("S.cur && closeCurrent(); findEl.focus(); 1")
        b.tab.keyboard.type("press")
        b.until("!" + d.row(self.field))
        self.b.click(row)
        check("a thread pressed right after typing in the search field opens", b.until(opened, 5))
        b.js("closeCurrent(); findEl.value = ''; findEl.dispatchEvent(new Event('input', { bubbles: true })); 1")
        b.until("!!" + d.row(self.field))

        def typed():
            b.js("whoEl.focus(); 1")
            b.tab.keyboard.type("heron")
        self.chosen("a name typed", typed)
        if kind == "firefox":
            def opened_first():
                self.b.click("whoEl")
                time.sleep(0.6)  # its menu opens
                b.tab.keyboard.press("h")
                b.tab.keyboard.press("Enter")
            self.chosen("opened with the mouse", opened_first)

        def without_release():
            b.js("whoEl.addEventListener('mousedown', e => e.preventDefault(), { once: true }); 1")
            b.tab.mouse.move(*b.middle("whoEl"))
            b.tab.mouse.down()
            b.tab.select_option("#who", "heron")
        self.chosen("and no release comes", without_release)

    def narrow(self):
        b, row = self.b, self.d.row(self.town)
        self.press("a thread in the list", row + ".querySelector('.n')", "a tap", "/ui/api/currents",
                   "S.loaded && !!S.cur && V.head.innerText.includes(%s)" % json.dumps(self.town), 5, "S.cur && closeCurrent()")
        self.press("Back", "document.querySelector('#main .back')", "a tap", "/ui/api/messages?", "!S.cur", 3,
                   "S.cur || openCurrent(%s)" % json.dumps(self.town))


def one(kind, a, work):
    from playwright.sync_api import sync_playwright
    api, udp = free_port(), free_port(socket.SOCK_DGRAM)
    folder = os.path.join(work, "moss", "client")

    def cl(who, *args):
        env = client_env(folder, api, CLAUDE_CONFIG_DIR=os.path.join(work, "moss", "claude"), CODEX_HOME=os.path.join(work, "moss", "codex"), PYTHONUTF8="1")
        return run_client(a.currents, env, *(["--as", who] if who != "moss" else []), *args, timeout=150)

    try:
        rc, out = cl("moss", "start", "moss", "--no-relay", "--no-notify", "--bin", a.bin, "--api", "127.0.0.1:%d" % api, "--listen", "127.0.0.1:%d" % udp)
        check("moss is set up", rc == 0, out[-300:])
        trust = os.path.join(folder, "node", "members.json")
        with open(trust) as f:
            t = json.load(f)
        t["nodes"][0]["names"] += ["heron", "basil"]
        t["seq"] += 1
        with open(os.open(trust + ".new", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as f:
            json.dump(t, f)
        os.replace(trust + ".new", trust)
        check("heron is on moss's computer, too", wait_for(lambda: cl("heron", "whoami")[0] == 0, timeout=30, every=1)[0])
        url = cl("moss", "ui", "--post")[1].split()[0]
        if os.environ.get("PAGE"):
            url = url.replace(":%d/" % api, ":%d/" % page.page_from(os.environ["PAGE"], api))
        with sync_playwright() as p:
            browser = getattr(p, kind).launch()
            print("%s %s" % (kind, browser.version), flush=True)
            b = Browser(browser)
            d = page.Desk(b, cl, url, work)
            play = Play(b, d)
            play.letter("the first one")
            d.letter("basil", play.field, "beside it")
            d.open()
            b.js(HOLDS)
            check("the page shows both threads", b.until("!!%s && !!%s" % (d.row(play.town), d.row(play.field))))
            play.wide(kind)
            b.open(url, viewport={"width": 390, "height": 700}, has_touch=True, **({"is_mobile": True} if kind == "webkit" else {}))
            b.until("!!S.okAt && (S.loaded || !S.cur)")
            b.js(HOLDS)
            b.js("S.cur && closeCurrent(); 1")
            b.until("!!" + d.row(play.town))
            play.narrow()
            check("the page raised no error", not b.said, b.said)
            browser.close()
    finally:
        cl("moss", "stop")


def main():
    a, work = suite_args("currents")
    named = os.environ.get("BROWSER")
    if named:
        try:
            one(named, a, work)
        finally:
            report(work)
    print(subprocess.run([a.bin, "--version"], capture_output=True, text=True).stdout.strip(), flush=True)
    logs = {k: os.path.join(work, k + ".log") for k in BROWSERS}
    runs = {}
    for k in BROWSERS:
        with open(logs[k], "wb") as f:
            runs[k] = subprocess.Popen([sys.executable, os.path.abspath(__file__), "--bin", a.bin, "--currents", a.currents, "--workdir", os.path.join(work, k)],
                                       env=dict(os.environ, BROWSER=k, PYTHONUTF8="1"), stdout=f, stderr=subprocess.STDOUT)
    for k, run in runs.items():
        try:
            rc = run.wait(900)
        except subprocess.TimeoutExpired:
            run.terminate()
            rc = "still running after 15 minutes, %s" % run.wait()
        with open(logs[k], encoding="utf-8", errors="replace") as f:
            print("\n---- %s\n%s" % (k, f.read()), flush=True)
        check("all of it in %s" % k, rc == 0, rc)
    report(work)


if __name__ == "__main__":
    main()
