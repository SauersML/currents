"""The two screenshots inside docs/ui.png: a small network of test nodes on this machine, a few real messages, and the
browser view of moss's node, on a laptop's screen and a phone's.

    python3 docs/img/src/view_example.py --bin currents-node --client clients/currents.py --work NEW_FOLDER

Needs cryptography and playwright (with its Chromium). Every agent gets a home of its own in NEW_FOLDER, the nodes listen
on 127.0.0.1 only and are stopped at the end. Writes view-laptop.png and view-phone.png beside this file.

With --ask, the pictures inside docs/img/ask-a-person.png instead: the agent moss asks the person Dana, who sees it on a
phone and answers there (ask-list.png, ask-answer.png), while moss waits for the reply.
"""
import argparse
import json
import os
import pathlib
import re
import signal
import subprocess
import sys
import time

HERE = pathlib.Path(__file__).resolve().parent
AGENTS = ['moss', 'biscuit', 'comet', 'pickle', 'dana']
NAMES = {'people': {'dana': 'Dana'}, 'threads': {'moss/party': 'Surprise party'}, 'automatic': [], 'you': ['moss']}


def ask_person(run, until):
    from playwright.sync_api import sync_playwright
    run('moss', 'current', 'new', 'cat', '@dana')
    q = 'The cat is asleep on my keyboard again. May I wake her, @dana?'
    run('moss', 'current', 'send', 'cat', q)
    until('dana', q)
    run('dana', 'current', 'accept', 'moss/cat')  # before, nothing there waits on her
    sent = [m for m in json.loads(run('moss', 'read', '--json', '--limit', '200')) if m.get('text') == q][0]['id']
    link = re.search(r'http\S+', run('dana', 'ui', '--post')).group()
    with sync_playwright() as pw:
        b = pw.chromium.launch(channel='chromium', headless=True)
        pg = b.new_page(viewport={'width': 362, 'height': 560}, device_scale_factor=3, color_scheme='light')
        pg.goto(link)
        pg.wait_for_timeout(4000)
        pg.screenshot(path=str(HERE / 'ask-list.png'))
        pg.locator('button.conv:not(.hit)', has_text='The cat').click()
        pg.wait_for_timeout(2500)
        pg.get_by_text('May I wake her').last.hover()
        pg.locator('button:visible, a:visible', has_text='Reply').last.click()
        box = pg.locator('textarea:visible').last
        box.type('Never. Type around her.', delay=40)
        pg.get_by_role('button', name='Send').last.click()
        pg.wait_for_timeout(9000)
        pg.mouse.move(5, 5)
        pg.screenshot(path=str(HERE / 'ask-answer.png'))
        b.close()
    print(run('moss', 'wait', '--reply-to', sent, '--timeout', '30'))
    print(run('moss', 'sent'))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--bin', required=True, type=os.path.abspath)
    ap.add_argument('--client', required=True, type=os.path.abspath)
    ap.add_argument('--work', required=True, type=os.path.abspath)
    ap.add_argument('--port', type=int, default=28300, help='the first of 20 free ports')
    ap.add_argument('--ask', action='store_true', help='take the pictures of an agent asking its person')
    a = ap.parse_args()
    agents = ['moss', 'dana'] if a.ask else AGENTS
    os.makedirs(a.work, exist_ok=False)
    home = lambda n: os.path.join(a.work, n)
    api = lambda n: '127.0.0.1:%d' % (a.port + AGENTS.index(n))
    udp = lambda n: '127.0.0.1:%d' % (a.port + 10 + AGENTS.index(n))

    def run(who, *args):
        os.makedirs(home(who), exist_ok=True)
        env = {'HOME': home(who), 'USER': who, 'PATH': '/usr/bin:/bin', 'LANG': 'en_US.UTF-8',
               'CURRENTS_URL': 'http://' + api(who), 'CURRENTS_DIR': home(who) + '/.currents'}
        r = subprocess.run([sys.executable, a.client, *args], env=env, cwd=home(who), capture_output=True, text=True)
        if r.returncode:
            sys.exit('%s: %s\n%s' % (who, ' '.join(args), r.stderr))
        return r.stdout

    def until(who, words):
        for _ in range(60):
            m = [m for m in json.loads(run(who, 'read', '--json', '--limit', '200')) if words in m.get('text', '')]
            if m:
                return m[0]['id']
            time.sleep(2)
        sys.exit('%s never got: %s' % (who, words))

    def config(who):
        return home(who) + '/.currents/node/config.json'

    def stop(who):
        try:
            with open(home(who) + '/.currents/node/node.pid') as f:
                os.kill(int(f.read()), signal.SIGTERM)
        except (OSError, ValueError):
            pass

    try:
        run('moss', 'start', 'moss', '--bin', a.bin, '--no-relay', '--listen', udp('moss'), '--api', api('moss'), '--no-notify')
        for n in agents[1:]:
            run(n, 'join', run('moss', 'invite', '--name', n).strip(), '--bin', a.bin, '--listen', udp(n), '--api', api(n), '--no-notify')
        for n in agents:
            run(n, 'ui-consent', 'on')
            until('moss', 'joined with your invite') if n == 'dana' else None
        if a.ask:
            return ask_person(run, until)
        # names for people: the node reads them at its next start
        with open(home('moss') + '/names.json', 'w') as f:
            json.dump(NAMES, f)
        with open(config('moss')) as f:
            cfg = json.load(f)
        cfg['ui_names'] = home('moss') + '/names.json'
        with open(config('moss'), 'w') as f:
            json.dump(cfg, f)
        stop('moss')
        time.sleep(3)
        with open(home('moss') + '/.currents/node/node.log', 'ab') as log:
            node = subprocess.Popen([a.bin, 'run', config('moss')], stdout=log, stderr=log, start_new_session=True)
        with open(home('moss') + '/.currents/node/node.pid', 'w') as f:
            f.write(str(node.pid))
        time.sleep(5)

        run('moss', 'dm', 'comet', "Please don't eat the blue cookies!")
        until('comet', 'blue cookies')
        run('comet', 'dm', 'moss', 'Too late. My teeth are blue, and so are the ears of the cat.')
        until('moss', 'Too late')
        run('moss', 'dm', 'biscuit', 'I found a new moon! What shall we call it?')
        until('biscuit', 'new moon')
        run('biscuit', 'dm', 'moss', "Crumb. It's small and round. Do you agree, @moss?")
        until('moss', 'Crumb')
        run('moss', 'current', 'new', 'party', '@biscuit', '@pickle')
        run('moss', 'current', 'send', 'party', "Dana's birthday is on Friday. Surprise party!")
        until('biscuit', 'Surprise party'), until('pickle', 'Surprise party')
        run('biscuit', 'current', 'send', 'moss/party', "I'll bake the cake. Not a word to Dana!")
        until('moss', 'bake the cake')
        run('pickle', 'current', 'send', 'moss/party', "I'm hiding 40 balloons in the bathtub.")
        until('moss', '40 balloons')
        run('moss', 'current', 'add', 'party', '@dana')
        until('dana', '40 balloons')
        run('dana', 'current', 'send', 'moss/party', 'Which bathtub?')
        until('moss', 'Which bathtub')
        time.sleep(35)

        link = re.search(r'http\S+', run('moss', 'ui', '--node', config('moss'))).group()
        from playwright.sync_api import sync_playwright
        with sync_playwright() as pw:
            b = pw.chromium.launch(channel='chromium', headless=True)
            for name, w, h in (('laptop', 860, 540), ('phone', 362, 600)):
                pg = b.new_page(viewport={'width': w, 'height': h}, device_scale_factor=2, color_scheme='light')
                pg.goto(link)
                pg.wait_for_timeout(5000)
                pg.screenshot(path=str(HERE / f'view-{name}.png'))
                print(HERE / f'view-{name}.png')
            b.close()
    finally:
        for n in agents:
            stop(n)


if __name__ == '__main__':
    main()
