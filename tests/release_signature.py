#!/usr/bin/env python3
"""The check of a release's signature (clients/check_release.py) says yes to a right one and no to everything else.

  python3 tests/release_signature.py [--second-opinion] [--roots]

A made-up Sigstore of its own (certificates, log of certificates, log of signatures) signs a made-up release, so that each
case differs from the right one in one thing only and all else is really signed. Then the real signature of v0.5.2.

--second-opinion  asks the library `sigstore` (Python 3.11 or newer) about the same bundles: it has to say the same
--roots           compares the roots written into the check with those Sigstore publishes now (needs the network;
                  .github/workflows/audit.yml does it every day)
"""
import base64
import contextlib
import copy
import datetime
import hashlib
import io
import json
import os
import struct
import sys
import tempfile
import time
import urllib.request

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "clients"))
import check_release as cr  # noqa: E402

REPO, TAG = "SauersML/currents", "v9.8.7"
GITHUB = "https://token.actions.githubusercontent.com"
NOW = datetime.datetime(2027, 3, 1, 12, 0, 0, tzinfo=datetime.timezone.utc)
FILES = {"SHA256SUMS": b"sums", "currents.py": b"client", "currents-node-x86_64-linux": b"node"}
DIGESTS = {n: hashlib.sha256(d).hexdigest() for n, d in FILES.items()}
failed = []


def check(what, ok, detail=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, "  | %s" % (detail,) if detail else ""), flush=True)
    if not ok:
        failed.append(what)


def b64(data):
    return base64.b64encode(data).decode()


def sha(data):
    return hashlib.sha256(data).digest()


def der(key):
    return key.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)


def sign(key, data):
    return key.sign(data, ec.ECDSA(hashes.SHA256()))


def tree(leaves):
    """The root of a log's tree and the path of each leaf, straight from RFC 6962, 2.1: not the way the check computes it."""
    if len(leaves) == 1:
        return sha(b"\0" + leaves[0]), [[]]
    k = 1
    while k * 2 < len(leaves):
        k *= 2
    (left, lp), (right, rp) = tree(leaves[:k]), tree(leaves[k:])
    return sha(b"\1" + left + right), [p + [right] for p in lp] + [p + [left] for p in rp]


