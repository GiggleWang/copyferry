#!/usr/bin/env python3
"""Print the licenses of all libraries that are compiled into the programs.

Usage: scripts/third-party.py <target triple> <package>...
Fails when a library has no license text that can be passed on.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LICENSE_FILE = re.compile(r"(licen[sc]e|copying|copyright|notice|unlicense)", re.I)
OTHER_CHOICE = re.compile(r"(apache|bsl|boost|zlib|unlicense|0bsd|isc)", re.I)
MIT = (ROOT / "LICENSE").read_text().split("\n\n", 2)[2].strip()


def libraries(target, roots):
    """The packages that `roots` link, without build tools and tests."""
    command = ["cargo", "metadata", "--locked", "--format-version", "1"]
    out = subprocess.check_output([*command, "--filter-platform", target], cwd=ROOT)
    meta = json.loads(out)
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    ours = set(meta["workspace_members"])
    todo = [i for i in ours if packages[i]["name"] in roots]
    if len(todo) != len(roots):
        sys.exit(f"unknown package among {', '.join(roots)}")
    seen = set()
    while todo:
        package = todo.pop()
        if package not in seen:
            seen.add(package)
            todo += [
                d["pkg"]
                for d in nodes[package]["deps"]
                if any(k["kind"] is None for k in d["dep_kinds"])
            ]
    found = [packages[i] for i in seen - ours]
    return sorted(found, key=lambda p: (p["name"], p["version"]))


def mit(holder):
    return f"MIT License\n\nCopyright (c) {holder}\n\n{MIT}"


def texts(package):
    folder = Path(package["manifest_path"]).parent
    files = {f for f in folder.iterdir() if f.is_file() and LICENSE_FILE.match(f.name)}
    if package["license_file"]:
        files.add(folder / package["license_file"])
    terms = package["license"] or ""
    may_use_mit = re.search(r"\bMIT\b(?!-)", terms) and " AND " not in terms
    if may_use_mit and any("mit" in f.name.lower() for f in files):
        files = {f for f in files if not OTHER_CHOICE.search(f.name)} or files
    if files:
        return [f.read_text(errors="replace").strip() for f in sorted(files)]
    if may_use_mit:
        people = [re.sub(r"\s*<[^>]*>", "", a) for a in package["authors"]]
        return [mit(", ".join(people) or f"the {package['name']} authors")]
    sys.exit(f"{package['name']} {package['version']} ({terms}) has no license text")


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    found = {mit("The Rust Project Contributors"): ["Rust standard library"]}
    lines = ["Rust standard library: MIT OR Apache-2.0"]
    for package in libraries(sys.argv[1], sys.argv[2:]):
        name = f"{package['name']} {package['version']}"
        lines.append(f"{name}: {package['license'] or 'see below'}")
        for text in texts(package):
            users = found.setdefault(text, [])
            if name not in users:
                users.append(name)
    print("copyferry contains the following libraries. Their licenses follow the list.\n")
    print("\n".join(lines))
    for text, users in found.items():
        print(f"\n{'=' * 78}\n{', '.join(users)}\n{'-' * 78}\n\n{text}")


main()
