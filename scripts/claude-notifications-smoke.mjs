import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { spawn, execFileSync } from 'node:child_process';
import { once } from 'node:events';

// Run under xvfb-run; only this temporary application's RPC socket is used.
const binary = resolve(process.argv[2] ?? 'target/release/wmcterm');
const directory = mkdtempSync(join(tmpdir(), 'wmcterm-claude-notifications-'));
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith('WMCTERM_')));
for (const name of ['runtime', 'config', 'data', 'workspace']) {
  mkdirSync(join(directory, name), { mode: 0o700 });
}
Object.assign(env, {
  XDG_RUNTIME_DIR: join(directory, 'runtime'), XDG_CONFIG_HOME: join(directory, 'config'),
  XDG_DATA_HOME: join(directory, 'data'), WGPU_BACKEND: 'gl',
});
const app = spawn(binary, ['gui'], { env, cwd: join(directory, 'workspace'), stdio: 'ignore' });
const exited = once(app, 'exit');
let permission;
const rpc = (method, params = {}) => JSON.parse(execFileSync(binary, [
  'rpc', method, JSON.stringify(params),
], { env, stdio: ['ignore', 'pipe', 'pipe'], timeout: 5000 }));
try {
  let surfaces;
  let workspace;
  for (let i = 0; i < 100; i++) {
    try {
      workspace = rpc('workspace.list')[0].id;
      surfaces = rpc('surface.list', { workspace });
      if (surfaces.length) break;
    } catch (error) {
      if (i === 99) throw error;
    }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert.ok(surfaces?.length, 'isolated GUI did not start');
  const surface = surfaces[0].id;
  const metadata = () => rpc('surface.list', { workspace }).find(item => item.id === surface).agent;
  const terminalState = () => rpc('app.diagnostics').terminals.find(item => item.surface_id === surface);
  const terminal = terminalState();
  const hookEnv = { ...env, WMCTERM: '1', WMCTERM_SURFACE_ID: surface,
    WMCTERM_WORKSPACE_ID: workspace, WMCTERM_TERMINAL_LIFECYCLE_ID: terminal.lifecycle_id };
  const launchEnv = { ...hookEnv, CLAUDE_CONFIG_DIR: join(directory, 'claude') };
  delete launchEnv.CLAUDE_CODE_SIMPLE;
  delete launchEnv.CLAUDE_CODE_SAFE_MODE;
  for (const options of [
    ['--bare'], ['--safe-mode'], ['--restricted'], ['--setting-sources=user'],
    ['--settings', '{"disableAllHooks":true}'],
    ['--settings={"allowManagedHooksOnly":true}'],
  ]) {
    assert.throws(() => execFileSync(binary, ['agent', 'claude', ...options, '--version'], {
      env: launchEnv, cwd: join(directory, 'workspace'), timeout: 5000, stdio: ['ignore', 'pipe', 'pipe'],
    }), /disable wmcterm hooks/);
  }
  for (const flag of ['CLAUDE_CODE_SIMPLE', 'CLAUDE_CODE_SAFE_MODE']) {
    assert.throws(() => execFileSync(binary, ['agent', 'claude', '--version'], {
      env: { ...launchEnv, [flag]: '1' }, cwd: join(directory, 'workspace'),
      timeout: 5000, stdio: ['ignore', 'pipe', 'pipe'],
    }), /disable wmcterm hooks/);
  }
  const plan = JSON.parse(execFileSync(binary, ['hook', 'plan', '--agent', 'claude'], { env }));
  const hooks = JSON.parse(plan.snippets[0].content).hooks;
  assert.equal(hooks.PermissionRequest[0].hooks[0].onFailure, 'block');
  for (const option of ['--bg', '--background', '--desktop', '--cloud', '--environment=ccpool_example', '--tmux=classic']) {
    assert.throws(() => execFileSync(binary, ['agent', 'claude', option, '--version'], {
      env: launchEnv, cwd: join(directory, 'workspace'), timeout: 5000, stdio: ['ignore', 'pipe', 'pipe'],
    }), /detaches from the managed terminal/);
  }
  const receive = async (event, payload) => {
    const previous = terminalState().last_hook?.started_at_unix_ns ?? 0;
    const receiver = hooks[event][0].hooks[0];
    execFileSync(receiver.command, receiver.args, {
      env: hookEnv, input: JSON.stringify({ session_id: 'smoke-session', ...payload }), timeout: 5000,
    });
    // The Hook exits after writing to IPC. Wait for the GUI to apply the event.
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      if (terminalState().last_hook?.started_at_unix_ns > previous) return;
      await new Promise(resolve => setTimeout(resolve, 20));
    }
    assert.fail(`GUI did not apply Claude Hook ${event}`);
  };
  const hook = (notification_type, permission_mode = 'auto') => receive('Notification', {
    notification_type, message: 'smoke notification', permission_mode,
  });
  await receive('SessionStart', { permission_mode: 'default' });
  await receive('UserPromptSubmit', { prompt: 'smoke prompt', permission_mode: 'default' });
  assert.equal(metadata().state, 'running');
  await receive('PermissionDenied', { permission_mode: 'auto', tool_name: 'Bash', tool_use_id: 'denied-tool',
    reason: 'Classifier unavailable' });
  assert.equal(metadata().state, 'running');
  assert.deepEqual(rpc('agent.request.list'), []);
  const session = () => terminalState().agent_session;
  await receive('CwdChanged', { old_cwd: join(directory, 'workspace'), new_cwd: join(directory, 'data'),
    cwd: join(directory, 'data') });
  assert.equal(session().cwd, join(directory, 'data'));
  await receive('DirectoryAdded', { directory: join(directory, 'workspace'), source: 'slash_command' });
  assert.deepEqual(session().additional_directories, [join(directory, 'workspace')]);
  await receive('CwdChanged', { agent_id: 'child', old_cwd: join(directory, 'data'), new_cwd: '/child-only', cwd: '/child-only' });
  await receive('DirectoryAdded', { agent_id: 'child', directory: '/child-only', source: 'register_repo_root' });
  assert.equal(session().cwd, join(directory, 'data'));
  assert.deepEqual(session().additional_directories, [join(directory, 'workspace')]);
  assert.equal(metadata().state, 'running');
  await receive('Stop', { permission_mode: 'default' });
  await hook('agent_completed');
  assert.equal(metadata().state, 'idle');
  assert.equal(metadata().run_mode, 'unattended');
  for (const kind of ['elicitation_dialog', 'elicitation_url_dialog', 'quota_auto_resume_stale']) {
    await hook(kind);
    assert.equal(metadata().state, 'waiting_for_input');
    assert.deepEqual(rpc('agent.request.list'), []);
    await hook('auth_success');
    assert.equal(metadata().state, 'waiting_for_input');
    await hook('quota_auto_resume_fired');
    assert.equal(metadata().state, 'running');
    assert.deepEqual(rpc('agent.request.list'), []);
  }
  await hook('agent_completed', 'bypassPermissions');
  assert.equal(metadata().state, 'running');
  assert.equal(metadata().run_mode, 'full-access');
  await hook('permission_prompt');
  assert.equal(metadata().state, 'waiting_for_permission');
  assert.deepEqual(rpc('agent.request.list'), []);
  await hook('auth_success', 'default');
  assert.equal(metadata().run_mode, 'interactive');
  const diagnostics = JSON.parse(execFileSync(binary, ['diagnostics'], { env, timeout: 10000 }));
  const observed = diagnostics.terminals.find(item => item.surface_id === surface);
  assert.equal(observed.last_hook.executable, binary);
  assert.ok(observed.last_hook.started_at_unix_ns > 0);
  assert.equal(diagnostics.client_executable, binary);
  assert.equal(diagnostics.server_executable, binary);
  await receive('SessionStart', { session_id: 'second-session', permission_mode: 'default' });
  assert.equal(metadata().session_id, 'second-session');
  await receive('SessionStart', { permission_mode: 'auto' });
  assert.equal(metadata().session_id, 'smoke-session');
  permission = spawn(hooks.PermissionRequest[0].hooks[0].command, hooks.PermissionRequest[0].hooks[0].args, {
    env: hookEnv, stdio: ['pipe', 'pipe', 'pipe'],
  });
  let permissionOutput = '';
  let permissionError = '';
  permission.stdout.on('data', bytes => { permissionOutput += bytes.toString(); });
  permission.stderr.on('data', bytes => { permissionError += bytes.toString(); });
  const permissionExit = once(permission, 'exit');
  permission.stdin.end(JSON.stringify({ hook_event_name: 'PermissionRequest', session_id: 'smoke-session',
    cwd: join(directory, 'workspace'), permission_mode: 'default', tool_name: 'Bash', tool_use_id: 'smoke-tool', tool_input: { command: 'pwd' } }));
  let request;
  for (let i = 0; i < 100; i++) {
    request = rpc('agent.request.list')[0];
    if (request) break;
    await new Promise(resolve => setTimeout(resolve, 50));
  }
  assert.ok(request, `real PermissionRequest Hook did not register: ${permissionOutput} ${permissionError}`);
  await hook('auth_success', 'default');
  assert.equal(rpc('agent.request.list')[0].request_id, request.request_id);
  rpc('agent.request.reply', { request_id: request.request_id, resolution: { choice_id: 'once', approved: true } });
  const permissionTimer = setTimeout(() => permission.kill('SIGKILL'), 5000);
  try {
    assert.equal((await permissionExit)[0], 0);
    assert.equal(JSON.parse(permissionOutput).hookSpecificOutput.decision.behavior, 'allow');
  } finally { clearTimeout(permissionTimer); }
  console.log('Claude launch guards, notification and mode smoke passed');
} finally {
  if (permission && permission.exitCode === null && permission.signalCode === null) permission.kill('SIGKILL');
  if (app.exitCode === null && app.signalCode === null) app.kill('SIGTERM');
  const timer = setTimeout(() => app.kill('SIGKILL'), 5000);
  try { await exited; } finally {
    clearTimeout(timer);
    rmSync(directory, { recursive: true, force: true });
  }
}
