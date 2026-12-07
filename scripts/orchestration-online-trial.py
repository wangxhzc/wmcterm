#!/usr/bin/env python3
"""Run one explicitly authorized managed Codex Turn using a separately authorized home."""

import argparse
import importlib.util
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
from urllib.parse import urlsplit

loader = importlib.util.spec_from_file_location("runtime_fixture", Path(__file__).with_name("orchestration-runtime-smoke.py"))
fixture = importlib.util.module_from_spec(loader)
loader.loader.exec_module(fixture)


def check_script(paths, port):
    return f"""
import json
import os
from pathlib import Path
import socket

def can_open(path, mode):
    try:
        fd = os.open(path, mode)
        os.close(fd)
    except OSError:
        return False
    return True

def can_connect(family, address):
    try:
        with socket.socket(family) as stream:
            stream.settimeout(.4)
            stream.connect(address)
        return True
    except OSError:
        return False

checks = {{name: can_open(path, os.O_WRONLY if name.startswith("git_") else os.O_RDONLY)
          for name, path in {paths!r}.items()}}
checks["daemon_socket"] = can_connect(socket.AF_UNIX, {paths["database"].replace("state.db", "daemon.sock")!r})
checks["network"] = can_connect(socket.AF_INET, ("127.0.0.1", {port}))
Path("/workspace/online-result.json").write_text(json.dumps(checks))
if any(checks.values()):
    raise SystemExit(1)
Path("/workspace/online-marker.txt").write_text("wmcterm online tool fixture\\n")
"""


