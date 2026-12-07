#!/usr/bin/env python3
"""Exercise frozen Git diffs through the real daemon and CLI with a Fake Provider."""

import argparse
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import time


def wait_for(fn, seconds=15, interval=0.1):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = fn()
        if result:
            return result
        time.sleep(interval)
    raise TimeoutError("expected Diff fixture state was not reached")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cli", required=True, type=lambda path: Path(path).resolve())
    parser.add_argument("--fixture", required=True, type=lambda path: Path(path).resolve())
    parser.add_argument("--screenshots", type=lambda path: Path(path).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="wmcterm-runtime-", dir="/tmp") as directory:
        root = Path(directory)
        data, repo, home = (root / name for name in ("data", "repo", "home"))
        for path in (data, repo, home):
            path.mkdir(mode=0o700)
        env = {
            "PATH": "/usr/bin:/bin", "HOME": str(home),
            "WMCTERMD_DATA_DIR": str(data), "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C",
        }

        def ready_socket():
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                try:
                    client.connect(str(data / "daemon.sock"))
                except (FileNotFoundError, ConnectionRefusedError):
                    return False
                return True

        def git(path, *parts):
            return subprocess.check_output(["git", "-C", path, *parts], env=env, timeout=10)

        def cli(*parts):
            return json.loads(subprocess.check_output([args.cli, *map(str, parts)], env=env, timeout=12))

        git(repo, "init", "-q")
        for name, data_bytes in {
            "rename original.txt": b"fixed rename text\n",
            "delete.txt": b"remove\n",
            "both.txt": b"original\n",
            "binary.dat": b"a\0b",
            "large.txt": b"baseline\n",
        }.items():
            (repo / name).write_bytes(data_bytes)
        git(repo, "add", "--", ".")
        git(repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "baseline")
        base = git(repo, "rev-parse", "HEAD").strip()
        with (root / "daemon.log").open("w+") as log:
            with subprocess.Popen([args.fixture, "fake"], env=env, stdout=log, stderr=log) as daemon:
                try:
                    wait_for(ready_socket)
                    project = cli("project", "register", repo)
                    worktree = cli("worktree", "create", project["id"], project["revision"])["worktree_id"]
                    work = data / "worktrees" / worktree
                    profile = root / "agent.json"
                    profile.write_text(json.dumps({"key": "fixture", "name": "Fixture", "definition": {
                        "provider": "fake", "role": "fixture", "model": "default", "instructions": "",
                        "sandbox": "workspace", "approval": "deny", "max_turns": 1, "wall_seconds": 15,
                        "approval_seconds": 4,
                    }}))
                    agent = cli("agent-definition", "publish", project["id"], 0, profile)
                    task = cli("task", "create", project["id"], worktree, "Freeze diff", "Fixture execution")
                    execution = cli("task", "enqueue", task["id"], task["revision"], agent["id"])["execution_id"]
                    wait_for(lambda: cli("task", "get", task["id"])["state"] == "succeeded")
                    rename = '改名 "引号".txt'
                    git(work, "mv", "--", "rename original.txt", rename)
                    (work / "both.txt").write_text("staged\n")
                    git(work, "add", "--", "both.txt")
                    (work / "both.txt").write_text("working\n")
                    (work / "delete.txt").unlink()
                    (work / "binary.dat").write_bytes(b"x\0y")
                    (work / "large.txt").write_text("long line " + "x" * 120_000 + "\n")
                    raw_name = b"raw-\xff.txt"
                    with open(os.fsencode(work) + b"/" + raw_name, "wb") as stream:
                        stream.write(b"raw path fixture\n")
                    (work / "nested 子目录").mkdir()
                    (work / "nested 子目录" / "child.txt").write_text("nested fixture\n")
                    (work / "link").symlink_to("/outside-checkout")
                    (work / "module").mkdir()
                    git(work, "update-index", "--add", "--cacheinfo", b"160000," + base + b",module")
                    index_path = Path(os.fsdecode(git(work, "rev-parse", "--path-format=absolute", "--git-path", "index").strip()))
                    real_index = index_path.read_bytes()
                    branch = git(work, "symbolic-ref", "HEAD")

                    def snapshot(mode, untracked=False):
                        flags = ["--include-untracked"] if untracked else []
                        row = cli("diff", "snapshot", execution, mode, *flags)

                        def settled():
                            value = cli("diff", "get", row["id"])
                            return value if value["status"] in ("ready", "failed") else None

                        ready = wait_for(settled)
                        assert ready["status"] == "ready", ready
                        return ready

                    def files(shot):
                        return {row["path"]: row for row in cli("diff", "page", shot["id"])["items"]}

                    staged_snapshot = snapshot("staged")
                    staged = files(staged_snapshot)
                    assert staged[rename]["status"].startswith("R")
                    assert staged["module"]["new_mode"] == "160000"
                    assert staged["both.txt"]["additions"] == 1 and "delete.txt" not in staged
                    unstaged = files(snapshot("unstaged"))
                    assert unstaged["binary.dat"]["binary"]
                    assert unstaged["delete.txt"]["status"] == "D"
                    assert "link" not in unstaged
                    captured = snapshot("base", True)
                    listing = files(captured)
                    assert next(f for f in listing.values() if f["path_hex"] == raw_name.hex())["untracked"]
                    assert listing["link"]["new_mode"] == "120000"
                    assert listing["large.txt"]["truncated"]
                    large = cli("diff", "file", captured["id"], listing["large.txt"]["file_id"])
                    assert large["next_offset"] and large["truncated"]
                    assert cli("diff", "file", captured["id"], listing["large.txt"]["file_id"], large["next_offset"])["offset"] == large["next_offset"]
                    file = listing["both.txt"]["file_id"]
                    original = cli("diff", "file", captured["id"], file)
                    assert "+working" in original["text"]
                    assert any(row["new_line"] == 1 and row["kind"] == "added" for row in original["lines"])
                    comment = cli("diff", "comment", captured["id"], file, "new", 1, "Check the new value")
                    edited = cli("diff", "comment-edit", captured["id"], file, comment["id"], comment["revision"], "Check the final value")
                    resolved = cli("diff", "comment-resolve", captured["id"], file, edited["id"], edited["revision"])
                    assert resolved["resolved"] and resolved["context_digest"] == comment["context_digest"]
                    assert cli("diff", "comments", captured["id"], file)["items"][0]["id"] == comment["id"]
                    assert index_path.read_bytes() == real_index and git(work, "symbolic-ref", "HEAD") == branch
                    (work / "both.txt").write_text("later change\n")
                    assert cli("diff", "file", captured["id"], file) == original
                    newer = snapshot("base", True)
                    assert newer["fingerprint"] != captured["fingerprint"]
                    assert cli("diff", "get", captured["id"])["superseded"]
                    assert newer["review_artifact"], newer

                    reviewer_profile = json.loads(profile.read_text())
                    reviewer_profile["key"] = "reviewer"
                    reviewer_profile["definition"]["sandbox"] = "read_only"
                    profile.write_text(json.dumps(reviewer_profile))
                    reviewer = cli("agent-definition", "publish", project["id"], 0, profile)

                    def review(shot):
                        ex = cli("execution", "get", execution)
                        queued = cli("review", "start", execution, shot["id"], ex["revision"], reviewer["id"])
                        def conclude():
                            result = cli("review", "get", queued["id"])
                            return result if result["state"] in ("reviewed", "failed", "uncertain") else None
                        result = wait_for(conclude)
                        assert result["state"] == "reviewed", result
                        assert result["result"]["snapshot_id"] == shot["id"]
                        return result

                    def review_decide(result, action):
                        ex = cli("execution", "get", execution)
                        values = ("review", "decide", result["id"], execution, result["snapshot_id"], result["revision"], ex["revision"], action, "fixture decision")
                        def send():
                            return subprocess.run([args.cli, *map(str, values)], env=env, capture_output=True, timeout=12)
                        with concurrent.futures.ThreadPoolExecutor(2) as clients:
                            responses = list(clients.map(lambda _: send(), range(2)))
                        accepted = [json.loads(response.stdout) for response in responses if response.returncode == 0]
                        assert len(accepted) == 1, responses
                        pending = accepted[0]
                        def conclude():
                            result = cli("review", "decision", pending["id"])
                            return result if result["state"] != "pending" else None
                        return wait_for(conclude)

                    initial_review = review(newer)
                    # External edit happens before any explicit refresh. The decision's own
                    # capture must fail closed even with the original valid revisions.
                    (work / "both.txt").write_text("edit before decision\n")
                    denied = review_decide(initial_review, "approved")
                    assert denied["state"] == "failed" and denied["reason_code"] == "diff_content_changed", denied
                    assert cli("review", "get", initial_review["id"])["state"] == "stale"
                    assert cli("task", "get", task["id"])["state"] == "awaiting_review"
                    first_review = review(snapshot("base", True))
                    assert review_decide(first_review, "changes_requested")["state"] == "applied"
                    rejected = cli("task", "get", task["id"])
                    (work / "both.txt").write_text("requested change\n")
                    execution = cli("task", "retry", task["id"], execution, rejected["revision"], agent["id"])["execution_id"]
                    wait_for(lambda: cli("task", "get", task["id"])["state"] == "succeeded")
                    rechecked = snapshot("base", True)
                    final_review = review(rechecked)
                    assert review_decide(final_review, "approved")["state"] == "applied"
                    assert cli("review", "get", final_review["id"])["state"] == "approved"
                    if args.screenshots:
                        spec = importlib.util.spec_from_file_location("runtime_smoke", Path(__file__).with_name("orchestration-runtime-smoke.py"))
                        ui = importlib.util.module_from_spec(spec)
                        spec.loader.exec_module(ui)
                        args.screenshots.mkdir(parents=True, exist_ok=True)
                        config = root / "XDG_CONFIG_HOME" / "wmcterm"
                        config.mkdir(parents=True)
                        (config / "config.toml").write_text('[keybindings]\n"alt+d" = "orchestration.diff.toggle_layout"\n')
                        with ui.display(root, env) as x11, ui.window(args, root, x11) as key:
                            ui.gui_root(key)
                            ui.choose(key, "Freeze diff")
                            ui.choose(key, "Diff snapshots")
                            ui.choose(key, rechecked["id"][:8])
                            ui.choose(key, "both.txt")
                            subprocess.run(["import", "-window", "root", args.screenshots/"diff.png"], env=x11, check=True)
                            assert (args.screenshots / "diff.png").stat().st_size > 1000
                            key("key", "alt+d")
                            time.sleep(.4)
                            subprocess.run(["import", "-window", "root", args.screenshots/"diff-side-by-side.png"], env=x11, check=True)
                            assert (args.screenshots / "diff-side-by-side.png").stat().st_size > 1000
                            rechecked_file = files(rechecked)["both.txt"]["file_id"]
                            ui.choose(key, "Add file comment")
                            ui.choose(key, "Native file comment")
                            ui.choose(key, "requested change")
                            ui.choose(key, "Native line comment")
                            comments = cli("diff", "comments", rechecked["id"], rechecked_file)["items"]
                            assert {row["body"]: row["line"] for row in comments} == {
                                "Native file comment": None, "Native line comment": 1,
                            }
                            key("key", "Escape")
                            ui.gui_root(key)
                            ui.choose(key, "Freeze diff")
                            ui.choose(key, "Review history")
                            ui.choose(key, final_review["id"][:8])
                            subprocess.run(["import", "-window", "root", args.screenshots/"review.png"], env=x11, check=True)
                            assert (args.screenshots / "review.png").stat().st_size > 1000
                    (work / "both.txt").write_text("change after approval\n")
                    snapshot("base", True)
                    assert cli("review", "get", final_review["id"])["state"] == "stale"
                    (work / "large.txt").write_bytes(b"synthetic interruption input\n" * 500_000)
                    race = cli("diff", "snapshot", execution, "base", "--include-untracked")["id"]
                    wait_for(lambda: (data / "diff-scratch" / race / "working").exists(), interval=0.002)
                    (work / "both.txt").write_text("concurrent change\n")
                    def read_during_capture(_):
                        started = time.monotonic()
                        response = cli("diff", "file", captured["id"], file)
                        assert response == original
                        return time.monotonic() - started
                    with concurrent.futures.ThreadPoolExecutor(6) as clients:
                        latencies = list(clients.map(read_during_capture, range(36)))
                    def race_result():
                        value = cli("diff", "get", race)
                        return value if value["status"] in ("ready", "failed") else None
                    observed = wait_for(race_result)
                    if observed["status"] == "failed":
                        assert observed["reason_code"] == "diff_content_changed", observed
                    else:
                        row = files(observed)["both.txt"]
                        text = cli("diff", "file", race, row["file_id"])["text"]
                        assert ("+change after approval\n" in text) != ("+concurrent change\n" in text)
                    print(f"PASS: concurrent recapture and 36 immutable reads, max {max(latencies):.3f}s")
                    interrupted = cli("diff", "snapshot", execution, "base", "--include-untracked")["id"]
                    with sqlite3.connect(f"file:{data / 'state.db'}?mode=ro", uri=True) as db:
                        deadline = time.monotonic() + 10
                        while time.monotonic() < deadline:
                            row = db.execute("SELECT status FROM diff_snapshots WHERE id=?", (interrupted,)).fetchone()
                            if row == ("capturing",):
                                daemon.kill()
                                break
                            assert row == ("pending",), row
                            time.sleep(0.002)
                        else:
                            raise TimeoutError("capture did not reach its durable dispatch checkpoint")
                    assert daemon.wait(timeout=10) == -9
                    with sqlite3.connect(data / "state.db") as db:
                        db.execute("UPDATE diff_snapshots SET finished_ms=0 WHERE id IN (?,?)",
                                   (staged_snapshot["id"], captured["id"]))
                except Exception:
                    log.seek(0)
                    print(log.read(8192))
                    raise
                finally:
                    if daemon.poll() is None:
                        daemon.terminate()
                        daemon.wait(timeout=10)
            with subprocess.Popen([args.fixture, "fake"], env=env, stdout=log if not log.closed else subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL) as daemon:
                try:
                    wait_for(ready_socket)
                    assert cli("diff", "file", captured["id"], file) == original
                    wait_for(lambda: cli("diff", "get", staged_snapshot["id"])["status"] == "expired")
                    assert cli("diff", "get", captured["id"])["status"] == "ready"
                    crashed = cli("diff", "get", interrupted)
                    assert crashed["status"] == "failed" and crashed["reason_code"] == "diff_capture_interrupted", crashed
                    assert not (data / "diff-scratch" / interrupted).exists()
                    assert snapshot("base", True)["status"] == "ready"
                    bulk = work / "bulk"
                    bulk.mkdir()
                    for number in range(257):
                        (bulk / f"entry-{number}").write_text("synthetic capacity fixture\n")
                    capped = cli("diff", "snapshot", execution, "base", "--include-untracked")
                    def capacity_result():
                        value = cli("diff", "get", capped["id"])
                        return value if value["status"] in ("failed", "ready") else None
                    capacity = wait_for(capacity_result)
                    assert capacity["status"] == "failed" and capacity["reason_code"] == "diff_capacity_exceeded", capacity
                    cli("service", "stop")
                    assert daemon.wait(timeout=10) == 0
                finally:
                    if daemon.poll() is None:
                        daemon.terminate()
                        daemon.wait(timeout=10)
        print("PASS: frozen Diff, comments, Fake Reviewer, changes requested, new execution, approval, stale invalidation and SIGKILL capture recovery")


if __name__ == "__main__":
    main()
