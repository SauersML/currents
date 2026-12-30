#!/usr/bin/env python3
"""A release is made from its own commit and in its own run.

  python3 .github/release_inputs.py [FOLDER]        whether the workflows keep to it
  python3 .github/release_inputs.py --write         after a wanted change: writes .github/release-steps.txt anew, to be read and committed
  python3 .github/release_inputs.py --sums DIST     whether the programs in DIST are those of $SUMS, a line for each: SHA-256, name

1. The job that builds a published program restores no cache: it builds everything anew.
   A cache of the Macs with Apple Silicon is only for the image that it was made on: the two parts are to come to the same bytes.
2. Every workflow says `cache-mode`, and at most `read`. Only the jobs in WRITE may store a cache, and they run no programs from outside.
3. Every action is fixed to a commit.
4. The SHA-256 of each program goes from the job that built it to the job that signs as an output of that job, and is compared there.
5. The agent programs that walk.yml and codex.yml open, and what those take from PyPI, are at versions whose sums are here. One exception:
   agents.yml opens the newest ones, as long as it has no cache, no secrets and only the right to read, and nothing takes a file from it.
6. What leads to a published program does just what is written in .github/release-steps.txt: every step that builds, hands over, compares, signs
   and drafts it, every job of the build that may write anything, and what holds for them all. Anything else is red.
7. Only the jobs in RIGHTS may write anything, and only what stands there. What holds for a whole workflow stands above its jobs.
"""
import difflib
import hashlib
import os
import re
import sys

WRITE = {"audit.yml": {"audit"}, "fuzz.yml": {"fuzz"}, "apple.yml": {"part"}, "build.yml": {"build", "older-nodes", "taken-out"}, "system.yml": {"node", "rust", "mac", "mac-two"}}
SIGNS = {"build.yml": {"pack", "release"}}
WITHOUT = "if: ${{ !(inputs.release || startsWith(github.ref, 'refs/tags/')) }}"
IMAGE = "env-vars: ${{ inputs.os == 'macos-15' && 'ImageOS ImageVersion' || '' }}"
OUTSIDE = re.compile(r"\bnpm |\bnpx |setup-bun|setup-node|playwright|\| *(?:ba)?sh\b|pip install(?![^\n]*(?:requirements\.txt))")


RIGHTS = {("again.yml", "again"): {"actions"}, ("build.yml", "apple-start"): {"actions"}, ("build.yml", "apple-more"): {"actions"},
          ("build.yml", "apple-watch"): {"actions"}, ("build.yml", "apple-codex"): {"actions"},
          ("build.yml", "apple-stop"): {"actions"}, ("build.yml", "pack"): {"id-token", "attestations"}, ("build.yml", "release"): {"contents"}}
NEWEST = "agents.yml"
OTHER_RUNS = {"system.yml", "signed-trial.yml"}   # these take a file from another run: of the build's own node, and of a release
HERE = os.path.dirname(os.path.abspath(__file__))
STEPS = os.path.join(HERE, "release-steps.txt")
# What leads to a published program: (file, job, the last step that matters). No job: what stands above all jobs.
LEADS = (("system.yml", "", ""), ("system.yml", "node", ""), ("system.yml", "mac", "*upload"),
         ("apple.yml", "", ""), ("apple.yml", "part", ""),
         ("build.yml", "", ""), ("build.yml", "changes", ""), ("build.yml", "build", ""), ("build.yml", "apple-start", ""),
         ("build.yml", "apple-watch", ""), ("build.yml", "apple-more", ""), ("build.yml", "apple", ""), ("build.yml", "apple-codex", ""), ("build.yml", "apple-stop", ""),
         ("build.yml", "pack", ""), ("build.yml", "release", ""))
NO_SUM = re.compile(r"\bnpm (?:install|i|exec)\b|\bnpx |\| *(?:ba)?sh\b|\biex\b|pip install(?![^\n]*--require-hashes)")


def jobs_of(text):
    """{job: its lines}, without comments."""
    text = "\n".join(line for line in text.split("\n") if not line.lstrip().startswith("#"))
    parts = re.split(r"^  ([\w-]+):[^\n]*$", text[text.index("\njobs:"):], flags=re.M)
    return dict(zip(parts[1::2], parts[2::2]))


