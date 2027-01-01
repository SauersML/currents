#!/usr/bin/env python3
"""The job `install` in system.yml is played in parts on Windows, and each step's `if` says in which. A step that fits no part would run
nowhere, or one for every system not on Windows, and nothing would be red. Here it is: also when a step names a part that there isn't, or has an `if` this can't read.

  python3 .github/install_parts.py [system.yml]
"""
import os
import re
import sys

FILE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "workflows", "system.yml")


def steps_of(text):
    """(the parts on Windows, those elsewhere, [(name of the step, its `if` or "", its id or "")]) of the job install."""
    job = re.search(r"^  install:\n(.*?)(?=^  \S|\Z)", text, re.M | re.S)[1]
    parts = re.search(r"part: \$\{\{ fromJSON\(inputs\.exe && '(\[.*?\])' \|\| '(\[.*?\])'\) \}\}", job)
    steps = []
    for one in re.split(r"^      - ", job.split("\n    steps:\n", 1)[1], flags=re.M)[1:]:
        one = re.sub(r"\A&\w+\n +", "", one)
        name = re.search(r"^ *name: (.*)", one, re.M) or re.search(r"^ *uses: (\S+)", one, re.M) or re.search(r"^ *run: (.*)", one, re.M)
        cond = re.search(r"^ *if: (.*?)(?: +#.*)?$", one, re.M)
        known = re.search(r"^ *id: (\S+)", one, re.M)
        steps.append((name[1] if name else one.split("\n")[0], cond[1] if cond else "", known[1] if known else ""))
    return re.findall(r'"(.*?)"', parts[1]), re.findall(r'"(.*?)"', parts[2]), steps


def runs(cond, system, asset, part):
    """Whether a step with this `if` runs there, as long as nothing before it has failed. ValueError: it can't be read."""
    said = re.sub(r"\A\$\{\{(.*)\}\}\Z", r"\1", cond).strip()
    code, at = "", 0
    known = [(r"\s+", lambda m: " "), (r"&&", lambda m: " and "), (r"\|\|", lambda m: " or "), (r"[()]", lambda m: m[0]), (r"[!=]=", lambda m: m[0]), (r"!", lambda m: " not "),
             (r"'[^']*'", lambda m: repr(m[0][1:-1])), (r"runner\.os", lambda m: "system"), (r"inputs\.asset", lambda m: "asset"),
             (r"success\(\)", lambda m: "True"), (r"steps\.\w+\.outcome == 'failure'", lambda m: "False"),
             (r"matrix\.part", lambda m: "part"), (r"startsWith\(matrix\.part, ('[^']*')\)", lambda m: "part.startswith(%s)" % m[1])]
    while at < len(said):
        m, to = next(((m, to) for rule, to in known for m in [re.compile(rule).match(said, at)] if m), (None, None))
        if not m:
            raise ValueError(said[at:])
        code, at = code + to(m), m.end()
    try:
        return not said or bool(eval(code.strip(), {"__builtins__": {}}, {"system": system, "asset": asset, "part": part}))
    except SyntaxError as e:
        raise ValueError(code) from e


def wrong(text):
    windows, elsewhere, steps = steps_of(text)
    said, where = [], [("Windows", "x86_64-windows.exe", p) for p in windows] + [(s, a + s.lower(), p) for s in ("Linux", "macOS") for a in ("x86_64-", "aarch64-") for p in elsewhere]
    for at_step, (name, cond, _) in enumerate(steps):
        for one in re.findall(r"steps\.([\w-]+)", cond):  # GitHub takes an unknown one as empty and says nothing
            if one not in [i for _, _, i in steps[:at_step]]:
                said.append("%s: no step before it has the id %r" % (name, one))
        for start, part in re.findall(r"(startsWith\()?matrix\.part(?:, | [!=]= )'([^']*)'", cond):
            if not any(p.startswith(part) if start else p == part for p in windows + elsewhere):
                said.append("%s: there is no part %r" % (name, part))
        try:
            if not any(runs(cond, *at) for at in where):
                said.append("%s: runs nowhere: %s" % (name, cond))
            elif not re.search(r"runner\.os|inputs\.asset", cond) and not any(runs(cond, *at) for at in where if at[0] == "Windows"):
                said.append("%s: is for every system, and runs in no part on Windows: %s" % (name, cond))
        except ValueError as e:
            said.append("%s: its `if` can't be read here, from %r on" % (name, str(e)))
    return said, windows, steps


def main():
    with open(sys.argv[1] if sys.argv[1:] else FILE, encoding="utf-8") as f:
        text = f.read()
    said, parts, steps = wrong(text)
    # The check itself: each of these mistakes has to be seen.
    for a, b in () if said else (("matrix.part == 'update'", "matrix.part == 'updates'"), ("startsWith(matrix.part, 'after ')", "startsWith(matrix.part, 'since ')"),
                 ("steps.little_room.outcome", "steps.littleroom.outcome"), ("id: little_room", "id: little_rooms"),
                 ("(success() || steps.little_room.outcome == 'failure')", "steps.little_room.outcome == 'failure'"), ("success()", "always()"),
                 ("steps.little_room.outcome == 'failure'", "steps.little_room.outcome == 'skipped'"),
                 ("matrix.part == 'install'", "matrix.part == 'install' && matrix.part == 'update'"), ("matrix.part == 'install'", "contains(matrix.part, 'install')"),
                                    ("matrix.part != 'update' && !startsWith(matrix.part, 'after ')", "matrix.part == 'all'")):
        if a not in text or len(wrong(text.replace(a, b, 1))[0]) <= len(said):
            said.append("this check doesn't see it when %s becomes %s" % (a, b))
    for line in said:
        print("FAIL " + line)
    for part in parts if not said else ():
        print("%s: %s" % (part, ", ".join(n for n, c, _ in steps if c and runs(c, "Windows", "x86_64-windows.exe", part))))
    print("%d steps in %d parts on Windows, %d wrong" % (len(steps), len(parts), len(said)))
    return 1 if said else 0


if __name__ == "__main__":
    sys.exit(main())
