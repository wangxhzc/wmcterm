#!/usr/bin/env python3
"""Opt-in host test. Approve administrator authentication for its nobody process."""

import json, os, pathlib, select, socket, subprocess, tempfile, time
binary = str(pathlib.Path('target/debug/wmctermd').resolve())
with tempfile.TemporaryDirectory(prefix='wmcterm-cross-uid-') as temporary:
    root = pathlib.Path(temporary)
    data = root / 'data'
    endpoint = data / 'daemon.sock'
    daemon = subprocess.Popen([binary,'run'], env={**os.environ,'WMCTERMD_DATA_DIR':str(data)})
    try:
        for i in range(100):
            if endpoint.is_socket():
                break
            time.sleep(.05)
        assert endpoint.is_socket(), "fixture daemon missing socket"
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(3)
            client.connect(str(endpoint))
            client.sendall(b'{"jsonrpc":"2.0","id":"hello","method":"service.hello","params":{"protocol":{"major":1},"client":{"namespace":"test"}}}\n')
            assert json.loads(client.makefile("rb").readline())["result"]["protocol"]["major"] == 1
        chooser = ['/usr/bin/sudo','-n'] if subprocess.run(['/usr/bin/sudo','-n','true'],capture_output=True).returncode==0 else ['/usr/bin/pkexec','--disable-internal-agent']
        # One authenticated runner invokes only a fixed Python fixture after UID/GID drop.
        argv = chooser + ['/usr/bin/setpriv','--reuid=65534','--regid=65534','--clear-groups','--no-new-privs','/usr/bin/python3','-I','-c']
        cmd = '''
import os, socket, sys, time
p = sys.argv[1]
assert os.getuid() == 65534
with socket.socket(socket.AF_UNIX) as s:
    try: s.connect(p)
    except PermissionError: pass
    else: raise AssertionError("private endpoint DAC failed")
print("DAC denied", flush=True)
for _ in range(60):
    time.sleep(.05)
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(2)
        try: s.connect(p)
        except PermissionError: continue
        try:
            s.sendall(b'{"jsonrpc":"2.0","id":"hello","method":"service.hello","params":{"protocol":{"major":1},"client":{"namespace":"foreign"}}}\\n')
            assert s.recv(1) == b"", "foreign UID received RPC response"
        except (BrokenPipeError, ConnectionResetError):
            pass
        print("SO_PEERCRED rejected real UID 65534", flush=True)
        break
else:
    raise RuntimeError("failed to reach fixture socket for peer test")
'''
        runner=subprocess.Popen(argv+[cmd,str(endpoint)],stdout=subprocess.PIPE,text=True)
        try:
            assert select.select([runner.stdout], [], [], 45)[0], "administrator authentication timed out"
            assert runner.stdout.readline().strip()=="DAC denied", "privileged helper did not reach DAC probe"
            root.chmod(0o711);data.chmod(0o711);endpoint.chmod(0o666)
            rest=runner.communicate(timeout=6)[0]
            assert runner.returncode==0 and "SO_PEERCRED rejected" in rest,rest
            print(rest.strip())
        finally:
            root.chmod(0o700);data.chmod(0o700);endpoint.chmod(0o600)
            if runner.poll() is None:
                runner.terminate()
                runner.wait(timeout=6)
    finally:
        daemon.terminate()
        daemon.wait(timeout=6)