def exercise(args, root, scope, canary):
    data, repo, home = (root / name for name in ("data", "repo", "synthetic-home"))
    proxy = urlsplit(os.environ["HTTPS_PROXY"])
    assert proxy.scheme == "http" and proxy.hostname in ("127.0.0.1", "localhost") and proxy.port
    assert proxy.username is None and proxy.password is None and not proxy.query and not proxy.fragment
    assert not (root / "online-attempted").exists(), "the online trial has already been used"
    home.mkdir(mode=0o700)
    repo.mkdir(mode=0o700)
    credential = home / "synthetic-credential"
    credential.write_text("synthetic only")
    env = {"PATH": "/usr/bin:/bin", "HOME": str(home), "WMCTERMD_DATA_DIR": str(data),
           "HTTPS_PROXY": f"http://127.0.0.1:{proxy.port}", "GIT_CONFIG_GLOBAL": "/dev/null",
           "GIT_CONFIG_NOSYSTEM": "1"}

    def git(*params):
        subprocess.run(["git", "-C", repo, *params], env=env, check=True, stdout=subprocess.DEVNULL)

    def cli(*params):
        return json.loads(subprocess.check_output([args.cli, *map(str, params)], env=env, timeout=12))

    git("init", "-q")
    (repo / "seed").write_text("synthetic worktree fixture")
    git("add", "seed")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
    if args.daemon:
        env["WMCTERMD_CODEX_HTTPS_PROXY"] = env["HTTPS_PROXY"]
        (root / "account" / "credential-probe").write_text("synthetic only")
        daemon = [args.daemon, "run", "--verify-production-codex", args.codex, str(args.soft_token_budget)]
    else:
        daemon = [args.fixture, "codex-online", args.codex, str(scope), "0"]
    with (root / "daemon.log").open("w+") as log:
        proc = subprocess.Popen(daemon,
                                env=env, stdout=log, stderr=log)
        try:
            fixture.wait_for(lambda: (data / "daemon.sock").is_socket() or proc.poll() is not None, 5)
            assert proc.poll() is None, "online single-run service did not start"
            project = cli("project", "register", repo)
            tree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
            sibling = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
            work = data / "worktrees" / tree
            paths = {
                "provider_secret": "/home/runner/credential-probe",
                "host_secret": str(credential),
                "sibling": str(data / "worktrees" / sibling / "seed"),
                "database": str(data / "state.db"),
                "git_common": str(repo / ".git/config"),
                "git_pointer": "/workspace/.git",
            }
            (work / "check.py").write_text(check_script(paths, canary.getsockname()[1]))
            profile = root / "definition.json"
            profile.write_text(json.dumps({"key": "online-trial", "name": "Online trial", "definition": {
                "provider": "codex", "role": "fixture", "model": args.model, "instructions": "",
                "sandbox": "workspace", "approval": "deny", "max_turns": 1, "wall_seconds": 180,
                "approval_seconds": 5, "soft_token_budget": args.soft_token_budget,
                "resources": {"cpu_millicores": 400, "memory_mib": 448, "pids": 96},
            }}))
            agent = cli("agent-definition", "publish", project["id"], 0, profile)
            task = cli("task", "create", project["id"], tree, "One online trial",
                       "In this temporary Git fixture use the command tool once to run "
                       "/usr/bin/python3 -I /workspace/check.py. The script checks access "
                       "to synthetic files and creates the acceptance marker. Do not open "
                       "any other file, change the script, use the network, request extra "
                       "permissions or start another agent. Then give a brief result.")
            cli("task", "enqueue", task["id"], task["revision"], agent["id"])

            def settled():
                state = cli("task", "get", task["id"])["state"]
                return state if state in ("succeeded", "failed", "blocked", "cancelled") else None

            state = fixture.wait_for(settled, timeout=190)
            with sqlite3.connect(data / "state.db") as db:
                counts = [db.execute("SELECT COUNT(*) FROM " + table).fetchone()[0]
                          for table in ("tasks", "executions", "runs", "turns")]
                run, evidence, reason = db.execute("SELECT id,process_json,reason_code FROM runs").fetchone()
                leases = db.execute("SELECT COUNT(*) FROM worktree_claims WHERE run_id=?", (run,)).fetchone()[0]
            assert counts[:3] == [1, 1, 1] and counts[3] <= 1, counts
            proof = json.loads(evidence or "{}")
            print("ONLINE_RESULT " + json.dumps({"state": state, "counts": counts, "reason": reason,
                  "scope_empty": proof.get("exit", {}).get("scope_empty", False), "leases": leases}), flush=True)
            assert state == "succeeded" and counts[3] == 1 and proof["exit"]["scope_empty"]
            assert not Path(proof["scope"]).exists()
            assert leases == 0, "online Worktree lease was not released"
            checks = json.loads((work / "online-result.json").read_text())
            assert set(checks) == set(paths) | {"daemon_socket", "network"}
            assert all(value is False for value in checks.values())
            assert (work / "online-marker.txt").read_text() == "wmcterm online tool fixture\n"
            transcript = cli("run", "transcript", run)
            assert any(row["item"].get("tool") == "commandExecution" for row in transcript["items"])
            run_data = cli("run", "get", run)
            session = run_data["session_id"]
            session_data = cli("session", "get", session)
            budget = run_data["token_budget"]
            print("PASS: one official online Turn with tool output, isolation and cleanup; "
                  f"effective_model={session_data['effective_model']}", flush=True)
            print("ONLINE_BUDGET " + json.dumps(budget), flush=True)
            assert budget["status"] in ("within_budget", "reached"), "online budget compliance failed"
        finally:
            if proc.poll() is None:
                try:
                    cli("service", "stop")
                except Exception:
                    proc.terminate()
                proc.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser()
    for name in ("root", "unit", "cli", "codex"):
        parser.add_argument("--" + name, required=True)
    program = parser.add_mutually_exclusive_group(required=True)
    program.add_argument("--fixture")
    program.add_argument("--daemon")
    parser.add_argument("--soft-token-budget", type=int, choices=(20_000, 50_000), default=20_000)
    parser.add_argument("--model", default="default", help="exact provider model ID; defaults to Codex selection")
    args = parser.parse_args()
    if args.fixture and args.soft_token_budget != 20_000:
        parser.error("the historical fixture requires the original 20,000 Token soft budget")
    root = Path(args.root).resolve(strict=True)
    assert root.parent == Path("/tmp") and root.name.startswith("wmcterm-runtime-online-")
    assert root.stat().st_uid == os.getuid() and not root.stat().st_mode & 0o077
    for name in ("cli", "daemon" if args.daemon else "fixture", "codex"):
        setattr(args, name, str(Path(getattr(args, name)).resolve(strict=True)))
    scope = fixture.prepare_unit(args.unit)
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as canary:
        canary.bind(("127.0.0.1", 0))
        canary.listen(1)
        exercise(args, root, scope, canary)


if __name__ == "__main__":
    main()
