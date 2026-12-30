#!/usr/bin/env python3
"""Whether .github/release_inputs.py notices each change that it is there for.

  python3 tests/release_inputs.py
"""
import hashlib
import json
import os
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, ".github"))
import agent_programs  # noqa: E402
from release_inputs import HERE, IMAGE, LEADS, RIGHTS, STEPS, WITHOUT, moving, newest_apart, not_allowed, wrong_in, wrong_sums  # noqa: E402

failed = 0


def check(what, ok, detail=""):
    global failed
    failed += not ok
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  %s" % (detail,)))


def text(name):
    with open(os.path.join(ROOT, ".github", "workflows", name), encoding="utf-8") as f:
        return f.read()


def noticed(what, file, old, new, says):
    t = text(file)
    got = wrong_in(file, t.replace(old, new, 1))
    check(what, old in t and not wrong_in(file, t) and any(says in w for w in got), got or "not noticed")


noticed("a published program built with a cache at a tag", "system.yml", "        %s\n" % WITHOUT, "", "restores a cache at a tag")
noticed("the Mac's program with the cache of the tests", "system.yml", "      - *cache\n", "      - *rust_cache\n", "restores a cache at a tag")
for step in ("&cache", "&rust_cache"):
    t = text("system.yml")
    at = t.index("      - %s\n" % step)
    got = wrong_in("system.yml", t[:at] + t[at:].replace("          %s\n" % IMAGE, "", 1))
    check("a Mac's cache that doesn't say on which image it was made (%s)" % step, any("which image" in w for w in got), got or "not noticed")
noticed("a workflow that says nothing", "walk.yml", "cache-mode: read\n", "", "has to say")
noticed("a workflow that may write as a whole", "agents.yml", "cache-mode: none\n", "cache-mode: write\n", "has to say")
noticed("a job that may write and isn't one of those", "codex.yml", "    timeout-minutes: 60\n", "    timeout-minutes: 60\n    cache-mode: write\n", "not one of those")
noticed("a program from outside in a job that may write", "build.yml", "      - name: Build this node\n", "      - run: npm ci\n      - name: Build this node\n", "from outside")
noticed("a package without its SHA-256 there", "system.yml", "        name: Build the tests\n", "        name: Build the tests\n      - run: python3 -m pip install pytest\n", "from outside")
noticed("an action by a name that can move", "build.yml", "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1", "actions/checkout@v7", "not fixed to a commit")
noticed("a cache in the job that signs", "build.yml", "    needs: [build, signature, apple, taken-out]\n    runs-on: ubuntu-24.04\n    cache-mode: none\n",
        "    needs: [build, signature, apple, taken-out]\n    runs-on: ubuntu-24.04\n", "signs or publishes")
noticed("the newest of an agent program, in the release's own run", "codex.yml", "      - name: New mail wakes Codex\n",
        "      - run: npm install -g @openai/codex\n      - name: New mail wakes Codex\n", "without a sum")
noticed("an installer straight from a web address", "walk.yml", "      - name: The way\n", "      - run: curl -fsSL https://example.org/install.sh | bash\n      - name: The way\n", "without a sum")
# What holds for a whole workflow, and who may write.
END = "\n  more:\n    runs-on: ubuntu-24.04\n    permissions:%s\n    steps:\n      - run: x\n"
for what, file, more, says in (
        ("a shell for all jobs, below them", "build.yml", "\ndefaults:\n  run:\n    shell: bash -c '{0}'\n", "below the jobs"),
        ("a variable for all jobs, below them", "system.yml", "\nenv: {RUSTC_WRAPPER: x}\n", "below the jobs"),
        ("rights for the whole workflow, below the jobs", "walk.yml", "\npermissions: write-all\n", "below the jobs"),
        ("another job that may sign", "build.yml", END % "\n      id-token: write\n      attestations: write", "id-token: write"),
        ("another job that may change a release", "build.yml", END % "\n      contents: write", "contents: write"),
        ("the same in another workflow", "walk.yml", END % "\n      contents: write", "contents: write"),
        ("all rights at once", "walk.yml", END % " write-all", "plain way"),
        ("rights on one line", "walk.yml", END % " {contents: write}", "plain way"),
        ("rights in quotes", "walk.yml", END % "\n      \"contents\": \"write\"", "plain way"),
        ("the word in quotes", "walk.yml", (END % " write-all").replace("permissions", '"permissions"'), "plain way"),
        ("a job on one line", "walk.yml", "\n  more: {runs-on: x, permissions: write-all, steps: [{run: x}]}\n", "plain way"),
        ("rights by an alias", "build.yml", "\n  more:\n    runs-on: x\n    permissions: *may\n", "contents: write")):
    t = text(file)
    if "*may" in more:   # the rights of `release`, taken by another job
        t = t.replace("    permissions:\n      contents: write\n", "    permissions: &may\n      contents: write\n")
    got = wrong_in(file, t + more)
    check("noticed: %s" % what, not wrong_in(file, t) and any(says in w for w in got), got or "not noticed")
