#!/usr/bin/env python3
"""Collect Linux release dependency declarations from resolved Cargo metadata."""

import json
from pathlib import Path
import shutil
import sys

metadata = json.load(sys.stdin)
destination = Path(sys.argv[1])
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
packages = {package["id"]: package for package in metadata["packages"]}
roots = [key for key in metadata["workspace_members"]
         if packages[key]["name"] in ("wmcterm", "wmcterm-daemon")]
workspace = set(metadata["workspace_members"])
pending = list(roots)
reachable = set()
while pending:
    key = pending.pop()
    if key in reachable:
        continue
    reachable.add(key)
    if key in nodes:
        pending.extend(dep["pkg"] for dep in nodes[key]["deps"]
                       if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]))

notices = destination / "third-party-notices"
notices.mkdir()
inventory = ["Linux x86_64 Cargo dependency declarations", "",
             "Scope: normal and build dependencies reachable from wmcterm and wmctermd.",
             "Declarations originate from the resolved package manifests.", "",
             "Name\tVersion\tLicense\tSource\tNotices"]
for key in sorted(reachable - workspace, key=lambda value: (packages[value]["name"], packages[value]["version"])):
    package = packages[key]
    base = Path(package["manifest_path"]).parent
    paths = {path for path in base.iterdir()
             if path.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"))}
    if package["license_file"]:
        paths.add(base / package["license_file"])
    entries = []
    for path in sorted(paths):
        if path.is_file() and path.resolve().is_relative_to(base.resolve()):
            relative = Path(f'{package["name"]}-{package["version"]}') / path.name
            target = notices / relative
            target.parent.mkdir(exist_ok=True)
            shutil.copyfile(path, target)
            entries.append(str(relative))
    inventory.append("\t".join((package["name"], package["version"],
                                package["license"] or ("see distributed license file" if entries else "undeclared"),
                                package["source"] or "workspace vendor",
                                ", ".join(entries) or "-")))

(destination / "THIRD-PARTY-LICENSES.tsv").write_text("\n".join(inventory) + "\n", encoding="utf-8")
