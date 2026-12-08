#!/usr/bin/env python3
"""Install and recover a Linux release using disposable paths and packaged binaries."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time


def exercise(bundle, work, baseline=None):
    home = work / "home"
    home.mkdir(mode=0o700)
    data = work / "data"
    config = home / ".config"
    repo = work / "repo"
    repo.mkdir()
    env = dict(os.environ, PATH="/usr/bin:/bin", HOME=str(home), XDG_CONFIG_HOME=str(config),
               WMCTERMD_DATA_DIR=str(data), GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1")
    # The lifecycle tests use a foreground daemon. Host systemd is verified separately.
    env.pop("DBUS_SESSION_BUS_ADDRESS", None)
    env["XDG_RUNTIME_DIR"] = str(work / "xdg")
    Path(env["XDG_RUNTIME_DIR"]).mkdir(mode=0o700)
    manager = bundle / "manage.sh"
    cli = home / ".local/bin/wmcterm"
    daemon = home / ".local/bin/wmctermd"

    def command(*args, fails=False):
        reply = subprocess.run(args, env=env, text=True, capture_output=True, timeout=90)
        if fails:
            assert reply.returncode != 0, (args, reply.stdout)
        elif reply.returncode:
            raise AssertionError((args, reply.returncode, reply.stderr, reply.stdout))
        return reply.stdout

    def rpc(*args):
        return json.loads(command(cli, *map(str, args)))

    def git(*args):
        command("/usr/bin/git", "-C", repo, *args)

    def start(binary):
        child = subprocess.Popen([binary, "run"], env=env)
        try:
            for _ in range(160):
                result = subprocess.run([cli, "service", "status"], env=env, capture_output=True)
                if result.returncode == 0:
                    assert not json.loads(result.stdout)["agent_execution_enabled"]
                    return child
                assert child.poll() is None, "packaged daemon exited before ready"
                time.sleep(.025)
            raise AssertionError("packaged daemon did not open IPC")
        except BaseException:
            if child.poll() is None:
                child.terminate()
            child.wait(timeout=10)
            raise

    git("init", "-q")
    git("-c", "user.name=P5", "-c", "user.email=p5@example.invalid",
        "commit", "--allow-empty", "-qm", "baseline")
    command(manager, "install")
    assert not (data / "daemon.sock").exists()
    assert command(cli, "--version").split()[1] == command(daemon, "--version").split()[1]
    process = start(baseline or daemon)
    try:
        project = rpc("project", "register", repo, "P5 fixture")
        tree = rpc("worktree", "create", project["id"], project["revision"])
        command(daemon, "backup", work / "live", fails=True)
    finally:
        rpc("service", "drain")
        assert process.wait(timeout=10) == 0
    process = start(daemon)
    try:
        report = rpc("service", "diagnostics")
        assert report["schema"] == 10 and "P5 fixture" not in json.dumps(report)
        assert "service_diagnostics" in rpc("service", "capabilities")["capabilities"]
        assert json.loads(command(daemon, "doctor"))["git"]
        assert rpc("worktree", "get", tree["worktree_id"])["state"] == "ready"
    finally:
        rpc("service", "drain")
        assert process.wait(timeout=10) == 0

    gui_config = config / "wmcterm" / "config.toml"
    gui_config.parent.mkdir(mode=0o700, parents=True)
    gui_config.write_text("[terminal]\n")
    gui_config.chmod(0o600)
    config_backup = work / "with-config"
    command(daemon, "backup", config_backup, "--include-gui-config")
    command(daemon, "restore-gui-config", config_backup, "--confirm", fails=True)
    gui_config.unlink()
    assert json.loads(command(daemon, "restore-gui-config", config_backup, "--confirm"))["gui_configuration_restored"]
    assert gui_config.read_text() == "[terminal]\n"

    corrupt_package = work / "bad-package"
    shutil.copytree(bundle, corrupt_package)
    with (corrupt_package / "bin/wmcterm").open("ab") as changed:
        changed.write(b"invalid package")
    command(corrupt_package / "manage.sh", "upgrade", work / "unused", fails=True)
    assert not (work / "unused").exists()
    upgraded = work / "upgrade-package"
    shutil.copytree(bundle, upgraded)
    (upgraded / "BUILD_ID").write_text((bundle / "BUILD_ID").read_text().strip() + "-fixture-upgrade\n")
    sums = (upgraded / "SHA256SUMS").read_text().splitlines()
    sums = [line for line in sums if not line.endswith("  BUILD_ID")]
    sums.append(hashlib.sha256((upgraded / "BUILD_ID").read_bytes()).hexdigest() + "  BUILD_ID")
    (upgraded / "SHA256SUMS").write_text("\n".join(sums) + "\n")
    archived = work / "upgrade-backup"
    command(upgraded / "manage.sh", "upgrade", archived)
    assert (cli.resolve().parents[1].name).endswith("-fixture-upgrade")
    assert archived.joinpath("manifest.json").is_file()
    command(manager, "upgrade", work / "before-binary-rollback")
    assert cli.resolve().parents[1].name == (bundle / "BUILD_ID").read_text().strip()
    assert sorted(p.name for p in archived.iterdir()) == ["manifest.json", "state.db"]
    restored = lambda path, fails=False: command(daemon, "restore", path, "--confirm", fails=fails)
    restored(archived, fails=True)

    original = work / "preserved-original"
    original.mkdir(mode=0o700)
    for name in ("state.db", "state.db-wal", "state.db-shm", "state.db-journal"):
        if (data / name).exists():
            (data / name).rename(original / name)
    bad = work / "bad-backup"
    shutil.copytree(archived, bad)
    with (bad / "state.db").open("ab") as changed:
        changed.write(b"damage")
    restored(bad, fails=True)
    assert not (data / "state.db").exists()

    def change_database(name, sql):
        version = work / name
        shutil.copytree(archived, version)
        db = version / "state.db"
        with sqlite3.connect(db) as connection:
            connection.execute(sql)
        manifest = json.loads((version / "manifest.json").read_text())
        manifest["database_bytes"] = db.stat().st_size
        manifest["database_sha256"] = hashlib.sha256(db.read_bytes()).hexdigest()
        (version / "manifest.json").write_text(json.dumps(manifest))
        return version

    restored(change_database("unsupported-schema", "PRAGMA user_version=99"), fails=True)
    restored(change_database("checksum-mismatch", "UPDATE schema_migrations SET checksum='changed' WHERE version=10"), fails=True)
    restored(change_database("unresolved", """INSERT INTO operation_intents
        VALUES ('unknown','worktree.create','worktree','unknown','old',NULL,'uncertain','{}',NULL,0,0)"""), fails=True)
    moved = work / "moved-repo"
    repo.rename(moved)
    try:
        restored(archived, fails=True)
    finally:
        moved.rename(repo)
    assert not (data / "state.db").exists()
    assert json.loads(restored(archived))["scheduler_paused"]
    process = start(daemon)
    try:
        assert rpc("scheduler", "status")["paused"]
        assert rpc("project", "get", project["id"])["name"] == "P5 fixture"
        assert rpc("worktree", "get", tree["worktree_id"])["state"] == "ready"
    finally:
        rpc("service", "drain")
        assert process.wait(timeout=10) == 0
    assert (data / "restore-hold").exists()
    assert json.loads(command(daemon, "acknowledge-restore", "--confirm"))["scheduler_paused"]
    assert not (data / "restore-hold").exists()
    command(upgraded / "manage.sh", "uninstall")
    assert not cli.exists() and not daemon.exists()
    assert (data / "state.db").is_file() and (original / "state.db").is_file()
    print("PASS: packaged install, foreground IPC, P4 state, offline backup, binary upgrade/rollback, malformed and divergent restore rejection, GUI settings and retained data")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("bundle", type=lambda value: Path(value).resolve())
    parser.add_argument("--baseline-daemon", type=lambda value: Path(value).resolve())
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="p5-", dir="/tmp") as work:
        exercise(args.bundle, Path(work), args.baseline_daemon)
