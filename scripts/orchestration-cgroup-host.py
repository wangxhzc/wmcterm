#!/usr/bin/env python3
"""Run the ignored cgroup fixtures inside a fresh delegated transient unit."""

import os
from pathlib import Path
import sys

if len(sys.argv) not in (3, 4):
    raise SystemExit("usage: orchestration-cgroup-host.py UNIT TEST_BINARY [--cpu]")

unit, binary = sys.argv[1:3]
cpu = sys.argv[3:] == ["--cpu"]
scope = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip().split("::", 1)[1])
if scope.name != unit or not unit.startswith("wmcterm-verify-") or not unit.endswith(".service"):
    raise SystemExit("run only inside the dedicated, newly started transient service")
if (scope / "cgroup.procs").read_text().split() != [str(os.getpid())]:
    raise SystemExit("transient service root must contain only this test driver")
required = {"memory", "pids"} | ({"cpu"} if cpu else set())
if not required.issubset((scope / "cgroup.controllers").read_text().split()):
    raise SystemExit(f"missing delegated controllers: {required}")
driver = scope / "driver"
driver.mkdir()
# One raw write. A systemd ExecStart argument can rewrite shell '$$' to '$'.
(driver / "cgroup.procs").write_bytes(b"0")
(scope / "cgroup.subtree_control").write_text(" ".join("+" + key for key in sorted(required)))
os.environ["WMCTERM_TEST_CGROUP"] = str(scope)
os.environ["WMCTERM_TEST_CGROUP_CPU"] = "1" if cpu else "0"
os.execv(binary, [binary, "containment::tests::fixture_", "--ignored", "--nocapture"])