def bare(text):
    """TEXT without lines that are empty or only a comment. What follows a # in a line stays: in quotes it isn't a comment."""
    return "\n".join(line.rstrip() for line in text.split("\n") if line.strip() and not line.lstrip().startswith("#"))


def written_out(text, part):
    """PART of TEXT with each alias replaced by what it stands for."""
    def one(name):
        m = re.findall(r"^( *)(.*?)&%s(?= |$)(.*)\n((?:\1 +.*(?:\n|$))*)" % re.escape(name), text, re.M)
        places = len(re.findall(r"&%s(?![\w-])" % re.escape(name), text))   # also one that the line above doesn't take, as with a tab after it
        if len(m) != 1 or places != 1:
            raise ValueError("%d places are called %s" % (places, name))
        return m[0]
    out = []
    for line in part.split("\n"):
        m = re.match(r"^( *(?:- |[\w-]+: ))\*([\w-]+)$", line)
        if m:
            _, _, rest, body = one(m[2])
            out.append(m[1].rstrip() + rest)
            out += written_out(text, body.rstrip("\n")).split("\n") if body else []
        else:
            out.append(re.sub(r"^( *(?:- |[\w-]+: ))&[\w-]+ ?", r"\1", line).rstrip())
    return "\n".join(out)


def rights_in(file, text):
    """What is wrong with the rights in the workflow FILE. Only the plain way of writing them is taken, so that none is overlooked."""
    wrong = []
    above, _, below = bare(text).partition("\njobs:\n")
    for line in below.split("\n"):
        deep = len(line) - len(line.lstrip(" "))
        if deep == 0 and line:
            wrong.append("below the jobs stands: %s" % line)
        elif deep in (1, 3) or deep == 2 and not re.fullmatch(r"  [\w-]+:(?: +#.*)?", line) or deep == 4 and not re.match(r"    (?:[\w-]+:(?: |$)|- )", line):
            wrong.append("not written the plain way: %s" % line.strip())
    parts = re.split(r"^  ([\w-]+):.*\n", below, flags=re.M)
    for name, part in [("", above), *zip(parts[1::2], parts[2::2])]:
        try:
            lines = written_out(bare(text), part).split("\n")
        except ValueError as e:
            wrong.append("job %s: %s" % (name, e))
            continue
        where = "job %s" % name if name else "the whole workflow"
        for i, line in enumerate(lines):
            if not re.search(r"\bpermissions\b", line) or re.search(r"^ *(?:- )?(?:name|description): ", line):
                continue
            m = re.fullmatch(r"( *)permissions:(?: (\{\}))?(?: +#.*)?", line)
            if not m or len(m[1]) != (4 if name else 0):
                wrong.append("%s: rights not written the plain way: %s" % (where, line.strip()))
                continue
            for more in lines[i + 1:]:
                if len(more) - len(more.lstrip(" ")) <= len(m[1]):
                    break
                one = re.fullmatch(r" *([\w-]+): (read|none|write)(?: +#.*)?", more)
                if not one or m[2]:
                    wrong.append("%s: rights not written the plain way: %s" % (where, more.strip()))
                elif one[2] == "write" and one[1] not in RIGHTS.get((file, name), ()):
                    wrong.append("%s may not have the right `%s: write`" % (where, one[1]))
    if not re.search(r"^permissions:", above, re.M):
        wrong.append("the workflow has to say `permissions`")
    return wrong


def leading(texts):
    """What the files TEXTS do on the way to a published program, as it stands in STEPS."""
    out = []
    for file, job, last in LEADS:
        text = bare(texts[file])
        above, _, below = text.partition("\njobs:\n")
        if job:
            m = re.search(r"^  %s:\n((?:   .*(?:\n|$))*)" % re.escape(job), below, re.M)
            if not m:
                raise ValueError("%s has no job %s" % (file, job))
            part = m[1].rstrip("\n")
            if last:
                end = "\n      - %s\n" % last
                if part.count(end) != 1:
                    raise ValueError("%s, job %s: no single step %s" % (file, job, last))
                part = part[:part.index(end) + len(end) - 1]
        else:
            part = above
        out.append("=== %s, %s\n%s\n" % (file, "job %s" % job + (" up to %s" % last if last else "") if job else "above the jobs", written_out(text, part)))
    out.append("=== hand-over\n%s\n" % bare(texts["hand-over"]))
    return "\n".join(out)