class Sigstore:
    def __init__(self):
        self.root_key, self.issuer_key = ec.generate_private_key(ec.SECP384R1()), ec.generate_private_key(ec.SECP384R1())
        self.ct_key, self.log_key = ec.generate_private_key(ec.SECP256R1()), ec.generate_private_key(ec.SECP256R1())
        self.root = self.authority("sigstore", self.root_key, None)
        self.issuer = self.authority("sigstore-intermediate", self.issuer_key, self.root)

    def authority(self, name, key, by):
        subject = x509.Name([x509.NameAttribute(NameOID.ORGANIZATION_NAME, "made-up.dev"), x509.NameAttribute(NameOID.COMMON_NAME, name)])
        b = (x509.CertificateBuilder().subject_name(subject).issuer_name(by.subject if by else subject).public_key(key.public_key())
             .serial_number(x509.random_serial_number()).not_valid_before(NOW - datetime.timedelta(days=900))
             .not_valid_after(NOW + datetime.timedelta(days=900))
             .add_extension(x509.BasicConstraints(True, 0 if by else None), True)
             .add_extension(x509.KeyUsage(False, False, False, False, False, True, True, False, False), True)
             .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), False)
             .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(self.root_key.public_key()), False))
        if by:
            b = b.add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.CODE_SIGNING]), False)
        return b.sign(self.root_key, hashes.SHA384())

    def roots(self):
        pem = serialization.Encoding.DER
        return {"root": b64(self.root.public_bytes(pem)), "issuer": b64(self.issuer.public_bytes(pem)),
                "certificate_log": b64(der(self.ct_key)), "log": b64(der(self.log_key)), "log_name": "log.made-up.dev"}

    def trusted_root(self):
        """The same roots in the form the library reads."""
        def log(key, url):
            return {"baseUrl": url, "hashAlgorithm": "SHA2_256", "logId": {"keyId": b64(sha(der(key)))},
                    "publicKey": {"rawBytes": b64(der(key)), "keyDetails": "PKIX_ECDSA_P256_SHA_256", "validFor": {"start": "2020-01-01T00:00:00Z"}}}
        r = self.roots()
        return {"mediaType": "application/vnd.dev.sigstore.trustedroot+json;version=0.1", "tlogs": [log(self.log_key, "https://log.made-up.dev")],
                "ctlogs": [log(self.ct_key, "https://ct.made-up.dev")],
                "certificateAuthorities": [{"subject": {"organization": "made-up.dev", "commonName": "sigstore"}, "uri": "https://ca.made-up.dev",
                                            "certChain": {"certificates": [{"rawBytes": r["issuer"]}, {"rawBytes": r["root"]}]},
                                            "validFor": {"start": "2020-01-01T00:00:00Z"}}]}

    def certificate(self, key, repo=REPO, ids=cr.IDS[REPO], workflow=cr.WORKFLOW, ref="refs/tags/" + TAG, runner="github-hosted", issuer=GITHUB,
                    san=None, begins=NOW, ct_key=None, sct=True, extra_sct=(), purpose=ExtendedKeyUsageOID.CODE_SIGNING, ca=False, odd=False, by=None, leave_out=()):
        home = "https://github.com/" + repo
        signer = "%s/%s@%s" % (home, workflow, ref)
        said = {8: issuer, 9: signer, 11: runner, 12: home, 14: ref, 15: ids[0], 17: ids[1], 18: signer}
        b = (x509.CertificateBuilder().subject_name(x509.Name([])).issuer_name(self.issuer.subject).public_key(key.public_key())
             .serial_number(x509.random_serial_number()).not_valid_before(begins).not_valid_after(begins + datetime.timedelta(minutes=10))
             .add_extension(x509.KeyUsage(True, False, False, False, False, ca, False, False, False), True)
             .add_extension(x509.ExtendedKeyUsage([purpose]), False)
             .add_extension(x509.AuthorityKeyIdentifier.from_issuer_public_key(self.issuer_key.public_key()), False)
             .add_extension(x509.SubjectAlternativeName([x509.UniformResourceIdentifier(san or signer)]), True)
             .add_extension(x509.UnrecognizedExtension(x509.ObjectIdentifier("1.3.6.1.4.1.57264.1.1"), issuer.encode()), False))
        for n, text in said.items():
            if n not in leave_out:
                raw = text.encode()
                size = bytes([len(raw)]) if len(raw) < 128 else bytes([0x81, len(raw)])
                b = b.add_extension(x509.UnrecognizedExtension(x509.ObjectIdentifier("1.3.6.1.4.1.57264.1.%d" % n), b"\x0c" + size + raw), False)
        if ca:
            b = b.add_extension(x509.BasicConstraints(True, None), True)
        if odd:
            b = b.add_extension(x509.UnrecognizedExtension(x509.ObjectIdentifier("1.3.6.1.4.1.99999.1"), b"\x05\x00"), True)
        issuer_key = by or self.issuer_key
        if sct:
            tbs = b.sign(issuer_key, hashes.SHA384()).tbs_certificate_bytes
            ms = int(begins.timestamp() * 1000) + 736
            payload = struct.pack("!BBQH", 0, 0, ms, 1) + sha(der(self.issuer_key)) + struct.pack("!I", len(tbs))[1:] + tbs + b"\0\0"
            items = b""
            for k in tuple(extra_sct) + (ct_key or self.ct_key,):
                signature = sign(k, payload)
                one = b"\0" + sha(der(k)) + struct.pack("!QH", ms, 0) + b"\x04\x03" + struct.pack("!H", len(signature)) + signature
                items += struct.pack("!H", len(one)) + one
            many = struct.pack("!H", len(items)) + items
            der_len = bytes([len(many)]) if len(many) < 128 else (bytes([0x81, len(many)]) if len(many) < 256 else b"\x82" + struct.pack("!H", len(many)))
            b = b.add_extension(x509.UnrecognizedExtension(x509.ObjectIdentifier("1.3.6.1.4.1.11129.2.4.2"), b"\x04" + der_len + many), False)
        return b.sign(issuer_key, hashes.SHA384())

    def entry(self, body, at, index=5, size=11, log_key=None, promise_key=None, state_key=None):
        log_key = log_key or self.log_key
        root, paths = tree([body if i == index else b"entry %d" % i for i in range(size)])
        key_id = sha(der(log_key))
        promise = json.dumps({"body": b64(body), "integratedTime": at, "logID": key_id.hex(), "logIndex": index + 1000}, sort_keys=True, separators=(",", ":"))
        state = "log.made-up.dev - 42\n%d\n%s\n" % (size, b64(root))
        return {"logIndex": str(index + 1000), "logId": {"keyId": b64(key_id)}, "kindVersion": {"kind": "dsse", "version": "0.0.1"},
                "integratedTime": str(at), "inclusionPromise": {"signedEntryTimestamp": b64(sign(promise_key or log_key, promise.encode()))},
                "inclusionProof": {"logIndex": str(index), "rootHash": b64(root), "treeSize": str(size), "hashes": [b64(h) for h in paths[index]],
                                   "checkpoint": {"envelope": state + "\n\u2014 log.made-up.dev %s\n" % b64(key_id[:4] + sign(state_key or log_key, state.encode()))}},
                "canonicalizedBody": b64(body)}

    def bundle(self, statement=None, kind="application/vnd.in-toto+json", at=NOW + datetime.timedelta(seconds=3), log=None, **certificate):
        key = ec.generate_private_key(ec.SECP256R1())
        cert = self.certificate(key, **certificate)
        stated = json.dumps(statement or self.statement()).encode()
        signature = sign(key, b"DSSEv1 %d %s %d %s" % (len(kind), kind.encode(), len(stated), stated))
        body = json.dumps({"apiVersion": "0.0.1", "kind": "dsse", "spec": {
            "envelopeHash": {"algorithm": "sha256", "value": "00" * 32}, "payloadHash": {"algorithm": "sha256", "value": sha(stated).hex()},
            "signatures": [{"signature": b64(signature), "verifier": b64(cert.public_bytes(serialization.Encoding.PEM))}]}},
            sort_keys=True, separators=(",", ":")).encode()
        return {"mediaType": "application/vnd.dev.sigstore.bundle.v0.3+json",
                "verificationMaterial": {"certificate": {"rawBytes": b64(cert.public_bytes(serialization.Encoding.DER))},
                                         "tlogEntries": [self.entry(body, int(at.timestamp()), **(log or {}))], "timestampVerificationData": {}},
                "dsseEnvelope": {"payload": b64(stated), "payloadType": kind, "signatures": [{"sig": b64(signature)}]}}

    @staticmethod
    def statement(names=None, **changes):
        return dict({"_type": "https://in-toto.io/Statement/v1", "predicateType": "https://slsa.dev/provenance/v1", "predicate": {},
                     "subject": [{"name": n, "digest": {"sha256": DIGESTS[n]}} for n in names or DIGESTS]}, **changes)