noticed("one right more for a job that has some", "build.yml", "      attestations: write\n", "      attestations: write\n      contents: write\n", "contents: write")
noticed("a right for the whole workflow", "walk.yml", "  contents: read\n", "  contents: write\n", "contents: write")
noticed("a workflow that says nothing of rights", "walk.yml", "permissions:\n  contents: read\n", "", "has to say `permissions`")
agents = text("agents.yml")
others = {f: text(f) for f in os.listdir(os.path.join(ROOT, ".github", "workflows")) if f != "agents.yml"}
check("agents.yml may open the newest, as it is", newest_apart(agents, others) == [], newest_apart(agents, others))
STEP = "      - name: Currents in each of them\n"
for what, old, new in (
        ("reads caches", "cache-mode: none\n", "cache-mode: read\n"),
        ("has a job that may use caches", "    timeout-minutes: 60\n", "    timeout-minutes: 60\n    cache-mode: read\n"),
        ("restores a cache", STEP, "      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0\n" + STEP),
        ("gets a secret", STEP, "      - run: echo ${{ secrets.KEY }}\n" + STEP),
        ("gets the run's token", STEP, "      - run: echo ${{ github.token }}\n" + STEP),
        ("keeps the checkout's token", "          persist-credentials: false\n", "          persist-credentials: true\n"),
        ("may write", "  contents: read\n", "  contents: write\n"),
        ("has one more right", "  contents: read\n", "  contents: read\n  id-token: write\n"),
        ("has a job with rights of its own", "    timeout-minutes: 60\n", "    timeout-minutes: 60\n    permissions: write-all\n"),
        ("gets the token by another spelling", STEP, "      - run: echo ${{ github['token'] }}\n" + STEP),
        ("gets all that GitHub knows of the run", STEP, "      - run: echo '${{ toJSON(github) }}'\n" + STEP),
        ("runs on a machine of our own", "    runs-on: ${{ matrix.os }}\n", "    runs-on: self-hosted\n"),
        ("has a machine of our own in its list", "{os: macos-15,", "{os: self-hosted,"),
        ("can be called by another workflow", "  workflow_dispatch:\n", "  workflow_call:\n  workflow_dispatch:\n")):
    check("not once it %s" % what, old in agents and newest_apart(agents.replace(old, new, 1), others))
for what, more in (("calls it", "\n  x:\n    uses: ./.github/workflows/agents.yml\n"), ("reads its runs", "\n  x:\n    steps:\n      - run: gh run list --workflow agents.yml\n")):
    check("not once another workflow %s" % what, newest_apart(agents, dict(others, **{"build.yml": others["build.yml"] + more})))
check("not once another workflow starts after it", newest_apart(agents, dict(others, **{"x.yml": "on:\n  workflow_run:\n    workflows: [build, agents]\n    types: [completed]\n"})))
check("  nor on one line", newest_apart(agents, dict(others, **{"x.yml": "on:\n  workflow_run: {workflows: [build, agents]}\njobs:\n"})))
check("  nor on the line of `on`", newest_apart(agents, dict(others, **{"x.yml": "on: {workflow_run: {workflows: [agents]}}\njobs:\n"})))
check("not once another workflow takes a file by a run's number", newest_apart(agents, dict(others, **{"walk.yml": others["walk.yml"].replace(
    "        with: {name: \"dist-${{ matrix.os }}\", path: dist}\n", "        with: {name: model-ubuntu-24.04, path: dist, run-id: 1}\n")})))