def not_allowed(texts, allowed):
    try:
        now = leading(texts)
    except ValueError as e:
        return ["on the way to a published program: %s" % e]
    diff = [x for x in difflib.unified_diff(allowed.split("\n"), now.split("\n"), "allowed", "now", n=2, lineterm="")]
    return ["the way to a published program is not what .github/release-steps.txt allows (wanted? --write, and read it):\n" + "\n".join(diff)] if diff else []


def newest_apart(text, others):
    """What the exception NEWEST has beyond its four conditions. OTHERS: {file: text} of the other workflows."""
    said = "\n".join(line for line in text.split("\n") if not line.lstrip().startswith("#"))
    wrong = []
    if re.findall(r"^ *cache-mode: *(\S+)", said, re.M) != ["none"] or re.search(r"rust-cache|actions/cache", said):
        wrong.append("`cache-mode: none` for all of it, and no cache")
    if re.search(r"\bsecrets\b|github\.token|GITHUB_TOKEN|^ *environment:", said, re.M) or said.count("persist-credentials: false") != said.count("actions/checkout@"):
        wrong.append("no secrets, and no token left by the checkout")
    if [x for x in re.findall(r"\$\{\{(.*?)\}\}", said, re.S) if re.search(r"\b(?!github\.repository\b)(?:github|secrets|vars|steps|needs|jobs)\b", re.sub(r"'[^']*'(?!\s*\])", "", x))]:
        wrong.append("of what GitHub knows only the name of the repository")
    machines = re.findall(r"\bos: ([^,}\s]+)", said)
    if re.findall(r"^ *runs-on: *(.*)", said, re.M) != ["${{ matrix.os }}"] or not machines or [m for m in machines if not re.fullmatch(r"(ubuntu|macos|windows)-[\w.-]+", m)]:
        wrong.append("only GitHub's own machines")
    if not re.search(r"^permissions:\n  contents: read\n(?! )", said, re.M) or len(re.findall(r"^ *permissions:", said, re.M)) != 1:
        wrong.append("`contents: read` and no other permission")
    starts = re.search(r"^on:\n((?:[ #].*\n)*)", said, re.M)
    if not starts or set(re.findall(r"^  ([\w-]+):", starts[1], re.M)) - {"schedule", "workflow_dispatch"}:
        wrong.append("started only by the clock and by hand")
    name = re.search(r"^name: (.*)", said, re.M)
    name = name[1] if name else NEWEST
    for file, other in sorted(others.items()):
        other = bare(other)
        after = re.search(r"\bworkflow_run\b.*?(?=^\S|\Z)", other.partition("\njobs:")[0], re.M | re.S)
        if NEWEST in other or after and (re.search(r"\b%s\b" % re.escape(name), after[0]) or "workflows" not in after[0]):
            wrong.append("nothing takes from it, but %s names it" % file)
        if file not in OTHER_RUNS and re.search(r"\brun-id\b|gh run download|\bactions/(?:runs/[^\s\"']*/)?artifacts\b", other):
            wrong.append("nothing takes from it, but %s takes files from another run, and is not one of those that may" % file)
    return ["it opens programs without a sum, which it may only with: " + w for w in wrong]


def moving(text):
    """The actions in TEXT that are not fixed to a commit."""
    return ["%s is not fixed to a commit" % m for m in re.findall(r"\buses[\"']?\s*:\s*[\"']?([^\s\"',}]+)", bare(text))
            if not m.startswith("./") and not re.search(r"@[0-9a-f]{40}$", m)]