def flipped(text, at=40):
    data = bytearray(base64.b64decode(text))
    data[at] ^= 1
    return b64(bytes(data))


def cases(s):
    """(what is wrong, the bundle, the words that say so, whether the library refuses it too: None where it isn't asked)."""
    minutes = lambda n: NOW + datetime.timedelta(minutes=n)  # noqa: E731
    other_key = ec.generate_private_key(ec.SECP256R1())
    right = s.bundle()

    def but(change, bundle=right):
        b = copy.deepcopy(bundle)
        change(b, b["verificationMaterial"]["tlogEntries"][0], b["dsseEnvelope"])
        return b

    def proof(change):
        return but(lambda b, e, d: change(e["inclusionProof"]))

    # Who built it.
    yield "another repository", s.bundle(repo="somebody/currents", ids=("1", "2")), "built by https://github.com/somebody/currents, not", True
    yield "another repository under this name", s.bundle(ids=("1", "2")), "another repository with the name", None
    yield "another workflow", s.bundle(workflow=".github/workflows/other.yml"), "other.yml", True
    yield "a branch", s.bundle(ref="refs/heads/main"), "refs/heads/main, which is not a release's tag", True
    yield "a branch named like a tag", s.bundle(ref="refs/heads/" + TAG), "not a release's tag", True
    yield "a pull request", s.bundle(ref="refs/pull/1/merge"), "not a release's tag", True
    yield "a tag that is not a version", s.bundle(ref="refs/tags/latest"), "not a release's tag", True
    yield "an older version", s.bundle(ref="refs/tags/v9.8.6"), "for v9.8.6, not for v9.8.7", True
    yield "a prerelease of the version", s.bundle(ref="refs/tags/v9.8.7-rc1"), "for v9.8.7-rc1, not for v9.8.7", True
    yield "another name than the rest of the certificate", s.bundle(san="https://github.com/somebody/x/.github/workflows/build.yml@refs/tags/v1"), "it was built by", True
    yield "a computer that isn't GitHub's", s.bundle(runner="self-hosted"), "GitHub's own computers", None
    yield "not a build on GitHub", s.bundle(issuer="https://accounts.example.com"), "not signed by a build on GitHub", True
    for n in (8, 9, 11, 12, 14, 15, 17, 18):
        yield "a certificate without extension %d" % n, s.bundle(leave_out=(n,)), "doesn't say who built it", None

    # The certificate.
    yield "a certificate that isn't from Sigstore", s.bundle(by=ec.generate_private_key(ec.SECP384R1())), "not from Sigstore", True
    yield "a changed certificate", but(lambda b, e, d: b["verificationMaterial"]["certificate"].update(
        rawBytes=flipped(b["verificationMaterial"]["certificate"]["rawBytes"], -120))), "", True
    swapped = s.bundle()["verificationMaterial"]["certificate"]
    yield "another certificate of the same build", but(lambda b, e, d: b["verificationMaterial"].update(certificate=swapped)), "changed after it was signed", True
    yield "signed after the certificate ended", s.bundle(at=minutes(10.5)), "not valid when", True
    yield "signed before the certificate began", s.bundle(at=minutes(-1)), "not valid when", True
    yield "a certificate for something else", s.bundle(purpose=ExtendedKeyUsageOID.SERVER_AUTH), "not one for signing", True
    yield "a certificate that may issue others", s.bundle(ca=True), "not one for signing", None
    yield "a certificate with an unknown demand", s.bundle(odd=True), "something unknown", True
    yield "a certificate that isn't logged", s.bundle(sct=False), "log of certificates", True
    yield "a certificate in another log", s.bundle(ct_key=other_key), "log of certificates", True

    # The log.
    yield "no log entry", but(lambda b, e, d: b["verificationMaterial"].update(tlogEntries=[])), "no entry in the public log", True
    yield "no log entries at all", but(lambda b, e, d: b["verificationMaterial"].pop("tlogEntries")), "no entry in the public log", True
    yield "two log entries", but(lambda b, e, d: b["verificationMaterial"]["tlogEntries"].append(e)), "more than one", True
    yield "the entry of another signature", but(lambda b, e, d: b["verificationMaterial"].update(
        tlogEntries=s.bundle()["verificationMaterial"]["tlogEntries"])), "about another signature", True
    yield "another log", s.bundle(log={"log_key": other_key}), "from another log", True
    yield "no promise of the log", but(lambda b, e, d: e.pop("inclusionPromise")), "can't be checked", True
    yield "a promise that somebody else signed", s.bundle(log={"promise_key": other_key}), "entry's time", True
    yield "a changed time", but(lambda b, e, d: e.update(integratedTime=str(int(e["integratedTime"]) + 60))), "entry's time", True
    late = s.bundle(at=minutes(30))
    yield "a late signature with its time put back", but(lambda b, e, d: e.update(integratedTime=str(int(minutes(1).timestamp()))), late), "entry's time", True
    yield "no proof", but(lambda b, e, d: e.pop("inclusionProof")), "can't be checked", True
    yield "a changed path", proof(lambda p: p["hashes"].__setitem__(1, flipped(p["hashes"][1], 3))), "not in the log", True
    yield "a path that is too short", proof(lambda p: p["hashes"].pop()), "wrong length", True
    yield "another place in the log", proof(lambda p: p.update(logIndex="4")), "not in the log", True
    yield "a place outside the log", proof(lambda p: p.update(logIndex="11")), "impossible", True
    yield "another root", proof(lambda p: p.update(rootHash=flipped(p["rootHash"], 3))), "not in the log", True
    yield "no signed state", proof(lambda p: p.pop("checkpoint")), "can't be checked", True
    yield "a state that somebody else signed", s.bundle(log={"state_key": other_key}), "did not sign its state", True
    state = s.bundle(log={"index": 6})["verificationMaterial"]["tlogEntries"][0]["inclusionProof"]["checkpoint"]
    yield "the state of another tree", proof(lambda p: p.update(checkpoint=state)), "not the one of this entry", True

    # The signature and what it states.
    changed = b64(json.dumps(s.statement(predicate={"x": 1})).encode())
    yield "a changed statement", but(lambda b, e, d: d.update(payload=changed)), "changed after it was signed", True
    yield "a changed signature", but(lambda b, e, d: d["signatures"][0].update(sig=flipped(d["signatures"][0]["sig"], 20))), "changed after it was signed", True
    yield "no signature in it", but(lambda b, e, d: d.update(signatures=[])), "exactly one signature", True
    yield "two signatures", but(lambda b, e, d: d["signatures"].append(d["signatures"][0])), "exactly one signature", True
    yield "another kind of content", s.bundle(kind="text/plain"), "kind this check doesn't know", None
    yield "another kind of statement", s.bundle(statement=s.statement(predicateType="https://example.com/x")), "kind this check doesn't know", None
    yield "a file that wasn't signed", s.bundle(statement=s.statement(["SHA256SUMS", "currents.py"])), "currents-node-x86_64-linux is not among", None
    wrong = s.statement()
    wrong["subject"][1]["digest"]["sha256"] = "0" * 64
    yield "a file that is another one", s.bundle(statement=wrong), "currents.py is not the file that was signed", None
    twice = s.statement()
    twice["subject"].append(wrong["subject"][1])
    yield "a file named twice", s.bundle(statement=twice), "twice", None

    # Not a bundle.
    yield "an older kind of bundle", but(lambda b, e, d: b.update(mediaType="application/vnd.dev.sigstore.bundle+json;version=0.1")), "doesn't know", None
    for name, b in (("nothing", {}), ("a list", []), ("null", None)):
        yield name + " in place of a bundle", b, "can't be checked", None


