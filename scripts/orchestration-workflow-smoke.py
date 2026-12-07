#!/usr/bin/env python3
"""Workflow catalog and DAG verification on a disposable Git project."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


AGENT = """schema = 1
key = "implementer"
name = "Implementer"
provider = "codex"
role = "implementer"
instructions = "fixture revision"

[permissions]
sandbox = "workspace"
"""


def wait_for(check, seconds=10):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        outcome = check()
        if outcome:
            return outcome
        time.sleep(.05)
    raise AssertionError("fixture did not reach expected state")


def exercise(options, root):
    home = root / "home"
    repo = root / "repo"
    for directory in (home, repo):
        directory.mkdir()
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "WMCTERMD_DATA_DIR": str(root / "data"),
           "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

    def git(*arguments):
        subprocess.run(["git", "-C", repo, *arguments], env=env, check=True, capture_output=True)

    def run(*arguments, error=None):
        completed = subprocess.run([options.cli, *map(str, arguments)], env=env,
                                   text=True, capture_output=True, timeout=12)
        if error:
            assert completed.returncode != 0 and error in completed.stderr, completed
            return
        completed.check_returncode()
        return json.loads(completed.stdout)

    def available():
        try:
            return run("service", "status")
        except subprocess.CalledProcessError:
            return None

    def start():
        process = subprocess.Popen([options.daemon, "run"], env=env)
        try:
            assert wait_for(available)["agent_execution_enabled"] is False
            return process
        except BaseException:
            process.kill()
            process.wait(timeout=5)
            raise

    git("init", "-q")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "--allow-empty", "-qm", "base")
    process = start()
    try:
        project = run("project", "register", repo)["id"]
        source = root / "implementer.toml"
        source.write_text(AGENT)
        agent = run("agent-definition", "publish-toml", project, 0, source)
        templates = run("workflow", "templates")["items"]
        assert templates[0]["key"] == "agent_gate"
        workflow = root / "workflow.toml"
        workflow.write_text(templates[0]["toml"])
        preview = run("workflow", "validate", project, workflow)
        assert preview["graph"]["nodes"][0]["agent"]["revision_id"] == agent["id"]
        first = run("workflow", "publish-template", project, 0, "agent_gate")
        assert first["digest"] == preview["digest"]
        run("workflow", "publish", project, 0, workflow, error="revision_conflict")
        source.write_text(AGENT.replace("fixture revision", "new revision"))
        updated = run("agent-definition", "publish-toml", project, 1, source)
        workflow.write_text(templates[0]["toml"].replace("implementer@1", "implementer@2"))
        second = run("workflow", "publish", project, 1, workflow)
        workflow.write_text(templates[0]["toml"].replace('needs = ["implement"]', 'needs = ["absent"]'))
        run("workflow", "validate", project, workflow, error="unknown node absent")
        run("workflow", "revoke", project, first["id"], 1)
        run("service", "stop")
        assert process.wait(timeout=10) == 0
        process = start()
        old = run("workflow", "get", first["id"])
        new = run("workflow", "get", second["id"])
        assert old["revoked_ms"] is not None and old["graph"]["nodes"][0]["agent"]["revision_id"] == agent["id"]
        assert new["revoked_ms"] is None and new["graph"]["nodes"][0]["agent"]["revision_id"] == updated["id"]
        assert len(run("workflow", "list", project)["items"]) == 2
        print("PASS: TOML validation, published revisions, diagnostics, immutable Agent pins, revocation and service restart")
    finally:
        if process.poll() is None:
            process.terminate()
            process.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--daemon", type=lambda path: str(Path(path).resolve()), required=True)
    parser.add_argument("--cli", type=lambda path: str(Path(path).resolve()), required=True)
    with tempfile.TemporaryDirectory(prefix="wmcterm-workflow-smoke-") as directory:
        exercise(parser.parse_args(), Path(directory))
