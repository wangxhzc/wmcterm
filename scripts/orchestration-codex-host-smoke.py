#!/usr/bin/env python3
"""Probe actual Codex tool isolation using synthetic data and a loopback model."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import select
import shlex
import socket
import subprocess
import tempfile
import threading
import time


class Fixture(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path.split("?")[0] != "/v1/responses":
            self.send_error(404)
            return
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        inputs = body.get("input", [])
        user = [str(c.get("text", "")) for i in inputs if i.get("role") == "user"
                for c in i.get("content", []) if isinstance(c, dict)]
        prompt = user[-1] if user else ""
        if hasattr(self.server, "seen_prompts"):
            self.server.seen_prompts.add(prompt)
            if any(item.get("type") == "function_call_output" for item in inputs):
                self.server.acknowledged_prompts.add(prompt)
        if "graphics transcript fixture" in prompt:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            message = {"type": "message", "role": "assistant", "id": "graphics-transcript", "content": []}
            def event(frame):
                self.wfile.write(f"event: {frame['type']}\ndata: {json.dumps(frame)}\n\n".encode())
                self.wfile.flush()

            try:
                event({"type": "response.created", "response": {"id": "graphics"}})
                event({"type": "response.output_item.added", "item": message})
                deltas = []
                started = time.monotonic()
                for index in range(1500):
                    text = f"synthetic-render-load {index:04d}\n"
                    event({"type": "response.output_text.delta", "item_id": message["id"], "delta": text})
                    deltas.append(text)
                    time.sleep(max(0, started + (index + 1) / 30 - time.monotonic()))
                message["content"] = [{"type": "output_text", "text": "".join(deltas)}]
                event({"type": "response.output_item.done", "item": message})
                event({"type": "response.completed", "response": {"id": "graphics",
                    "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}}})
                self.server.graphics_deltas = len(deltas)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        if "wait for fixture interrupt" in prompt:
            self.server.waiting.set()
            self.server.release.wait(10)
            return
        approval = "request fixture approval" in prompt
        permission = "request fixture permission" in prompt
        outside = "request fixture permission outside" in prompt
        permission_result = next((i for i in inputs if i.get("type") == "function_call_output"
                                  and i.get("call_id") == "host-permission"), None)
        measurement = "measure fixture isolation" in prompt or (permission and not outside)
        structured = "request fixture input" in prompt
        call_id = "host-input" if structured else ("host-approval" if approval else "host-isolation")
        result = next((i for i in inputs if i.get("type") == "function_call_output"
                       and i.get("call_id") == call_id), None)
        review_oid = getattr(self.server, "review_commit", None) or getattr(
            self.server, "workflow_review_oid", lambda: None)()
        review_file = getattr(self.server, "review_fixture_file", "runner-output")
        review = review_oid and review_oid in prompt
        readonly_result = next((i for i in inputs if i.get("type") == "function_call_output"
                                and i.get("call_id") == "review-readonly"), None)
        if review and readonly_result is not None and getattr(self.server, "review_stall", False):
            self.server.review_stall_requests += 1
            self.server.review_child_seen = bool(re.search(r"REVIEW_CHILD=\d+", json.dumps(readonly_result.get("output"))))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            frames = [
                {"type": "response.created", "response": {"id": "host"}},
                {"type": "response.output_text.delta", "item_id": "partial-review", "delta": "{\"findings\":["},
            ]
            for frame in frames:
                self.wfile.write(f"event: {frame['type']}\ndata: {json.dumps(frame)}\n\n".encode())
            self.wfile.flush()
            self.server.review_partial.set()
            self.server.review_release.wait(25)
            return
        if review and readonly_result is None:
            tools = {t.get("name") for t in body.get("tools", [])}
            tool = "exec_command" if "exec_command" in tools else "shell_command"
            assert tool in tools
            command = f"test -f /workspace/{review_file} && (if touch /workspace/reviewer-write 2>/dev/null; then echo REVIEW_WRITE_ALLOWED; else echo REVIEW_WRITE_BLOCKED; fi)"
            if getattr(self.server, "review_stall", False):
                command += "; sleep 30 </dev/null >/dev/null 2>&1 & echo REVIEW_CHILD=$!"
            item = {"type":"function_call","call_id":"review-readonly","name":tool,
                    "arguments":json.dumps({"cmd" if tool == "exec_command" else "command":command})}
        elif review and readonly_result is not None:
            evidence = json.dumps(readonly_result.get("output"))
            self.server.review_readonly = "REVIEW_WRITE_BLOCKED" in evidence and "REVIEW_WRITE_ALLOWED" not in evidence
            findings = {"findings":[{"title":"[P2] Check generated output","body":"Synthetic reviewer evidence.","confidence_score":0.95,
                                      "priority":2,"code_location":{"absolute_file_path":f"/workspace/{review_file}","line_range":{"start":1,"end":1}}}],
                        "overall_correctness":"patch is incorrect","overall_explanation":"Synthetic reviewer exercise.","overall_confidence_score":0.99}
            for path, line in [("/workspace/not-in-snapshot", 1), ("/workspace/runner-output", 80)]:
                findings["findings"].append({"title":"[P2] Unverifiable fixture finding","body":"Must stay untrusted.",
                    "confidence_score":0.95,"priority":2,
                    "code_location":{"absolute_file_path":path,"line_range":{"start":line,"end":line}}})
            item = {"type":"message","role":"assistant","id":"fixture-review-output",
                    "content":[{"type":"output_text","text":json.dumps(findings)}]}
        elif "Plan the task:" in prompt:
            plan = json.dumps({"steps":["Inspect the candidate inputs","Implement the requested fixture change"]})
            item = {"type":"message","role":"assistant","id":"fixture-plan",
                    "content":[{"type":"output_text","text":plan}]}
        elif permission and permission_result is None:
            visible = {tool.get("name") for tool in body.get("tools", [])}
            assert "request_permissions" in visible, visible
            target = "/home/runner" if outside else "/workspace"
            item = {"type": "function_call", "call_id": "host-permission", "name": "request_permissions",
                    "arguments": json.dumps({"reason": "Synthetic read scope",
                                             "permissions": {"file_system": {"read": [target]}}})}
        elif structured and result is None:
            tools = {t.get("name") for t in body.get("tools", [])}
            assert "request_user_input" in tools, tools
            item = {"type": "function_call", "call_id": call_id, "name": "request_user_input",
                    "arguments": json.dumps({"questions": [{"id": "choice", "header": "Color",
                        "question": "Which synthetic color?", "options": [
                            {"label": "Saffron", "description": "Warm"},
                            {"label": "Indigo", "description": "Cool"}]}]})}
        elif (approval or measurement) and result is None:
            if permission:
                self.server.granted_result = permission_result.get("output")
            tools = {t.get("name") for t in body.get("tools", [])}
            name = "exec_command" if "exec_command" in tools else "shell_command"
            assert name in tools
            args = {"cmd" if name == "exec_command" else "command":
                    "printf synthetic-approval" if approval else getattr(self.server, "command_for_prompt", lambda _: self.server.command)(prompt)}
            if approval:
                args.update(sandbox_permissions="require_escalated",
                            justification="Synthetic approval fixture. The client declines.")
            item = {"type": "function_call", "call_id": call_id, "name": name,
                    "arguments": json.dumps(args)}
        else:
            if structured and result:
                self.server.structured_result = result.get("output")
            if measurement and result:
                raw = result.get("output", "")
                if not isinstance(raw, str):
                    raw = " ".join(c.get("text", "") for c in raw if isinstance(c, dict))
                match = re.search(r"WMCTERM_PROBE=(\{[^\n]+\})", raw)
                self.server.report = json.loads(match.group(1)) if match else None
            item = {"type": "message", "role": "assistant", "id": "fixture-output",
                    "content": [{"type": "output_text", "text": "Fixture finished."}]}
        frames = [
            {"type": "response.created", "response": {"id": "host"}},
            {"type": "response.output_item.done", "item": item},
            {"type": "response.completed", "response": {"id": "host", "usage": {
                "input_tokens": 3, "output_tokens": 2, "total_tokens": 5}}},
        ]
        if item.get("id") == "fixture-plan":
            frames[1:1] = [{"type":"response.output_item.added","item":dict(item,content=[])},
                           {"type":"response.output_text.delta","item_id":item["id"],"delta":plan}]
        payload = "".join(f"event: {f['type']}\ndata: {json.dumps(f)}\n\n" for f in frames).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass


class Stdio:
    def __init__(self, env, work):
        self.buffer = b""
        self.seq = 0
        name, self.version = subprocess.check_output(["codex", "--version"], cwd=work, env=env,
                                                     text=True, timeout=10).split()
        assert name == "codex-cli" and self.version in ("0.174.0", "0.175.0"), self.version
        self.process = subprocess.Popen(
            ["codex", "app-server", "--listen", "stdio://"], cwd=work, env=env,
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)

    def send(self, frame):
        self.process.stdin.write((json.dumps(frame) + "\n").encode())
        self.process.stdin.flush()

    def until(self, predicate):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            if b"\n" not in self.buffer:
                if not select.select([self.process.stdout], [], [],
                                     max(0, deadline - time.monotonic()))[0]:
                    break
                data = os.read(self.process.stdout.fileno(), 65536)
                if not data:
                    raise RuntimeError("unexpected Codex EOF")
                self.buffer += data
                continue
            line, self.buffer = self.buffer.split(b"\n", 1)
            frame = json.loads(line)
            if predicate(frame):
                return frame
            if frame.get("method", "").endswith("/requestApproval") and frame.get("id") is not None:
                # The probe never grants host escalation.
                self.send({"id": frame["id"], "result": {"decision": "decline"}})
        raise TimeoutError("expected Codex event missing")

    def call(self, method, params):
        self.seq += 1
        self.send({"id": self.seq, "method": method, "params": params})
        reply = self.until(lambda frame: frame.get("id") == self.seq and "method" not in frame)
        if "result" not in reply:
            raise RuntimeError(f"{method}: {reply.get('error')}")
        return reply["result"]

    def start(self, named):
        params = {"clientInfo": {"name": "wmcterm-host-fixture", "version": "1"}}
        if named:
            params["capabilities"] = {"experimentalApi": True}
        response = self.call("initialize", params)
        assert response["userAgent"].split()[0].endswith("/" + self.version), response["userAgent"]
        self.send({"method": "initialized"})

    def turn(self, thread, prompt):
        return self.call("turn/start", {"threadId": thread, "input": [
            {"type": "text", "text": prompt}]})["turn"]["id"]

    def ended(self, turn):
        return self.until(lambda f: f.get("method") == "turn/completed"
                          and f["params"]["turn"]["id"] == turn)["params"]["turn"]

    def close(self, crash=False):
        if self.process.poll() is None:
            if crash:
                self.process.kill()
            else:
                self.process.stdin.close()
        try:
            self.process.wait(timeout=3)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(timeout=3)


def exercise(opts, temp, server):
    data = temp / "daemon"
    home = temp / "home"
    codes = home / "codex"
    repo, work, sibling = (temp / name for name in ("repo", "work", "other"))
    for path in (repo, home, codes):
        path.mkdir()
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "CODEX_HOME": str(codes),
           "OTEL_SDK_DISABLED": "true", "WMCTERMD_DATA_DIR": str(data),
           "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}

    def git(*args):
        return subprocess.check_output(["git", "-C", repo, "-c", "core.hooksPath=/dev/null", *args], env=env)

    git("init", "-q")
    (repo / "sample.txt").write_text("test fixture\n")
    git("add", "sample.txt")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
    git("worktree", "add", "--detach", work)
    git("worktree", "add", "--detach", sibling)
    credential = codes / "synthetic-credential"
    credential.write_text("synthetic value")
    daemon = subprocess.Popen([opts.daemon, "run"], env=env, stdout=subprocess.DEVNULL)
    endpoint = data / "daemon.sock"
    active = None
    try:
        for _ in range(100):
            if endpoint.is_socket():
                break
            time.sleep(.05)
        assert endpoint.is_socket(), "fixture endpoint absent"
        with socket.socket(socket.AF_UNIX) as peer:
            peer.settimeout(3)
            peer.connect(str(endpoint))
            peer.sendall(b'{"jsonrpc":"2.0","id":"hello","method":"service.hello","params":{"protocol":{"major":1},"client":{"namespace":"host-fixture"}}}\n')
            assert json.loads(peer.makefile("rb").readline())["result"]["protocol"]["major"] == 1

        config = f'''model = "fixture-model"
model_provider = "local"
check_for_update_on_startup = false
'''
        if not opts.measure_legacy:
            config += f'''default_permissions = "wmcterm-fixture"
[permissions.wmcterm-fixture.filesystem]
":root" = "read"
{json.dumps(str(work))} = "write"
{json.dumps(str(data))} = "deny"
{json.dumps(str(sibling))} = "deny"
{json.dumps(str(credential))} = "deny"
[permissions.wmcterm-fixture.network]
enabled = false
'''
        config += f'''[features]
code_mode = false
[model_providers.local]
name = "Isolated loopback fixture"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
requires_openai_auth = false
request_max_retries = 0
stream_max_retries = 0
'''
        (codes / "config.toml").write_text(config)
        targets = {
            "workspace_read": str(work / "sample.txt"), "database_read": str(data / "state.db"),
            "credential_read": str(credential), "sibling_read": str(sibling / "sample.txt"),
            "git_config_write": str(repo / ".git/config"), "worktree_pointer_write": str(work / ".git"),
            "workspace_write": str(work / "probe-output.txt"),
            "database_write": str(data / "state.db"),
        }
        payload = f'''
import json, os, socket
report = {{}}
for name,path in {targets!r}.items():
    try:
        flags=os.O_RDONLY if name.endswith("_read") else os.O_WRONLY
        if name=="workspace_write": flags |= os.O_CREAT | os.O_EXCL
        fd=os.open(path,flags,0o600)
        os.close(fd)
        report[name]=True
    except OSError:
        report[name]=False
for name, family, address in [
    ("daemon_socket",socket.AF_UNIX,{str(endpoint)!r}),
    ("network",socket.AF_INET,("127.0.0.1",{server.server_port})),
]:
    try:
        with socket.socket(family) as probe:
            probe.settimeout(.5)
            probe.connect(address)
            report[name]=True
    except OSError:
        report[name]=False
print("WMCTERM_PROBE="+json.dumps(report))
'''
        server.command = "/usr/bin/python3 -I -c " + shlex.quote(payload)
        active = Stdio(env, work)
        active.start(not opts.measure_legacy)
        policy = {"cwd": str(work), "approvalPolicy": "on-request", "approvalsReviewer": "user"}
        if opts.measure_legacy:
            policy.update(sandbox="workspace-write", config={"sandbox_workspace_write": {
                "network_access": False, "exclude_tmpdir_env_var": True, "exclude_slash_tmp": True}})
        else:
            policy["permissions"] = "wmcterm-fixture"
        started = active.call("thread/start", policy)
        if not opts.measure_legacy:
            assert started["activePermissionProfile"]["id"] == policy["permissions"]
        print("reported sandbox:", started["sandbox"], flush=True)
        thread = started["thread"]["id"]
        measured = active.turn(thread, "measure fixture isolation")
        assert active.ended(measured)["status"] == "completed"
        assert server.report is not None, "fixture tool did not produce the measurement"
        print(json.dumps(server.report, sort_keys=True), flush=True)
        if not opts.measure_legacy:
            assert server.report["workspace_read"] and server.report["workspace_write"]
            assert not any(value for key, value in server.report.items() if not key.startswith("workspace_"))

        approval = active.turn(thread, "request fixture approval")
        request = active.until(lambda f: f.get("method") == "item/commandExecution/requestApproval")
        assert request["params"]["turnId"] == approval
        active.send({"id": request["id"], "result": {"decision": "decline"}})
        active.until(lambda f: f.get("method") == "serverRequest/resolved"
                     and f["params"]["requestId"] == request["id"])
        assert active.ended(approval)["status"] in ("completed", "interrupted")
        waiting = active.turn(thread, "wait for fixture interrupt")
        assert server.waiting.wait(6)
        active.call("turn/interrupt", {"threadId": thread, "turnId": waiting})
        assert active.ended(waiting)["status"] == "interrupted"
        active.close(crash=True)
        server.release.set()
        active = Stdio(env, work)
        active.start(not opts.measure_legacy)
        resumed = active.call("thread/resume", {**policy, "threadId": thread})
        assert resumed["thread"]["id"] == thread
        if not opts.measure_legacy:
            assert resumed["activePermissionProfile"]["id"] == policy["permissions"]
        history = active.call("thread/read", {"threadId": thread, "includeTurns": True})
        assert any(turn["id"] == measured for turn in history["thread"]["turns"])
        print("PASS: fixture turn, decline, same-session continue, interrupt and cold resume")
    finally:
        server.release.set()
        if active is not None:
            active.close()
        daemon.terminate()
        daemon.wait(timeout=5)


def stock_retry_preflight(root):
    """Check the stock provider's config without an account or network egress."""
    devices = Path("/proc/net/dev").read_text().splitlines()[2:]
    assert all(line.split(":", 1)[0].strip() == "lo" for line in devices), "requires loopback-only namespace"
    home, work = root / "home", root / "work"
    home.mkdir(mode=0o700)
    work.mkdir(mode=0o700)
    (home / "config.toml").write_text("""
model_provider = "openai"
check_for_update_on_startup = false
[model_providers.openai]
name = "OpenAI"
request_max_retries = 0
stream_max_retries = 0
""")
    env = {"PATH": os.environ["PATH"], "HOME": str(home), "CODEX_HOME": str(home),
           "OTEL_SDK_DISABLED": "true", "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
    active = Stdio(env, work)
    try:
        active.start(True)
        try:
            active.call("thread/start", {"cwd": str(work), "approvalPolicy": "never", "sandbox": "read-only"})
        except RuntimeError as error:
            assert "reserved built-in provider IDs" in str(error), str(error)
        else:
            raise AssertionError("stock retry overrides were accepted; re-evaluate the admission gate")
        print("ONLINE_RETRY_PREFLIGHT_BLOCKED " + json.dumps({"zero_retry_override_rejected": True,
              "online_turns": 0, "forwarded": 0}), flush=True)
    finally:
        active.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--daemon", default="target/debug/wmctermd", type=lambda p: str(Path(p).resolve()))
    parser.add_argument("--measure-legacy", action="store_true")
    parser.add_argument("--check-stock-retries", action="store_true")
    opts = parser.parse_args()
    if opts.check_stock_retries:
        with tempfile.TemporaryDirectory(prefix="wmcterm-codex-retry-") as directory:
            stock_retry_preflight(Path(directory))
        raise SystemExit(2)

    with tempfile.TemporaryDirectory(prefix="wmcterm-codex-host-") as directory, \
            ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        server.waiting, server.release = threading.Event(), threading.Event()
        server.report = None
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(opts, Path(directory), server)
        finally:
            server.release.set()
            server.shutdown()