def ask(folder, bundle, files=tuple(FILES), tag=TAG, roots=None, repo=REPO):
    """The program as the installers run it: its exit code and what it prints. The made-up roots go in here, not by an option."""
    if bundle is not None:
        with open(os.path.join(folder, cr.BUNDLE), "w", encoding="utf-8") as f:
            f.write(bundle if isinstance(bundle, str) else json.dumps(bundle))
    elif os.path.exists(os.path.join(folder, cr.BUNDLE)):
        os.remove(os.path.join(folder, cr.BUNDLE))
    out, argv, real = io.StringIO(), sys.argv, cr.ROOTS
    sys.argv = ["check_release.py", "--repo", repo] + (["--tag", tag] if tag else []) + [folder] + list(files)
    cr.ROOTS = roots or real
    try:
        with contextlib.redirect_stdout(out):
            code = cr.main()
    finally:
        sys.argv, cr.ROOTS = argv, real
    return code, out.getvalue().strip()


def main():
    s = Sigstore()
    roots = s.roots()
    folder = tempfile.mkdtemp(prefix="currents-signature-")
    for n, d in FILES.items():
        with open(os.path.join(folder, n), "wb") as f:
            f.write(d)
    library = second_opinion(s, folder) if "--second-opinion" in sys.argv else None

    right = s.bundle()
    code, said = ask(folder, right, roots=roots)
    check("a right signature", code == 0 and said == "signature is right: built by SauersML/currents from v9.8.7", said)
    code, said = ask(folder, right, tag=None, roots=roots)
    check("without a version, it says which one", code == 0 and said.endswith("from v9.8.7"), said)
    other_ct = ec.generate_private_key(ec.SECP256R1())
    code, said = ask(folder, s.bundle(extra_sct=(other_ct,)), roots=roots)
    check("a certificate logged in two CT logs, one of them ours", code == 0 and said.endswith("from v9.8.7"), said)
    code, said = ask(folder, s.bundle(ct_key=other_ct, extra_sct=(ec.generate_private_key(ec.SECP256R1()),)), roots=roots)
    check("refused: a certificate logged in two other CT logs", code == 1 and "log of certificates" in said, said)
    check("a certificate with a long name", ask(folder, s.bundle(ref="refs/tags/v9.8.7-" + "a" * 60), tag=None, roots=roots)[0] == 0)
    bad = [(i, n) for n in range(1, 18) for i in range(n) if ask(folder, s.bundle(log={"index": i, "size": n}), roots=roots)[0]]
    check("every place in logs of 1 to 17 entries", not bad, bad)
    if library:
        check("the library: a right signature", library(right) is None, library(right))

    for what, bundle, words, too in cases(s):
        code, said = ask(folder, "null" if bundle is None else bundle, roots=roots)
        check("refused: " + what, code == 1 and words in said and "\n" not in said and "is right" not in said, said)
        if library and too:
            check("the library refuses it too", library(bundle) is not None)
    code, said = ask(folder, json.dumps(right)[:-9], roots=roots)
    check("refused: half a file", code == 1 and "can't be checked" in said, said)
    code, said = ask(folder, None, roots=roots)
    check("refused: no signature", code == 1 and "it has no signature" in said, said)
    os.rename(os.path.join(folder, "currents.py"), os.path.join(folder, "elsewhere"))
    code, said = ask(folder, right, roots=roots)
    check("refused: a missing file, by its name", code == 1 and said == "currents.py is missing", said)
    os.mkdir(os.path.join(folder, "currents.py"))
    code, said = ask(folder, right, roots=roots)
    check("refused: a folder in place of a file", code == 1 and said == "currents.py can't be read", said)
    os.rmdir(os.path.join(folder, "currents.py"))
    os.rename(os.path.join(folder, "elsewhere"), os.path.join(folder, "currents.py"))
    code, said = ask(folder, right)
    check("refused: a made-up Sigstore, by the real roots", code == 1, said)

    # The real one, of v0.5.2: right for the files that were published, for nothing else.
    with open(os.path.join(HERE, "data", "v0.5.2.sigstore.json"), encoding="utf-8") as f:
        real = json.load(f)
    subject = {x["name"]: x["digest"]["sha256"] for x in json.loads(base64.b64decode(real["dsseEnvelope"]["payload"]))["subject"]}
    try:
        check("the real signature of v0.5.2", cr.check_bundle(real, subject, REPO, "v0.5.2") == "v0.5.2")
    except cr.Refused as e:
        check("the real signature of v0.5.2", False, e)
    for what, digests, repo, tag, words in (
            ("in place of v0.5.3's", subject, REPO, "v0.5.3", "for v0.5.2, not for v0.5.3"),
            ("for a changed file", dict(subject, **{"currents.py": "0" * 64}), REPO, "v0.5.2", "currents.py is not the file"),
            ("for another repository", subject, "somebody/currents", "v0.5.2", "not by https://github.com/somebody/currents")):
        try:
            cr.check_bundle(real, digests, repo, tag)
            check("refused: v0.5.2's signature " + what, False)
        except cr.Refused as e:
            check("refused: v0.5.2's signature " + what, words in str(e), e)

    # A release from before there was a signature file: known by its SHA256SUMS, and only under its own version.
    old = tempfile.mkdtemp(prefix="currents-signature-")
    with open(os.path.join(old, "currents.py"), "wb") as f:
        f.write(b"client")
    with open(os.path.join(old, "SHA256SUMS"), "wb") as f:
        f.write(b"%s  currents.py\n" % DIGESTS["currents.py"].encode())
    names = ("SHA256SUMS", "currents.py")
    code, said = ask(old, None, names, "v0.5.2")
    check("refused: an old version with another SHA256SUMS", code == 1 and "not the one v0.5.2 was published with" in said, said)
    known = dict(cr.OLD)
    with open(os.path.join(old, "SHA256SUMS"), "rb") as f:
        cr.OLD["v0.5.2"] = hashlib.sha256(f.read()).hexdigest()
    code, said = ask(old, None, names, "v0.5.2")
    check("an old version as it was published", code == 0 and "from before releases came with a signature file" in said, said)
    code, said = ask(old, None, names + ("requirements.txt",), "v0.5.2")
    check("refused: an old version with a missing file", code == 1 and said == "requirements.txt is missing", said)
    check("refused: the same of another repository", ask(old, None, names, "v0.5.2", repo="somebody/currents")[0] == 1)
    with open(os.path.join(old, "currents.py"), "wb") as f:
        f.write(b"changed")
    code, said = ask(old, None, names, "v0.5.2")
    check("refused: an old version with a changed file", code == 1 and "currents.py is not the file v0.5.2" in said, said)
    cr.OLD.clear()
    cr.OLD.update(known)

    if "--roots" in sys.argv:
        published_roots()
    print("%d failed" % len(failed))
    return 1 if failed else 0