def wrong_in(file, text):
    wrong = []
    top = re.search(r"^cache-mode: (\S+)", text, re.M)
    if not top or top[1] not in ("none", "read"):
        wrong.append("the workflow has to say `cache-mode: read` or `none`")
    wrong += moving(text) + rights_in(file, text)
    for name, job in jobs_of(text).items():
        if file in ("walk.yml", "codex.yml") and NO_SUM.search(job):
            wrong.append("job %s takes a program without a sum: %s" % (name, NO_SUM.search(job)[0]))
        mode = re.search(r"^    cache-mode: (\S+)", job, re.M)
        if mode and mode[1] not in ("none", "read"):
            if name not in WRITE.get(file, ()):
                wrong.append("job %s may store a cache, and is not one of those that may" % name)
            outside = OUTSIDE.search(job)
            if outside:
                wrong.append("job %s may store a cache, and has a program from outside: %s" % (name, outside[0]))
        if name in SIGNS.get(file, ()) and (not mode or mode[1] != "none" or "rust-cache" in job or "actions/cache" in job):
            wrong.append("job %s signs or publishes: `cache-mode: none`, and no cache" % name)
        if file == "system.yml":
            for step in re.split(r"^      - ", job, flags=re.M):
                if "rust-cache@" in step and IMAGE not in step:
                    wrong.append("job %s has a cache whose name doesn't say on which image of the Mac it was made" % name)
        if file == "system.yml" and name in ("node", "mac"):
            for step in re.split(r"^      - ", job, flags=re.M):
                if step.startswith("*rust_cache") or re.search(r"rust-cache@|actions/cache", step) and WITHOUT not in step:
                    wrong.append("job %s builds what is published, and restores a cache at a tag" % name)
    return wrong


def wrong_sums(folder, lines):
    """What differs between the programs in FOLDER and LINES."""
    said = {}
    for line in lines.split("\n"):
        if line.strip():
            sha, _, name = line.strip().partition("  ")
            if not re.fullmatch(r"[0-9a-f]{64}", sha) or not name:
                return ["no SHA-256 came for %s" % (name or line.strip())]
            said[name] = sha
    there = {n for n in os.listdir(folder) if n.startswith("currents-node-") and not n.endswith(".xz")}
    wrong = ["%s: in one of the two only" % n for n in sorted(there ^ set(said))]
    for name in sorted(there & set(said)):
        with open(os.path.join(folder, name), "rb") as f:
            if hashlib.sha256(f.read()).hexdigest() != said[name]:
                wrong.append("%s is not the program that its job has built" % name)
    return wrong if said else ["no sums"]


def main():
    if sys.argv[1:2] == ["--sums"]:
        wrong = wrong_sums(sys.argv[2], os.environ["SUMS"])
        sys.exit("\n".join(wrong) if wrong else print("every program is the one that its job has built"))
    write = sys.argv[1:2] == ["--write"]
    folder = sys.argv[1] if len(sys.argv) > 1 and not write else os.path.join(HERE, "workflows")
    texts = {}
    for file in sorted(os.listdir(folder)):
        with open(os.path.join(folder, file), encoding="utf-8") as f:
            texts[file] = f.read()
    actions = {}
    for name in sorted(os.listdir(os.path.join(HERE, "actions"))):
        with open(os.path.join(HERE, "actions", name, "action.yml"), encoding="utf-8") as f:
            actions[name] = f.read()
    if write:
        with open(STEPS, "w", encoding="utf-8") as f:
            f.write(leading({**texts, **actions}))
    with open(STEPS, encoding="utf-8") as f:
        allowed = f.read()
    wrong = ["%s: %s" % (file, w) for file, text in texts.items() for w in wrong_in(file, text)]
    wrong += ["actions/%s: %s" % (name, w) for name, text in actions.items() for w in moving(text)]
    wrong += not_allowed({**texts, **actions}, allowed)
    if NEWEST in texts:
        wrong += ["%s: %s" % (NEWEST, w) for w in newest_apart(texts[NEWEST], {f: t for f, t in texts.items() if f != NEWEST})]
    sys.exit("\n".join(wrong) if wrong else print("the workflows keep to it"))


if __name__ == "__main__":
    main()