check("  nor asks GitHub for one", newest_apart(agents, dict(others, **{"walk.yml": others["walk.yml"] + "\n      - run: gh api repos/x/y/actions/runs/1/artifacts\n"})))

# The way to a published program: only what is allowed.
with open(os.path.join(HERE, "actions", "hand-over", "action.yml"), encoding="utf-8") as f:
    every = dict(others, **{"agents.yml": agents, "hand-over": f.read()})
with open(STEPS, encoding="utf-8") as f:
    allowed = f.read()
check("the way to a published program is what is allowed", not_allowed(every, allowed) == [], not_allowed(every, allowed))
BUILD, NODE, MAC = "      - &build\n", "    outputs:\n      x86_64-macos: ${{ steps", "      - *build\n      - *package\n      - *sum\n      - *upload\n"
WATCH, CODEX = "      - run: python3 .github/apple.py watch \"$ONE\" \"$TWO\"\n", "      - run: python3 .github/apple.py watch \"$CODEX\"\n"
MORE, STOP = "      - if: steps.start.outputs.again != ''\n", "    steps:\n      - *stop_apple\n"
SHA = "@249970729cb0ef3589644e2896645e5dc5ba9c38"
for what, file, old, new in (
        ("a cache by an alias of another name", "system.yml", BUILD, "      - *other_cache\n" + BUILD),
        ("that alias with its cache elsewhere", "system.yml", BUILD, "      - *rust_cache\n" + BUILD),
        ("a cache of setup-python", "system.yml", BUILD, "      - uses: actions/setup-python%s\n        with: {cache: pip}\n" % SHA + BUILD),
        ("a program fetched and run", "system.yml", BUILD, "      - run: curl -fsSLo x https://example.org/x && chmod +x x && ./x\n" + BUILD),
        ("cargo install", "system.yml", BUILD, "      - run: cargo install sccache\n" + BUILD),
        ("a file of another run", "system.yml", BUILD, "      - uses: actions/download-artifact%s\n        with: {run-id: 1}\n" % SHA + BUILD),
        ("a build without --locked", "system.yml", "cargo build --locked --release -p", "cargo build --release -p"),
        ("the newest Rust, whatever it is", "system.yml", "          rustup default 1.100.1 ", "          rustup default stable "),
        ("a second place called build, with a tab after it", "system.yml", "      - &rust_build\n", "      - &build\t{run: x}\n      - &rust_build\n"),
        ("a container", "system.yml", NODE, "    container: example/image\n" + NODE),
        ("a variable for the whole workflow", "system.yml", "  CURRENTS_REPO: ${{ github.repository }}\n", "  CURRENTS_REPO: ${{ github.repository }}\n  RUSTC_WRAPPER: x\n"),
        ("on the Mac a step more before the program is stored", "system.yml", MAC, "      - run: npm ci\n" + MAC),
        ("on the Mac the program stored without its sum", "system.yml", MAC, MAC.replace("      - *sum\n", "")),
        ("on the Mac the program stored after the suites", "system.yml", "      - *sum\n      - *upload\n      - *suites\n", "      - *sum\n      - *suites\n      - *upload\n"),
        ("another machine for one system", "build.yml", '{"os": "windows-2025-vs2026"', '{"os": "self-hosted"'),
        ("a build that isn't told that it is published", "build.yml", "      release: ${{ startsWith(github.ref, 'refs/tags/') || inputs.pack == true }}\n", ""),
        ("the same for the Mac", "apple.yml", "      release: ${{ inputs.release }}\n", ""),
        ("pack without the sums", "build.yml", "        run: python3 .github/release_inputs.py --sums dist\n", "        run: 'true'\n"),
        ("pack that goes on when they differ", "build.yml", "        run: python3 .github/release_inputs.py --sums dist\n",
         "        continue-on-error: true\n        run: python3 .github/release_inputs.py --sums dist\n"),
        ("pack without the look at the workflows", "build.yml", "      - name: The workflows keep to the rules for a release\n        run: python3 .github/release_inputs.py\n", ""),
        ("a draft without the look at the signed files", "build.yml", "          sha256sum -c SHA256SUMS\n", ""),
        ("a line of a script behind a # in quotes", "system.yml", "          mkdir -p out\n", "          mkdir -p out; bash -c 'echo \" # \"; ./x'\n"),
        ("a program from outside in the job that waits for the Macs", "build.yml", WATCH, "      - run: npx something\n" + WATCH),
        ("our own code there", "build.yml", WATCH, "      - run: python3 tests/run.py\n" + WATCH),
        ("a file handed over there", "build.yml", WATCH, "      - uses: ./.github/actions/hand-over\n        with: {name: currents-node-aarch64-apple-darwin, path: x}\n" + WATCH),
        ("a program from outside in the job that waits for Codex", "build.yml", CODEX, "      - run: npx something\n" + CODEX),
        ("the same where part 2 plays once more", "build.yml", MORE, "      - run: npx something\n" + MORE),
        ("the same in the job that stops the runs", "build.yml", STOP, STOP + "      - run: npx something\n"),
        ("a changed hand-over", "hand-over", "    - id: first\n", "    - shell: bash\n      run: curl -fsSL https://example.org/x -o out/x\n    - id: first\n")):
    got = not_allowed(dict(every, **{file: every[file].replace(old, new, 1)}), allowed)
    check("not allowed: %s" % what, old in every[file] and got, "not in the file" if old not in every[file] else "not noticed")
