#!/usr/bin/env python3
""".github/draft_release.py against a stand-in for gh: uploads that break off, drafts left behind, a published release.

  python3 tests/draft_release.py
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
SHA = "a" * 40
GH = '''#!%s
import hashlib, json, os, sys
state = os.environ["GH_STATE"]
s = json.load(open(state))
a = sys.argv[1:]
def end(out="", bad=None):
    json.dump(s, open(state, "w"))
    if bad: sys.stderr.write(bad); sys.exit(1)
    print(out); sys.exit()
def lines(x): end("\\n".join(map(json.dumps, x)))
if a[:2] == ["release", "upload"]:
    name, data = os.path.basename(a[3]), open(a[3], "rb").read()
    s["log"].append("upload " + name)
    r = [r for r in s["releases"] if r["tag_name"] == a[2]][0]
    if any(x["name"] == name for x in r["assets"]): end(bad="asset under the same name already exists")
    how = s["bad"].get(name, []).pop(0) if s["bad"].get(name) else "ok"
    if how == "nothing": end(bad="HTTP 408: Upload body timed out due to inactivity")
    s["n"] += 1
    x = {"id": s["n"], "name": name, "state": "uploaded", "size": len(data), "digest": "sha256:" + hashlib.sha256(data).hexdigest()}
    if how == "half": x.update(state="starter", size=0, digest=None)
    if how == "wrong": x["digest"] = "sha256:0"
    r["assets"].append(x)
    end(bad=None if how in ("ok", "wrong") else "HTTP 502")
path = a[1].split("?")[0].split("/", 3)[3]
if path.startswith("commits/refs/tags/"): end(s["tag_at"])
if path == "releases" and "POST" in a:
    s["n"] += 1; s["log"].append("create")
    s["releases"].append(dict(json.load(sys.stdin), id=s["n"], assets=[]))
    if s["bad"].get("create"): end(bad=s["bad"]["create"].pop(0))
    end(json.dumps(s["releases"][-1]))
if path == "releases": lines(s["releases"])
if path.startswith("releases/assets/") and "DELETE" in a:
    s["log"].append("delete")
    for r in s["releases"]: r["assets"] = [x for x in r["assets"] if str(x["id"]) != path.split("/")[2]]
    end()
r = [r for r in s["releases"] if str(r["id"]) == path.split("/")[1]][0]
if path.endswith("/assets"): lines(r["assets"])
end(json.dumps(r))
'''
failed = []


def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "" if ok else "  | %s" % detail))
    if not ok:
        failed.append(what)


def main():
    with tempfile.TemporaryDirectory() as t:
        dist, state = os.path.join(t, "dist"), os.path.join(t, "state")
        os.makedirs(os.path.join(t, "bin"))
        os.mkdir(dist)
        gh = os.path.join(t, "bin", "gh")
        with open(gh, "w") as f:
            f.write(GH % sys.executable)
        os.chmod(gh, 0o755)
        files = {"a": b"tea", "b": b"cake" * 1000, "c": b"bread"}
        for n, data in files.items():
            with open(os.path.join(dist, n), "wb") as f:
                f.write(data)
        with open(os.path.join(t, "notes"), "w") as f:
            f.write("What is new")

        def asset(name, i, data=None):
            data = files[name] if data is None else data
            return {"id": i, "name": name, "state": "uploaded", "size": len(data), "digest": "sha256:" + hashlib.sha256(data).hexdigest()}

        def release(draft=True, commit=SHA, tag="v1.0.0", assets=(), i=50):
            return {"id": i, "tag_name": tag, "draft": draft, "target_commitish": commit, "assets": list(assets)}

        def play(releases=(), bad=None, tag_at=SHA, tag="v1.0.0"):
            with open(state, "w") as f:
                json.dump({"releases": list(releases), "bad": bad or {}, "tag_at": tag_at, "log": [], "n": 100}, f)
            env = dict(os.environ, PATH=os.path.join(t, "bin") + os.pathsep + os.environ["PATH"], GH_STATE=state, GITHUB_REPOSITORY="moss/reef")
            p = subprocess.run([sys.executable, os.path.join(HERE, "..", ".github", "draft_release.py"), tag, SHA, dist,
                                "--notes", os.path.join(t, "notes"), "--wait", "0"], env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            with open(state) as f:
                s = json.load(f)
            return p.returncode, p.stdout.decode(), s

        def whole(r):
            return sorted((x["name"], x["size"], x["digest"]) for x in r["assets"]) == sorted((n, len(d), "sha256:" + hashlib.sha256(d).hexdigest()) for n, d in files.items())

        rc, out, s = play()
        r = s["releases"][0]
        check("a new draft gets every file", rc == 0 and whole(r) and r["draft"] and r["target_commitish"] == SHA and r["body"] == "What is new" and not r["prerelease"], out)
        rc, out, s = play(tag="v1.0.0-rc1")
        check("a tag with a hyphen is a prerelease", rc == 0 and s["releases"][0]["prerelease"], out)
        rc, out, s = play(bad={"b": ["nothing", "half"], "c": ["wrong"]})
        check("uploads that break off, stay half or arrive wrong", rc == 0 and whole(s["releases"][0]), out)
        rc, out, s = play(bad={"b": ["nothing", "nothing", "half", "half"]})
        check("four uploads that break off, and the fifth works", rc == 0 and whole(s["releases"][0]) and s["log"].count("upload b") == 5 and s["log"].count("upload a") == 1, out)
        rc, out, s = play(bad={"b": ["nothing"] * 5})
        check("five are the end, and the draft stays", rc != 0 and s["releases"][0]["draft"] and [x["name"] for x in s["releases"][0]["assets"]] == ["a"], out)
        rc, out, s = play(s["releases"])
        check("the next run goes on with it", rc == 0 and whole(s["releases"][0]) and len(s["releases"]) == 1 and s["log"] == ["upload b", "upload c"], out)
        rc, out, s = play(bad={"create": ["HTTP 502"]})
        check("a draft that was made though the answer was lost is not made twice", rc == 0 and len(s["releases"]) == 1 and whole(s["releases"][0]), out)
        rc, out, s = play([release(assets=[asset("a", 1, b"old"), dict(asset("b", 2), state="starter")])])
        check("wrong and half files are replaced", rc == 0 and whole(s["releases"][0]) and s["log"].count("delete") == 2, out)
        for what, there, words in (("a published release", [release(draft=False)], "published already"), ("a draft for another commit", [release(commit="main")], "not for"),
                                   ("two drafts", [release(), release(i=51)], "2 drafts")):
            rc, out, s = play(there)
            check("%s is left as it is" % what, rc != 0 and words in out and s["releases"] == there and not s["log"], out)
        rc, out, s = play(tag_at="b" * 40)
        check("a tag that is elsewhere makes no draft", rc != 0 and not s["releases"], out)
        rc, out, s = play([release(tag="v0.9.0", draft=False)])
        check("another tag's release changes nothing", rc == 0 and len(s["releases"]) == 2 and not s["releases"][0]["assets"], out)
        rc, out, s = play([release(assets=[asset("a", 1), dict(asset("a", 2), name="stranger")])])
        check("a file that isn't ours is red", rc != 0 and "stranger is not right" in out, out)
    print("\n%d failed" % len(failed))
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
