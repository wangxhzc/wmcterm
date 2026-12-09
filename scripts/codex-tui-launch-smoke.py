#!/usr/bin/env python3
"""Real Codex TUI launch; --native-pane uses an isolated loopback model fixture."""
import argparse
from contextlib import ExitStack, suppress
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import runpy
import subprocess
import tempfile
from threading import Thread
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", default="target/debug/wmcterm")
    parser.add_argument("--native-pane", action="store_true")
    args = parser.parse_args()
    binary = str(Path(args.binary).resolve())
    codex = shutil.which("codex")
    assert codex, "codex must be installed"
    with ExitStack() as cleanup:
        directory = cleanup.enter_context(tempfile.TemporaryDirectory(prefix="wmcterm-real-codex-"))
        root = Path(directory)
        env = {key: value for key, value in os.environ.items() if not key.startswith("WMCTERM_")}
        for name in ("runtime", "config", "data", "workspace", "codex"):
            (root / name).mkdir(mode=0o700)
        if args.native_pane:
            fixture = runpy.run_path(str(Path(__file__).with_name("agent-live-contract-smoke.py")))
            server = cleanup.enter_context(ThreadingHTTPServer(("127.0.0.1", 0), fixture["ModelFixture"]))
            server.requests = []
            server.plain_codex = True
            Thread(target=server.serve_forever, daemon=True).start()
            cleanup.callback(server.shutdown)
            (root / "codex" / "config.toml").write_text(f"""
model = "mock-model"
model_provider = "local-fixture"
check_for_update_on_startup = false
[model_providers.local-fixture]
name = "Local test fixture"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
requires_openai_auth = false
[projects."{root / 'workspace'}"]
trust_level = "trusted"
""")
        env.update(XDG_RUNTIME_DIR=str(root / "runtime"), XDG_CONFIG_HOME=str(root / "config"),
                   XDG_DATA_HOME=str(root / "data"), CODEX_HOME=str(root / "codex"),
                   WMCTERM_CODEX_PATH=codex, WMCTERM_UI_LANGUAGE="en", WGPU_BACKEND="gl")

        def rpc(method, params=None):
            return json.loads(subprocess.check_output(
                [binary, "rpc", method, json.dumps(params or {})], env=env,
                stderr=subprocess.DEVNULL, timeout=5))

        def wait(check):
            for _ in range(200):
                try:
                    value = check()
                    if value:
                        return value
                except (subprocess.SubprocessError, OSError):
                    pass
                time.sleep(0.1)
            raise AssertionError("timed out waiting for real Codex TUI")

        def xdo(*args):
            return subprocess.check_output(["xdotool", *args], env=env, text=True).strip()

        with (root / "gui.log").open("wb") as log:
            app = subprocess.Popen([binary, "gui"], cwd=root / "workspace", env=env, stdout=log, stderr=log)
            screen = ""
            workspace = None
            window = None
            try:
                workspace = wait(lambda: rpc("workspace.list"))[0]["id"]
                initial = {surface["id"] for surface in rpc("surface.list", {"workspace": workspace})}
                window = wait(lambda: xdo("search", "--pid", str(app.pid))).splitlines()[0]
                time.sleep(1)
                xdo("windowfocus", "--sync", window)
                xdo("mousemove", "--window", window, "400", "20")
                xdo("click", "1")
                time.sleep(0.3)
                xdo("type", "New Codex")
                time.sleep(0.3)
                xdo("key", "Return")
                target = wait(lambda: next((surface["id"] for surface in rpc("surface.list", {"workspace": workspace})
                                           if surface["id"] not in initial), None))

                def read_screen():
                    nonlocal screen
                    screen = rpc("screen.read", {"surface": target})["text"]
                    assert "invalid remote address" not in screen, screen
                    assert "exited with status" not in screen, screen
                    return screen

                if args.native_pane:
                    layout = rpc("app.capabilities")["codex_child_layout"]
                    assert layout["auto_split_depth_env"] == "WMCTERM_CODEX_MAX_AUTO_DEPTH"
                    wait(lambda: "OpenAI Codex" in read_screen() and "mock-model" in screen)
                    xdo("type", "Start the local pane fixture")
                    wait(lambda: "Start the local pane fixture" in read_screen())
                    # Codex batches fast character input as a paste. Submit after it has settled.
                    time.sleep(0.35)
                    xdo("key", "Return")
                    wait(lambda: "Completed local input test." in read_screen())
                    xdo("type", "/side")
                    time.sleep(0.35)
                    xdo("key", "Return")
                    wait(lambda: "Side from main thread" in read_screen())
                    terminal_ids = {surface["id"] for surface in rpc("surface.list", {"workspace": workspace})}
                    assert terminal_ids == initial | {target}, terminal_ids
                    print("PASS real Codex: native side pane opened in the existing managed terminal")
                else:
                    def ready():
                        return "OpenAI Codex" in read_screen() or "Welcome to Codex" in screen

                    wait(ready)
                    time.sleep(1)
                    assert ready(), screen
                    print("PASS real Codex: command palette launch, remote address accepted, authenticated TUI connected")
            except Exception:
                print(screen)
                if workspace is not None:
                    with suppress(OSError, subprocess.SubprocessError, ValueError):
                        print(rpc("surface.list", {"workspace": workspace}))
                if window is not None:
                    with suppress(OSError):
                        subprocess.run(["import", "-window", window, "/tmp/wmcterm-codex-launch-failure.png"], env=env, check=False)
                print((root / "gui.log").read_text())
                raise
            finally:
                app.terminate()
                try:
                    app.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    app.kill()
                    app.wait(timeout=5)


if __name__ == "__main__":
    main()