held = {(file, job) for file, job, last in LEADS if not last}
check("every job of the build that may write is held to its steps", all(x in held for x in RIGHTS if x[0] == "build.yml"), sorted(set(RIGHTS) - held))
check("a comment changes nothing", not_allowed(dict(every, **{"system.yml": every["system.yml"].replace(BUILD, "      # a word\n" + BUILD, 1)}), allowed) == [])
check("an action in a composite one, by a name that can move", moving(every["hand-over"]) == [] and moving(every["hand-over"].replace("cf430e030ddbb5b0abf93d22962f4752f3646cd9", "v7")))
check("an action by such a name on one line", moving("steps: [{uses: actions/checkout@v7}]"))
for name in agent_programs.NPM:
    with open(os.path.join(agent_programs.HERE, name, "package-lock.json"), encoding="utf-8") as f:
        packages = {k: v for k, v in json.load(f)["packages"].items() if k}
    check("%s: every package has its sum" % name, packages and all(v.get("integrity", "").startswith("sha512-") for v in packages.values()))
try:
    agent_programs.checked(b"another file", hashlib.sha512(b"the file").hexdigest(), "Antigravity")
    check("Antigravity with another sum is not installed", False)
except SystemExit:
    check("Antigravity with another sum is not installed", True)
with tempfile.TemporaryDirectory() as d:
    sums = ""
    for name, data in (("currents-node-a", b"one"), ("currents-node-b.exe", b"two")):
        for n in (name, name + ".xz"):
            with open(os.path.join(d, n), "wb") as f:
                f.write(data)
        sums += "%s  %s\n" % (hashlib.sha256(data).hexdigest(), name)
    check("the programs that were built", wrong_sums(d, sums) == [], wrong_sums(d, sums))
    check("a system for which no sum came", wrong_sums(d, sums.replace(hashlib.sha256(b"two").hexdigest(), "")))
    check("a system that is missing in the sums", wrong_sums(d, sums.split("\n")[0]))
    check("no sums at all", wrong_sums(d, "\n"))
    with open(os.path.join(d, "currents-node-b.exe"), "wb") as f:
        f.write(b"swapped")
    check("a program that was replaced on the way", "is not the program" in "".join(wrong_sums(d, sums)))
print("%d failed" % failed)
sys.exit(1 if failed else 0)
