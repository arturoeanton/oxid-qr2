#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.txt: the license of every library inside the binary.

    python3 tools/notices.py            # writes the file
    python3 tools/notices.py --check    # fails if it is out of date

It reads what Cargo downloaded, so it needs no network and no extra tool.
"""
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "THIRD_PARTY_NOTICES.txt")
WANTED = re.compile(r"^(licen[cs]e|copying|copyright|notice|unlicense)", re.I)


def cargo(*args):
    return subprocess.run(["cargo", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def shipped():
    """`name version` of everything linked in: no build tools, no test libraries."""
    lines = cargo("tree", "--locked", "-p", "oxid-qr2d", "-e", "normal", "--target", "all", "--prefix", "none", "--format", "{p}").splitlines()
    return {tuple(line.split()[:2]) for line in lines if line.strip()}


def texts(folder):
    for base, dirs, files in os.walk(folder):
        dirs[:] = [d for d in dirs if d.lower() in ("licenses", "license")] if base == folder else []
        for name in sorted(files):
            if WANTED.match(name) or base != folder:
                with open(os.path.join(base, name), encoding="utf-8", errors="replace") as f:
                    yield "\n".join(line.rstrip() for line in f.read().strip().splitlines())


def build():
    wanted = shipped()
    packages = json.loads(cargo("metadata", "--locked", "--format-version", "1"))["packages"]
    used = sorted((p for p in packages if p["source"] and (p["name"], "v" + p["version"]) in wanted), key=lambda p: (p["name"], p["version"]))
    by_text = {}
    for p in used:
        found = list(dict.fromkeys(texts(os.path.dirname(p["manifest_path"]))))
        for text in found or ["(The package carries no license file. Its declared license is the one in the list above.)"]:
            by_text.setdefault(text, []).append(f"{p['name']} {p['version']}")
    out = ["oxid-qr2 is distributed under the MIT license (see LICENSE).", "",
           f"Its binary contains the {len(used)} libraries below, each under its own license.",
           "SQLite, which comes inside one of them, is in the public domain.",
           "Written by tools/notices.py: do not edit by hand.", ""]
    out += [f"  {p['name']} {p['version']}  -  {p['license'] or 'see below'}  -  {p['repository'] or 'https://crates.io/crates/' + p['name']}" for p in used]
    for text, names in by_text.items():
        out += ["", "=" * 78, *names, "-" * 78, text]
    return "\n".join(out) + "\n"


def main():
    text = build()
    if "--check" in sys.argv[1:]:
        with open(OUT, encoding="utf-8") as f:
            if f.read() != text:
                sys.exit("THIRD_PARTY_NOTICES.txt is out of date: run `python3 tools/notices.py`")
        return
    with open(OUT, "w", encoding="utf-8") as f:
        f.write(text)
    print(f"wrote {OUT} ({len(text) // 1024} KB)")


if __name__ == "__main__":
    main()