def second_opinion(s, folder):
    from sigstore.models import Bundle, TrustedRoot
    from sigstore.verify import Verifier, policy
    path = os.path.join(folder, "trusted_root.json")
    with open(path, "w", encoding="utf-8") as f:
        json.dump(s.trusted_root(), f)
    verifier = Verifier(trusted_root=TrustedRoot.from_file(path))
    who = policy.Identity(identity="https://github.com/%s/%s@refs/tags/%s" % (REPO, cr.WORKFLOW, TAG), issuer=GITHUB)

    def why_not(bundle):
        try:
            verifier.verify_dsse(Bundle.from_json(json.dumps(bundle)), who)
        except Exception as e:  # its errors for a bundle it can't read are of many kinds
            return "%s: %s" % (type(e).__name__, e)
    return why_not


def published_roots():
    url = "https://raw.githubusercontent.com/sigstore/root-signing/main/targets/trusted_root.json"
    for wait in (5, 20, 60, None):   # the server is busy now and then
        try:
            with urllib.request.urlopen(url, timeout=30) as r:
                now = json.load(r)
            break
        except OSError as e:
            if wait is None or getattr(e, "code", 500) < 500 and e.code != 429:
                raise
            time.sleep(wait)
    current = lambda things: [t for t in things if "end" not in (t.get("validFor") or t["publicKey"]["validFor"])]  # noqa: E731
    chains = [[c["rawBytes"] for c in a["certChain"]["certificates"]] for a in current(now["certificateAuthorities"])]
    check("Sigstore's certificates are ours and no others", chains == [[cr.ROOTS["issuer"], cr.ROOTS["root"]]], "%d in use" % len(chains))
    keys = {t["baseUrl"]: t["publicKey"]["rawBytes"] for t in current(now["ctlogs"])}
    check("its log of certificates is ours and no other", list(keys.values()) == [cr.ROOTS["certificate_log"]], list(keys))
    # Its second log is for signatures of a newer kind (Rekor v2), which GitHub's attestations don't use.
    keys = {t["baseUrl"]: t["publicKey"]["rawBytes"] for t in current(now["tlogs"]) if t["baseUrl"] != "https://log2025-1.rekor.sigstore.dev"}
    check("its log of signatures is ours and no other", list(keys.values()) == [cr.ROOTS["log"]], list(keys))


if __name__ == "__main__":
    sys.exit(main())
