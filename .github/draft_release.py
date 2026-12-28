#!/usr/bin/env python3
"""Drafts the release of a tag from a folder of files, and goes on after an upload that broke off.

  python3 .github/draft_release.py TAG COMMIT DIST --notes FILE [--tries 5] [--wait 5]

The draft is made first, then each file is uploaded by itself, with some tries. At the end the draft has to hold exactly the files of
DIST: names, sizes and SHA-256, as GitHub gives them. A draft that an earlier try left behind is gone on with if it is for the same tag
and commit: a file that is there and right stays, a wrong or half one is replaced. A published release is never touched.
Needs gh with a token that may write releases, and GITHUB_REPOSITORY.
"""
import argparse
import hashlib
import json
import os
import subprocess
import sys
import time

REPO = "repos/" + os.environ.get("GITHUB_REPOSITORY", "")


class Failed(Exception):
    pass


def gh(*args, stdin=None):
    try:
        p = subprocess.run(["gh"] + list(args), input=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=600)
    except subprocess.TimeoutExpired:
        raise Failed("gh %s: no end after 10 minutes" % " ".join(args[:3]))
    if p.returncode:
        raise Failed("gh %s: %s" % (" ".join(args[:3]), (p.stderr or p.stdout).decode(errors="replace").strip()[:500]))
    return p.stdout.decode()


def every(path):
    return [json.loads(x) for x in gh("api", "%s/%s?per_page=100" % (REPO, path), "--paginate", "--jq", ".[]").split("\n") if x]


def tried(what, tries, wait, f):
    """F, again after a failure: what broke off may have worked all the same, so F looks first."""
    for n in range(1, tries + 1):
        try:
            return f()
        except Failed as e:
            print("%s, try %d of %d: %s" % (what, n, tries, e), flush=True)
            if n == tries:
                sys.exit("%s did not work in %d tries. Run this job again: it goes on with the draft." % (what, tries))
            time.sleep(min(60, wait * 2 ** (n - 1)))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("tag")
    ap.add_argument("commit")
    ap.add_argument("dist")
    ap.add_argument("--notes", required=True)
    ap.add_argument("--tries", type=int, default=5)
    ap.add_argument("--wait", type=float, default=5, help="seconds before the second try; then twice as long each time")
    a = ap.parse_args()
    files = {}
    for name in sorted(os.listdir(a.dist)):
        with open(os.path.join(a.dist, name), "rb") as f:
            data = f.read()
        files[name] = (len(data), "sha256:" + hashlib.sha256(data).hexdigest())
    if not files:
        sys.exit("%s is empty" % a.dist)
    with open(a.notes, encoding="utf-8") as f:
        notes = f.read()

    at = tried("the tag", a.tries, a.wait, lambda: gh("api", "%s/commits/refs/tags/%s" % (REPO, a.tag), "--jq", ".sha").strip())
    if at != a.commit:
        sys.exit("%s is at %s, not at %s" % (a.tag, at, a.commit))

    def draft():
        there = [r for r in every("releases") if r["tag_name"] == a.tag]
        if any(not r["draft"] for r in there):
            sys.exit("%s is published already: nothing was changed" % a.tag)
        if len(there) > 1:
            sys.exit("%s has %d drafts: delete all but one, then run this again" % (a.tag, len(there)))
        if there:
            if there[0]["target_commitish"] != a.commit:
                sys.exit("%s has a draft for %s, not for %s: delete it, then run this again" % (a.tag, there[0]["target_commitish"], a.commit))
            print("going on with the draft that is there")
            return there[0]["id"]
        # A tag with a hyphen (v0.2.0-rc1) is a prerelease.
        new = {"tag_name": a.tag, "target_commitish": a.commit, "name": "Currents " + a.tag, "body": notes, "draft": True, "prerelease": "-" in a.tag}
        return json.loads(gh("api", REPO + "/releases", "--method", "POST", "--input", "-", stdin=json.dumps(new).encode()))["id"]

    release = tried("the draft", a.tries, a.wait, draft)

    def right(asset):
        return asset["state"] == "uploaded" and (asset["size"], asset.get("digest")) == files.get(asset["name"])

    def upload(name):
        if not json.loads(gh("api", "%s/releases/%s" % (REPO, release)))["draft"]:
            sys.exit("%s was published meanwhile: nothing more was changed" % a.tag)
        def there():
            return [x for x in every("releases/%s/assets" % release) if x["name"] == name]

        for asset in there():
            if right(asset):
                return
            gh("api", "%s/releases/assets/%s" % (REPO, asset["id"]), "--method", "DELETE")
        gh("release", "upload", a.tag, os.path.join(a.dist, name), "--repo", REPO[len("repos/"):])
        if not any(right(x) for x in there()):
            raise Failed("it is not there as it was sent")

    for name in files:
        tried(name, a.tries, a.wait, lambda: upload(name))
        print("%s: %d bytes" % (name, files[name][0]), flush=True)

    def complete():
        there = every("releases/%s/assets" % release)
        wrong = ["%s is not right: %s, %s bytes, %s" % (x["name"], x["state"], x["size"], x.get("digest")) for x in there if not right(x)]
        wrong += ["%s is missing" % n for n in files if n not in [x["name"] for x in there]]
        if wrong:
            raise Failed("; ".join(wrong))

    tried("the comparison", a.tries, a.wait, complete)
    print("%s: a draft with %d files, each with the size and SHA-256 of ours" % (a.tag, len(files)))


if __name__ == "__main__":
    main()
