# wmctermd 平台、安全、观测与验证

本文件区分已有应用行为、拟建控制与隔离探针结果。当前 wmcterm 的交互模式由 GUI/PTY 和现有 Codex/Claude 桥管理。现有 `wmcterm-agent` 的 Linux PID 身份校验使用 `/proc`、启动身份及 terminal/surface 路由变量，不能直接授权新的后台 scope。daemon 使用独立身份与进程控制。

## 1. 信任边界

| 对象 | 授权原则 | 实现与证据要求 |
| --- | --- | --- |
| 人类控制端 | 当前 OS 用户的受信 GUI/CLI，或经其明确启动的同用户控制程序 | Unix 0700 私有目录 + socket 0600 + peer UID；Windows 同用户 ACL、拒绝远程客户端并查询 peer token。ID 是对象定位，权限从连接和服务策略派生 |
| daemon | 信任配置和持久对象，单实例拥有任务与 runner | 实例锁、旧端点身份检查、受控数据目录、发布签名/版本检查方案；失败阻塞新派发 |
| Provider host | 受信固定安装的 Codex CLI，在选定 profile 中管理线程及模型连接 | 钉定二进制与兼容证据、专用 `CODEX_HOME`、受控配置。provider 自报字段不能证明 OS 隔离 |
| 工具、模型输出与仓库文件 | 作为不受信输入，工具执行遵循明确策略 | tool 沙箱、目录及凭据最小可见性、输出校验、时间/资源限制；仓库中的定义不能授权网络、工具或额外根 |
| 外部操作者与终端 | 普通终端是用户自身执行面；受管写 shell 使用同一个锁 | daemon/GUI 同 user 下的任意程序拥有 OS 用户权限，平台能规范自己启动的进程与 Agent 工具。对外部文件变更通过对账检测 |

用户授予任务执行，与允许 Git 上传、外部资源调用或操作系统越界是独立动作。仓库注册和工作流发布不修改真实 Codex trust 配置。服务不公开通用 exec、arbitrary Git 或 arbitrary provider RPC。

## 2. 启动、停止与进程树

1. 持久创建 Run/claim/launch intent，记录准备分配的 run scope、策略 revision 和 epoch。worker 发送前复核任务和目录。
2. 为 Run 分配 containment 并记录可靠定位符，再创建 provider 或 check 进程。Linux 原型优先让受控 launcher 在 cgroup v2 子树内启动，或在任何工具可执行前以父子握手完成加入检测。验证 cgroup 归属后才开放 stdio 控制与派发 Turn。Windows 用受管 Job Object，在启动时挂接后恢复进程。spawn 失败关闭 pipe、收尾并持久原因。
3. 进程启动显式 argv、cwd、pipe、环境 allowlist，拒绝同 UID 工具侧读写 daemon 控制凭据。外部 listener 只有管理 socket；stdio per-run 连接无网络控制面。输入、输出、退出通知和取消各用有限通道。
4. Graceful cancel/drain 先持久化 intent、关闭审批入口并按协议中断，等待 grace（首发 10 s）。Linux 用确认归属的 run 子 cgroup 回收并确认无活动成员；Windows 用对应 Job terminate/wait。进程组用于开发/普通信号通知，不能代替强清场能力。旧 PID、boot id 或 containment 标签不匹配时禁止发信号并保持隔离。
5. daemon 重启重新读 run scope、boot 标识、进程创建身份以及 kernel 证据。进程组、PPID 或心跳过期均不足以单独证明无子活动。无可靠退出证据则该 worktree 保持 claim 或进入 needs_attention；资源统计和 UI 标记原因。已证实的旧写者清理后再分类重试。

Linux 生产候选为 systemd 用户级服务和受委托的 cgroup v2 子树，使用 cgroup 控制 CPU、内存与 pids，验证 `cgroup.events` / `cgroup.kill` 能力。可另加用户命名空间、PID namespace 和 mount namespace 用于证据验证。先做最小能力探针，再选绑定与退出保护路径。后台执行及受管写 shell 使用同级清场证明，不完整支持时 GUI 仍可看目录和启动已有普通终端。容器或主机缺少控制器时保持后台派发关闭，错误包含具体能力缺口。

## 3. 沙箱、凭据和 Git 保护

- **环境与文件系统**　为 provider host 加载最小环境。专用且私有的 `CODEX_HOME` 内仅批准配置、必要登录和线程存储。工具层必须排除 daemon socket/数据库、其他任务目录、真实 HOME、SSH agent、用户 hook/config、凭据文件和处理器元数据。用户 PATH、代理、Git trace、`GIT_*` 注入变量不直接传递。工具子进程平台沙箱拒绝外部网络；provider 访问批准的模型服务使用分离权限。工具网络强制关闭的真实 profile 无法建立时，后台功能门保持关闭。
- **最小工作目录**　有效工作根为已登记 worktree 或快照目录和专属 scratch，校验符号链接/挂载重定向、Windows junction/reparse point、挂载可见性及 cwd。选定 Codex 的 provider response 必须符合 sandbox、reviewer、cwd 与所有额外根策略。不得基于单个权限枚举判定实际工具访问；部署验收直接核对文件、socket、网络与跨任务访问。
- **权限风险事件**　后台使用明确的 operator/deny 策略，无隐式 full access。命令/文件批准限当前 scope，额外根与网络授权受平台上限。工具请求必须持当前连接/epoch/ID 及 allowlist，过期、unknown、secret form 按策略拒绝或结束。可确认的普通答案处于有界内存，在日志审计记录决定摘要。
- **Git 元数据**　linked worktree 的 `<worktree>/.git` 通常为指针，指向 common-dir 下的 worktree 元数据。工具看到的指针、worktree 专属 index 元数据、共享对象/refs/config/hooks 需要实际保持只读或不可见，默认不允许并发 Agent 直接写 Git 元数据。平台 Git worker 单独受控修改，使用 argv、路径/OID/ref validation、固定 config、隔离环境，禁用钩子、外部 diff/textconv 和非授权 filters、FSMonitor、子模块初始化、网络 helper。Git 创建可能调用属性相关外部工具，执行前检查配置，执行在受限环境。部分成功用意图对账；Git 移除不用强制或递归兜底。
- **审查隔离**　在只读快照 checkout 上做 review，测试可用专属 scratch。快照生成检查内容、index、HEAD、ignore 策略和排除项；沿 Git OID 或快照 digest 读取证据。发现异步编辑时冻结审查版本与重新核验。工件读取验证路径、size 和 digest，外部传输遵守显式策略。
- **资源预算**　墙钟与审批超时分别计时，OS 控制器约束 CPU/RSS/进程数，IO 字节、队列、产物数量、日志轮转另从应用侧约束。非硬限制的 token/IO 指标显示为软预算。重启前后按持久预算处理，不把崩溃当作清空用量。

## 4. 平台抽象和阶段

```rust
trait HostPlatform {
    fn probe(&self) -> HostCapabilities;
    fn prepare_run(&self, spec: &RunContainmentSpec) -> Result<RunScope, HostError>;
    fn spawn_in_scope(&self, scope: &RunScope, spec: SpawnSpec) -> Result<ContainedIo, HostError>;
    fn sample(&self, scope: &RunScope) -> ResourceSample;
    fn stop_and_verify(&self, scope: &RunScope, grace: Duration) -> SweepOutcome;
}
```

runner 在专属线程或异步 worker 调平台实现；IPC peer 与路径编码为同 crate 的平台子模块，单实例与当前数据目录互斥。返回值包含 `VerifiedEmpty/Active/Unknown`，只在验证空状态时自动释放危险作用域。

| 平台 | 现有边界 | 拟建上线路径 |
| --- | --- | --- |
| Linux | 现有 Unix socket，PTY 与 GPU；`/proc` 辅助 terminal identity | P1 本地服务基本读写，P2 先在支持 cgroup/namespace/Provider 沙箱的宿主验收单 Agent，P5 发布用户服务。进程组可作低权限探针 |
| Windows | 现有 ConPTY、GPU 与 loopback discovery TCP；源码内已有 Windows 分支 | 保持现有终端 IPC，P5 另验 named pipe/ACL、File ID、Job Object、受管 sandbox/目录约束。目标 Windows GNU 编译不能替代 Win 主机运行 |
| macOS | 共享若干 Unix 抽象；平台端到端编排待验证 | P5 先验证原生终端及 LaunchAgent、本机 socket/peer identity、APFS 路径/文件身份、headless build。后台执行需独立通过 provider/工具沙箱与全树清理验证，不能直接套用 Linux cgroup。缺证明时只开放相应已验证能力 |

[Linux cgroup v2](https://www.kernel.org/doc/html/latest/admin-guide/cgroup-v2.html) · [Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [Apple launchd 服务说明](https://developer.apple.com/library/archive/documentation/MacOSX/Conceptual/BPSystemStartup/Chapters/CreatingLaunchdJobs.html)

## 5. 观测模型

| 数据 | 采集与持久 | 诊断与用户展示 |
| --- | --- | --- |
| 结构化日志 | tracing 本机滚动文件。字段 `timestamp,level,component,project_id,run_id,session_id,turn_id,operation_id,reason_code`，另存有界 stderr tail | 按 ID 查链路，报错装载上下文摘要。默认 8 MiB/run，日志不存凭据、控制 token、秘密答案 |
| 业务事件 | SQLite 与状态同事务，seq 对外。请求、状态和人工审查事件持久，可丢弃的文本增量做合并投影 | 提供 timeline、恢复链、人工处理与理由。采样和裁剪不会移除仍在执行的关键记录 |
| 调度指标 | 内存有界指标和少量聚合快照。queue depth、claim latency、active/blocked/retry count、SQLite/IPC latency、日志丢弃/裁剪量 | `diagnostics.summary` 展示阶段与分位。指标维度为 provider、平台、结果等有限枚举，ID 留给日志 |
| Token | 按协议使用 `thread/tokenUsage/updated` 的当前 turn 值替换同一 Turn 的采样，保持累计与增量语义，连接重放不叠加。未知度单列，cached/reasoning 子项不重复计入 total | P2 用 fixture 验证 last/total 的实际含义，再映射到 turn_usage。子线程分列，只有证实集合互斥时合计。费用没有证据时显示未知 |
| OS 资源 | 取进程范围的 wall time、CPU 累计、memory peak/pids。采样可丢弃中间点，保存最后和 peak。采集版本与 quality 一并落库 | 比较限额和时间点，展示未知或推测与实测依据。无外部监控依赖 |
| 事故证据 | 预定义本机探针输出可见状态、版本、排队阶段、异常操作引用、Git 和进程 scope 核验结果 | CLI/GUI 直接消费。有外发诊断需求时由用户明确导出脱敏数据 |

## 6. 已执行的技术验证与剩余门槛

验证环境为 Linux 6.8.0-151-generic、Git 2.34.1、Codex CLI 0.174.0、bubblewrap 0.6.1、Python sqlite3 3.37.2。所有 fixture 使用临时 Git 仓库、数据目录、虚拟凭据或本机回环 SSE。源码基线见[总设计](agent-orchestration-design.md#1-源码基线与复用结论)。

| 验证项 | 结果 | 结论与待验证边界 |
| --- | --- | --- |
| 真实 Codex stdio、线程与冷恢复 | `initialize/initialized`、只读 `thread/start` 成功。未命名且无 Turn 的线程冷恢复返回 no rollout；`thread/name/set` 后跨进程恢复同一 ID | 线程启动与 rollout 物化是两个可观察事实。后台权限隔离不由它证明 |
| 真实 Codex 与回环 Responses fixture | `turn/start` → 对应 `turn/completed: completed` → `thread/read` 可读此 turn；相同 thread 再起一轮，fixture 挂起后 `turn/interrupt` 得到同 ID 的 `interrupted` | 验证上游线协议与继续/中断。真实外部模型授权仍待验证 |
| Codex 命令审批 | 回环模型 fixture 在第三轮触发 `item/commandExecution/requestApproval`，请求带正确 thread/turn；通过原 stdio 连接发送同 ID 的 `decline`，收到 `serverRequest/resolved` | 验证拒绝与原连接确认；未批准或执行合成工具命令。文件/权限审批、问答、连接失效与其它决定另验 |
| Git worktree 与对账输入 | 临时 linked worktree common-dir 与主仓库身份一致，源 checkout clean，移除保留分支。含空格/中文/引号/换行的路径在 Git 2.34.1 普通 porcelain 中保留原始换行；该版不支持 `-z` | 旧版列表歧义须 fail closed。新版 NUL fixture 和 Windows 路径待实际覆盖 |
| 进程组与 PID namespace | 新建进程组向父/孙进程传递 SIGTERM；合成 PID namespace 中 kill bubblewrap 后后台子进程未执行延后写入 | 已验证有限进程树行为。daemon 双重崩溃、脱离会话及真实 cgroup cleanup 待授予可写 cgroup 的宿主验证 |
| 文件系统隔离探针 | 合成 workspace 可写，挂载只读的 synthetic Git config 写失败，未挂载的凭据文件不可见 | 验证 mount 策略可行。真实 Codex 工具访问、daemon socket、共享 refs、配置重定向及网络隔离未验证 |
| 宿主能力阻塞 | 命令环境 cgroup2 挂载只读，systemd 用户 bus 访问受限；`bwrap --unshare-net` 在该环境无法初始化 loopback | 不能据此判断实际可部署宿主不支持。发布门需要真实委托控制器和工具隔离 |
| DDL 与异常恢复 | SQLite 3.37.2 在临时库执行完整 DDL、完整性及外键检查；5 类冲突被拒绝。SIGKILL 前后验证未提交回滚、已提交意图和事件保留。Git 已创建的目录经 path/ref/OID 查证后由探针补记成功 | SQL 设计和人工对账模型的边界；daemon 的自动恢复、数据版本回退与崩溃故障注入随 P1/P2 实施 |

### 最小隔离复现

以下使用合成权限与临时目录。在具有 Debian 系统路径布局的测试机执行，禁止把真实私有目录绑定入探针。

```sh
d=$(mktemp -d)
trap 'rm -rf -- "$d"' EXIT
mkdir "$d/work" "$d/git-common" "$d/private"
printf fixture > "$d/git-common/config"
printf fixture > "$d/private/credential"
bwrap --unshare-user --unshare-pid --die-with-parent \
  --ro-bind /usr /usr --ro-bind /bin /bin --ro-bind /lib /lib --ro-bind-try /lib64 /lib64 \
  --bind "$d/work" /work --ro-bind "$d/git-common" /git-common --clearenv \
  /bin/sh -ec 'echo ok > /work/out; if echo x > /git-common/config; then exit 40; fi; test ! -e /private/credential'
test "$(cat "$d/work/out")" = ok
test "$(cat "$d/git-common/config")" = fixture
```

将同一 bwrap 参数的 shell payload 换为 `(sleep 1; printf late > /work/late) & printf 'ready\n'; wait`，用 Python `Popen` 读取 ready 后只终止探针 bwrap 进程，等待 1.3 秒，验收 `work/late` 不存在。验证 Git 时在另一个临时目录初始化有首个提交的仓库，创建含中文/空格/引号/实际换行的 worktree，比较两处 `git rev-parse --path-format=absolute --git-common-dir`，检查 `git worktree list --porcelain` 的原始 bytes 后用普通 remove 清理。Git 2.34.1 对 `--porcelain -z` 返回 unknown switch。工作流与 DDL 另有语法及 SQLite fixture。

### Codex 回环复现

把以下代码块复制到临时文件，以固定的 Codex CLI 0.174.0 和 Python 3 运行。仅需宿主允许本机回环 bind。所有模型响应由该进程生成。第三轮专门触发一次合成命令审批并拒绝，不执行工具命令。冷恢复用同样启动参数，第一进程在 `thread/start` 后调用 `thread/name/set`，第二进程完成握手后以原 ID `thread/resume`，并用未命名线程作为对照。发布版 JSON Schema 可用 `CODEX_HOME=<临时目录> codex app-server generate-json-schema --out <临时输出目录>` 生成。

```python
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json, os, pathlib, select, subprocess, tempfile, threading, time

class Fixture(BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path.split('?')[0] != '/v1/responses':
            self.send_error(404)
            return
        request=self.rfile.read(int(self.headers['Content-Length']))
        if b'Wait for cancellation' in request and b'Test permission with fixture' not in request:
            self.server.waiting.set()
            self.server.release.wait(10)
            return
        body=json.loads(request)
        trigger=any(m.get('role')=='user' and any(isinstance(c,dict) and 'Test permission with fixture' in c.get('text','') for c in m.get('content',[])) for m in body.get('input',[]) if isinstance(m,dict))
        has_result=any(m.get('type')=='function_call_output' and m.get('call_id')=='fixture-approval' for m in body.get('input',[]) if isinstance(m,dict))
        if trigger and not has_result:
            tools={t.get('name') for t in body.get('tools',[]) if isinstance(t,dict)}
            name='exec_command' if 'exec_command' in tools else 'shell_command'
            arg='cmd' if name=='exec_command' else 'command'
            args={arg:'printf harmless-fixture', 'sandbox_permissions':'require_escalated','justification':'isolated probe. Deny this request.'}
            item={'type':'function_call','call_id':'fixture-approval','name':name,'arguments':json.dumps(args)}
        else:
            item={'type':'message','role':'assistant','id':'fixture-message','content':[{'type':'output_text','text':'Fixture completed.'}]}
        response = [
            {'type':'response.created','response':{'id':'fixture'}},
            {'type':'response.output_item.done','item':item},
            {'type':'response.completed','response':{'id':'fixture','usage':{'input_tokens':3,'output_tokens':2,'total_tokens':5}}}
        ]
        payload=''.join('event: '+e['type']+'\ndata: '+json.dumps(e)+'\n\n' for e in response).encode()
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream')
        self.send_header('Content-Length',str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
    def log_message(self,*_):
        pass

with tempfile.TemporaryDirectory(prefix='wmcterm-detail-codex-') as name, ThreadingHTTPServer(('127.0.0.1',0),Fixture) as server:
    home=pathlib.Path(name)
    repo=home/'work'; repo.mkdir()
    subprocess.run(['git','init','-q',str(repo)],check=True)
    app=home/'codex'; app.mkdir()
    (app/'config.toml').write_text(f'''model = "mock-model"
model_provider = "local"
check_for_update_on_startup = false
[features]
code_mode = false
[model_providers.local]
name = "Isolated loopback fixture"
base_url = "http://127.0.0.1:{server.server_port}/v1"
wire_api = "responses"
requires_openai_auth = false
request_max_retries = 0
stream_max_retries = 0
''')
    env={key:os.environ[key] for key in ('PATH','LANG') if key in os.environ}
    env.update(HOME=str(home),CODEX_HOME=str(app),OTEL_SDK_DISABLED='true')
    server.waiting, server.release=threading.Event(), threading.Event()
    threading.Thread(target=server.serve_forever,daemon=True).start()
    with (home/'probe.stderr').open('wb') as stderr:
        child=subprocess.Popen(['codex','app-server','--listen','stdio://'],cwd=repo,env=env,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=stderr)
        try:
            buffer=b''
            def send(message):
                child.stdin.write((json.dumps(message)+'\n').encode()); child.stdin.flush()
            def read_until(predicate, timeout=15):
                global buffer
                end=time.monotonic()+timeout
                while time.monotonic()<end:
                    if b'\n' not in buffer:
                        if not select.select([child.stdout],[],[],max(0,end-time.monotonic()))[0]: break
                        data=os.read(child.stdout.fileno(),65536)
                        if not data: raise RuntimeError('app-server EOF')
                        buffer+=data
                        continue
                    first, buffer=buffer.split(b'\n',1)
                    msg=json.loads(first)
                    if predicate(msg): return msg
                raise TimeoutError('Missing expected RPC')
            def call(i,method,params):
                send(dict(id=i,method=method,params=params))
                frame=read_until(lambda m:m.get('id')==i)
                if 'error' in frame: raise RuntimeError(frame['error'].get('message','provider error'))
                return frame['result']
            call(1,'initialize',{'clientInfo':{'name':'wmcterm-design-probe','version':'1.0'}})
            send({'method':'initialized'})
            reply=call(2,'thread/start',{'cwd':str(repo),'sandbox':'read-only','approvalPolicy':'on-request','approvalsReviewer':'user'})
            tid=reply['thread']['id']
            started=call(3,'turn/start',{'threadId':tid,'input':[{'type':'text','text':'Reply with a short status.'}]})
            turn=started['turn']['id']
            completed=read_until(lambda m:m.get('method')=='turn/completed' and m['params']['turn']['id']==turn)
            assert completed['params']['turn']['status']=='completed',completed['params']['turn']['status']
            thread=call(4,'thread/read',{'threadId':tid,'includeTurns':True})
            assert any(t['id']==turn for t in thread['thread']['turns'])
            second=call(5,'turn/start',{'threadId':tid,'input':[{'type':'text','text':'Wait for cancellation.'}]})['turn']['id']
            assert server.waiting.wait(10),'second turn did not reach fixture'
            call(6,'turn/interrupt',{'threadId':tid,'turnId':second})
            ended=read_until(lambda m:m.get('method')=='turn/completed' and m['params']['turn']['id']==second)
            assert ended['params']['turn']['status']=='interrupted',ended['params']['turn']['status']
            third=call(7,'turn/start',{'threadId':tid,'input':[{'type':'text','text':'Test permission with fixture.'}]})['turn']['id']
            ask=read_until(lambda m:m.get('method')=='item/commandExecution/requestApproval')
            assert ask['params']['threadId']==tid and ask['params']['turnId']==third
            assert 'harmless-fixture' in ask['params']['command']
            send({'id':ask['id'],'result':{'decision':'decline'}})
            resolve=read_until(lambda m:m.get('method') in ('serverRequest/resolved','turn/completed'))
            assert resolve['method']=='serverRequest/resolved' and resolve['params']['requestId']==ask['id'],resolve['method']
            print('Codex stdio: command approval request and original connection decline/resolved verified')
        finally:
            child.stdin.close()
            try: child.wait(timeout=3)
            except subprocess.TimeoutExpired: child.kill(); child.wait()
            server.release.set()
            server.shutdown()
```

## 7. 当前 Linux 宿主验收（2026-12-04）

使用 Ubuntu 22.04.5 LTS、Linux 6.8.0-151-generic、systemd 249.11、bubblewrap 0.6.1、Codex CLI 0.174.0。宿主普通用户 UID 1000。验证在默认执行沙箱与经授权的宿主模式中分别采样，并使用临时 Git 仓库、Worktree、数据目录、Socket 和独立 Codex home。模型端为本机 SSE fixture。

| 项目 | 实测证据 | 验收范围 |
| --- | --- | --- |
| 默认沙箱与宿主 | 默认沙箱中的 cgroup 挂载只读，用户 systemd bus 和 Socket pair 返回 EPERM。宿主挂载可写、用户服务运行、`SO_PEERCRED` 返回正确 UID | 默认沙箱的限制不能用于推断宿主能力 |
| 命名空间 | 宿主上 user、PID（fork）、mount、network 四组 `unshare` 各自通过，bubblewrap 的 user/PID/network namespace 组合通过 | 宿主提供 Linux 沙箱原语 |
| 用户委托与 EIO | `user@1000.service` 委托 `memory pids`。systemd 249 把 ExecStart 字符串中的 `$$` 变为 `$`，写入无效 PID 后内核返回 EINVAL，原 Shell probe 将其显示为 I/O error。临时 driver 使用一次原始 `write("0")` 自迁移后，可建立子 cgroup | 恢复有效用户委托测试。修复见 `scripts/orchestration-cgroup-host.py` |
| 实际资源控制 | 用户单元的 32 MiB Runner fixture 观察到 `memory.events max` 与受限 `memory.peak`，超出 8 个进程得到 EAGAIN 与 `pids.events max`；独立 `MemoryMax=32M` 单元也复现 OOM。另在管理员授权的临时系统单元，以普通用户运行测试，实测 `cpu.max=20000 100000` 和 `nr_throttled>0` | CPU 在宿主可用，当前桌面用户服务树无 CPU 委托。测试未改系统配置 |
| 进程树清理 | Rust Runner fixture 核实孙进程属于专属 cgroup，`cgroup.kill` 后确认 `populated 0`。另在瞬时用户单元向 fixture supervisor 注入 SIGKILL，验证 systemd 回收该单元 | 内核清场机制通过。生产仍须把每个受管 Codex 绑定到实际 daemon 拥有且可验证的 scope |
| 跨用户 IPC | 同 UID 正常握手，真实 UID 65534 先被目录权限拒绝。仅测试 fixture 临时允许连接后，UID 65534 可以打开 Socket，但未收到 RPC 帧，`SO_PEERCRED` 拒绝 | 使用 `scripts/orchestration-cross-uid-smoke.py`，需临时管理员认证 |
| Codex 工具隔离 | 真实 Codex 旧 `workspace-write` 可读取合成凭据、daemon SQLite 与另一 Worktree。显式命名 profile 阻止这些读取，且拒绝 SQLite 写、daemon Socket、网络、共享 Git config 和 Worktree `.git` 指针写，允许当前 Worktree 读写 | 两种配置返回的传统 `sandbox` 投影相同。命名 profile 已通过所列合成路径验证，不能据此授权更广的生产路径或批准后提权 |
| Codex 与 daemon 生命周期 | 本机 SSE fixture 实测 App Server 创建线程、工具 Turn、原连接拒绝授权、同线程继续、取消、进程异常退出后的 cold resume。实际 daemon 被 SIGKILL 时，另有一个受控 fixture 进程和已持久化的旧 Run；重启将 Run 标为 uncertain，保持写租约，拒绝重跑 | 两段使用真实程序。生产 daemon 尚未接入真实 Codex Runner，无法把这两段作为完整后台 E2E |

命名 profile 在 `initialize` 明确申请 `experimentalApi`，在 `thread/start/resume` 发送 `permissions`，在响应中核对 `activePermissionProfile.id`。兼容测试验证缺少该字段时拒绝启动 Turn。命名 profile 由可信 launcher 配置，其标识不能代替对规则与 OS 作用域的证明。headless 适配器拒绝扩大工具权限的接受回包，继续支持拒绝和受支持的结构化输入。交互 Codex 的既有路径未改动。生产派发保持关闭。

复现入口为 `scripts/orchestration-cgroup-host.py`（须置于新建且可回收的 `wmcterm-verify-*.service`）、`scripts/orchestration-cross-uid-smoke.py`、`scripts/orchestration-codex-host-smoke.py [--measure-legacy]` 和 `scripts/orchestration-p1-smoke.py --gui --p2-catalog`。命名 profile 测试与旧模式对照均只测合成文件。未调用外部模型或真实账户。此前基于 EIO 与跨 UID 不可用的环境判断由本节修正。[Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) · [systemd 资源控制](https://www.freedesktop.org/software/systemd/man/latest/systemd.resource-control.html)

## 8. Daemon 管理的真实 Codex 验收边界

宿主验收入口由 Cargo 的 `runtime-fixture` feature 构建为独立示例可执行文件。它使用带固定命名前缀的私有 `/tmp` 目录和临时 systemd 单元。生产二进制入口始终使用关闭的派发策略。测试用的 SSE 服务与 App Server 位于同一独立网络命名空间，工具网络由命名 profile 另行拒绝。生产模型通信与凭据路由需要独立验证后才能开放。

Linux launcher 从临时单元专用委托树为 Run UUID 建立 cgroup，设置 CPU、Memory、PIDs，且在 exec 前加入作用域。Bubblewrap 只映射只读系统运行时、当前 Worktree、只读 Worktree `.git` 指针和隔离的 Codex home。可信 launcher 从固定模板生成配置并以只读挂载提供。启动协商验证 Codex 0.174.0 和实际生效的命名 ID，SSE fixture 同时验证实际工具访问范围。宿主用户服务树依旧缺少 CPU 委托，当前使用管理员授权的瞬时系统单元以普通用户运行。生产部署方式仍需确定。

真实后台测试已验证工具受限写入、daemon Socket、数据库、合成凭据、另一 Worktree、Git 共用元数据和模型端口隔离。实际 Codex 审批通过持久账本拒绝，空闲会话可以继续和结束。daemon 在活动 Turn 中被 SIGKILL 后，重启根据持久 launch intent 的专用 cgroup 路径及父树 inode 定位该作用域并清场。Run 继续为 uncertain，保留写租约等待外部事实协调。生产正向批准、外部模型凭据隔离及完整故障注入仍是发布门。

### 单用户委托与最终放行边界

经授权新增 `/etc/systemd/system/user@1000.service.d/60-wmcterm-cpu-delegate.conf`，内容为 `[Service]` 与 `Delegate=cpu memory pids`，随后执行 `systemctl daemon-reload`。生效的单元配置及用户管理器根 cgroup 报告三个控制器。当前活动用户管理器的子树只启用了 Memory 与 PIDs，临时用户子单元即使申明 CPUQuota 也没有 `cpu.max`。本次保留登录会话及应用进程，尚待用户管理器下次激活后的验证。回退范围是移除上述专属文件并执行 `sudo -n systemctl daemon-reload`。宿主集成验证仍由瞬时系统单元授予 CPU、Memory、PIDs，daemon 及其子进程使用普通用户身份。

本轮 launcher 启动前校验 CPU、Memory、PIDs 委托，并验证离线测试命名空间只有 loopback 网络设备。外部副作用协调要求受信启动证据、作用域已核实退出、已关闭连接、未决审批清理及当前 Git 干净基线。旧作用域对账按 Run UUID、父树 inode 和 boot ID 联合验证。未证实在线传输、进程或外部副作用时保留租约。结构化用户输入按原 Turn 回复；扩大权限的批准保持拒绝。当前账户可独立授权登录专用 `CODEX_HOME`，生产凭据隔离与在线访问边界仍待验证，本轮未接触现有登录文件。

### 当前账户的认证边界

宿主 `codex login status` 确认当前账户使用 ChatGPT 登录。固定版本源码的实验性 `account/login/start.chatgptAuthTokens` 允许上游客户端传 access token 和账户标识，App Server 通过 `account/chatgptAuthTokens/refresh` 请求刷新。wmcterm 尚无符合生产要求的令牌生命周期和凭据托管，直接绑定当前用户的 Codex home 不具备同等边界。线上路径宜由同一账户授权专用 `CODEX_HOME`，与用户现有登录目录各自维护。

真实离线 Runner 已使用合成凭据验证 App Server 私有 home、Worktree 符号链接、App Server 的进程文件描述符、环境和根目录，以及工具环境继承与模型端口隔离。工具自己的 PID 命名空间仍可看到它自己的 procfs 视图，验收按实际 App Server 身份检测。该结果支持继续开发专用凭据和模型通信路径，生产开放仍需分别实测在线通信和安全批准。未读取或复制用户现有登录文件。

### 已登录用户的临时 CPU 委托实测

经授权在当前 UID 的 `user@1000.service/cgroup.subtree_control` 暂时加入 CPU，现有进程的配额保持原值。通过自建普通 slice 启动的临时服务仍缺 CPU。使用 `systemd-run --user --slice=-.slice --property='Delegate=cpu memory pids'` 直接挂在用户管理器根下，`wmctermd check-host --exercise` 以 UID 1000 成功建立子树，读回 CPU `20000 100000`、内存 `33554432`、PIDs `8`，随后清理子进程。测试后恢复原始 `memory pids`。整个过程保留当前登录会话。持久单用户 drop-in 在用户管理器下次激活后的实际委托仍需复测。

### 受限正向审批

固定版本的 App Server 发出 `item/permissions/requestApproval` 时，受信 launcher 的命名 profile、cwd 与挂载契约已确认。许可只重申当前 Worktree 根已具备的读取范围，按 Turn 生效。适配器生成固定许可结构，校验请求中读取和 entries 镜像，拒绝网络、写入、路径扩展、未知选项及命令审批。外层继续使用 bubblewrap 的 Worktree 单独挂载及只读 Git 指针，并通过 systemd 独立网络命名空间限制 egress。真实工具在准许后仍执行凭据、SQLite、Socket、其他 Worktree、Git 写入和模型端口的访问检查。生产在线模型的传输预算、专用账户授权及工具网络边界仍需实测。

### 2026-12-07 在线预算预检

授权范围为现有 ChatGPT 账户的专用 `CODEX_HOME`，一次 Task、Execution、Run、Turn，禁止自动重试、继续和子 Agent。浏览器授权的前置条件包含审批与文件隔离、模型出口、请求计数、事前 Token 上限和运行时间控制。

在当前普通用户的临时 systemd 服务中，使用真实 Codex 0.174.0、独立 Git 仓库和非转发本机 HTTP 端点进行预检。服务处于私有网络中。端点收到 1 个模型请求（42,898 字节），请求缺少 `max_output_tokens`、`max_input_tokens` 和 `max_completion_tokens` 字段，向外转发为 0。该预检以状态码 2 结束并验证 Run cgroup 清空。固定版本 `codex-rs/codex-api/src/common.rs` 的生成请求 `ResponsesApiRequest` 也没有可直接配置的输出 Token 限制字段。请求字节数、context window、单个 Turn 和生成后的用量通知都不足以证明在线事前硬上限。

由于事前预算缺少可验证的执行路径，本次未发起浏览器授权，未读取或复制现有凭据，未执行在线任务。生产派发保持关闭。获得批准的 Turn、请求次数仅代表验收额度，合规在线运输仍须先证明额度可以由受信边界拒绝超限请求。

### 软预算与本机在线准入

Token 硬上限已从通用 Provider 准入移除。可报告累计用量的 Provider 可接受软预算，达到阈值后 daemon 中断 Turn 并清理本地进程。一次正在执行的模型请求可能超过阈值，本地超时也不能保证服务端立即停耗。上下文窗口、自动压缩和输出长度不会作为累计预算。CPU、内存和 PIDs 仍由 cgroup 控制。一次性在线验收硬限为一个 Task、Execution、Run、Turn，180 秒本地时限及 20,000 Token 软预算。平台不发起重复运行。

真实 Codex 0.174.0 拒绝覆盖内置 OpenAI Provider 的传输重试配置。已授权保留单个 Turn 内的 Codex 自身重试。模型请求次数由该 Provider 控制，验收不承诺可对云端调用逐次计数。使用官方 ChatGPT 浏览器授权及账户自身额度，不触发购买或充值。

普通用户服务验证了 App Server 可达合成宿主环回端点而工具无法连接，并复核数据库、Socket、合成凭据、进程描述符、其他 Worktree 和 Git 保护。无代理的 HTTPS 在本机超时，使用宿主已有的环回 HTTPS 路径时，隔离挂载内对官方域名的未认证 HEAD 返回 200。试验未新增代理、中继、证书或凭据托管服务。现有交互 Codex 凭据与专用登录彼此独立。

专用目录的官方浏览器授权等待超时，当前试验保留零在线请求记录。认证状态下的在线模型通信、真实账户与工具网络隔离、在线工具写入和退出证明仍须同一轮验收完成。生产派发继续关闭。

再次授权后，专用 ChatGPT 身份检查通过。已开始的唯一 Turn 因 `gpt-5.5` 与该账号的 Codex 登录路径不兼容而失败。退出证据确认 cgroup 清空、范围目录删除、写租约释放。模型生成及登录态工具隔离仍待验收。

随后使用经实际配置核对的 `gpt-6.2-sol` 完成单次在线工具运行。授权 Worktree 内产物生成，八项合成文件、IPC、Git 和网络访问探针被拒绝。Codex 报告 24,670 Token 超过 20,000 软预算，平台记为预算失败。cgroup 清场及写租约释放已核验。生产派发继续关闭。[实际验收记录](agent-orchestration-tasks.md#2026-12-07-codex-模型选择)

当前部署诊断入口 `wmctermd check-production` 分别报告实时 cgroup 委托、bubblewrap 缺失及专用 `codex-home` 的文件所有权问题。检查使用元数据，要求真实私有目录与普通用户所有、权限私有、单链接的普通 `auth.json`。这是部署前置检查，账户认证及工具权限隔离仍由实际运行验证。生产 Runner 尚未接入可派发入口。

`packaging/linux/wmctermd.service` 提供普通用户目录服务的启动模板，使用私有 umask 和 systemd journal。Runner stderr 仅统计字节数及截断状态。调度与运行错误日志使用操作标识、Run ID 和数值错误码，省去原始错误文本。journal 轮转和保留期继承宿主现有配置。Transcript 仍为独立的业务记录，完整留存策略和生产部署下的日志回归待验证。

重启后，普通用户 transient systemd 服务可由用户管理器获得三个控制器。`wmctermd check-host --exercise` 读回 CPU `20000 100000`、内存 `33554432`、PIDs `8`。独立的内核限制用例实测 CPU 限流计数增长、内存上限计数增长、超过 PID 限额的创建失败和子进程组清空。验证过程中没有手动改写用户管理器的父级 `cgroup.subtree_control`。

CPU 在委托服务启动时由 systemd 按需激活。验收单元全数回收后，空闲用户管理器的实时子树列表恢复 `memory pids`。

正式账户命令为 `wmctermd codex-account login|status|logout|capabilities CODEX_EXECUTABLE`。账户写入使用与 daemon 相同的实例锁，浏览器登录强制使用专用 `codex-home` 和文件凭据存储，状态只返回认证布尔值。已安装二进制要求固定版本，生产 Runner 启动 Thread 前通过 App Server 验证 ChatGPT 身份。同一专用账户一次由一个 App Server 使用。

生产 Runner 接入与本机共享的 bwrap、cgroup、stdio 和命名权限配置。准入前，`run --enable-codex` 返回 `authenticated_production_transport_unverified`。单次已授权的生产形态验收使用 `run --verify-production-codex`，要求一次性临时目录与凭据、隔离验收标记、全新数据库及消费回执，并在 SQLite 限制单 Task、Execution、Run 和 Turn。生产上线保留退出证据与未知副作用的租约保护。

应用日志写入 systemd journal，单元速率限定为每 30 秒 1,000 条，保留期限和轮转使用宿主 journal 配置。工具 stderr 在进程内以固定缓冲读取，数据库只留有界字节统计与截断状态。数据库迁移 `0003.sql` 建立 Transcript 查询索引。只有终态且已关闭审批的普通输出参与容量与期限裁剪，工具摘要及恢复审计持续保留。

正式 Launcher 已在普通用户服务中通过专用 ChatGPT 认证及 HTTPS 传输、八项工具隔离探针、CPU 40%、448 MiB、96 PIDs 的运行范围校验。生产入口随用户单元显式启动，要求已登录的私有凭据目录、固定 Codex 版本、可信环回 HTTPS 代理和 cgroup 委托。默认启动仍关闭派发。旧生产进程范围未核实时暂停该账户的派发；范围清理和写租约分别对账。已确认未持久化 Turn 发送意图的生产 Run 仍需通过 Git、请求账本和退出证据检查才可人工释放。已发送或未知的在线效果继续隔离。

正式 daemon 二进制与验收入口共用 Codex Launcher。`run --verify-local-codex` 限定普通用户一次性 systemd 单元、私有无外部路由的网络命名空间、独立临时数据库和本机 SSE。只生成合成凭据。跨单元清理以记录的 boot ID、同一用户管理器下的专用单元路径和 cgroup inode 验证旧范围，未知身份保留租约。清空证明和 Worktree 人工协调各自记录。普通 `wmctermd run` 的生产派发保持关闭。

### P3 审查权限

Git 采集使用临时 index、私有对象目录、字面路径、固定 Git argv 和有界 I/O。禁用外部 diff 与 textconv。Reviewer 的客户端只读挂载经摘要校验的独立 Git checkout，包括其中的 Git 元数据，沿用 P2 外层网络、认证数据和 cgroup 隔离。只读 revision 限一轮及 180 秒，审批策略为拒绝。Codex 0.174.0 的 `exitedReviewMode.review` 文本按不可信建议保留。只有能核对到冻结 patch 的路径和新侧行范围才进入结构化 Findings。用户决定在重新采集内容后持久化，生成的建议不能授予执行权限。

### P4 首批调度边界

普通操作门与 P3 快照审查批准分别记录。当前串行执行复用原 Launcher、环境隔离、资源限制和 Worktree 单写租约。条件与下游输入只消费冻结标量和由平台验证的 Run 结果字段。周期计划默认暂停，通过显式恢复启用，并继续受全局及项目暂停、生产派发开关、Provider 准入、已有执行占用和旧作用域核查约束。

### P4 并行派发与隔离

分支写节点由正式 Scheduler 认领，Worktree 创建走受信 Git 意图和 Runner 现有基准核验，分支写节点在启动前还验证工作树干净。生产 Codex 的专用账户存储继续由单个 App Server 持有。并行 Codex 验证使用本机 SSE 和各 Runner 的合成 Home。生产后台派发默认关闭。

工件输入限定在冻结 DAG 声明的已验证值内。当前运行路径产生受信的标量 JSON 投影。共享 Git 元数据、受控汇合和最终候选验证须沿用独立的受信执行边界。

### 受控 Git 和生产 Codex 并行复核

受控提交捕获受管分支的已跟踪和未被忽略的新文件，使用私有 index，并限制变更条数及字节数。改动 Gitlink 会阻止发布。Git Worker 关闭外部过滤器配置、hooks、外部 diff、fsmonitor、签名与对象替换。汇合使用新建 Git 配置和隔离 checkout，复核源 Worktree 内容、输入 OID 和基准；私有 ref 发布和源 ref 校验位于同一 Git 事务。冲突目录与原始提交在阻塞后保留。

固定 Codex 0.174.0 的进程内刷新锁保护单个 AuthManager，跨进程文件锁保护凭据 compare-and-save；网络刷新位于文件锁之外。对同一凭据代际同时发起网络刷新缺少生产准入证据。官方外部令牌模式要求 host 承担登录及续期。生产继续由单个 App Server 持有专用 CODEX_HOME，工具进程延续凭据拒绝规则和 scope；本机 SSE 每 Run 使用独立合成 Home 和 cgroup。 [固定版本刷新源码](https://github.com/openai/codex/blob/rust-v0.174.0/codex-rs/login/src/auth/manager.rs#L3569-L3639) · [固定版本写锁](https://github.com/openai/codex/blob/rust-v0.174.0/codex-rs/login/src/auth/storage_commit.rs) · [App Server 官方协议](https://learn.chatgpt.com/docs/app-server)

### P4 最终阶段账户与冲突边界

Linux 单用户 P4 经批准按每个专用 ChatGPT 账户一个活动 App Server 验收。账户槽位和 Run 认领在同一 SQLite 事务预留。正常结算前关闭连接并验证进程退出；重启后待核实作用域继续阻止该账户启动新 App Server。Fake 和本机 SSE 仍可独立并行；同账户多个生产 App Server 作为后续增强。

冲突目录以设备和 inode 标识，在归属用户显式租约中使用。提交路径来自 Worker 的原始冲突集合，Linux openat2 限制在目录内并拒绝符号链接和挂载穿越。文件须是拥有者一致的普通 UTF-8 文件，单文件上限 64 KiB，单次提交 512 KiB。Worker 以旧的固定输入在干净目录重放，校验冲突集合，并提交受限内容。原目录、源提交及历史意图保留。

### 项目测试配方隔离

用户主动发布显式 argv、工作目录和资源限制。Worker 以 P3 校验过的候选包重建只读 `/src`，移除私有副本的 Git 元数据，并单独挂载可写临时目录。bubblewrap 创建用户、挂载、PID 和网络隔离，丢弃 capabilities，Tester 继承 `no_new_privs`。命令环境固定，模型账户、真实 HOME、daemon 数据和其他 Worktree 均在挂载范围之外。CPU、Memory 和 PIDs 由现有独立 cgroup 施加，步骤结束先验证清场。

文件产物只来自操作员声明的单文件挂载。Worker 固定宿主文件身份，拒绝符号链接、硬链接、替换及读取过程中变化，核验大小和 SHA-256 后随结算事务发布。下游单独校验同候选、声明的直接依赖及载荷。意图未核实时禁止自动重试。

### Linux 维护与恢复准入

恢复保持 Linux 用户归属与同一路径身份。运行目录仍由服务锁保护。恢复拒绝已占用数据库槽、存活的生产 unit、未知持久化副作用、残留写租约及 Git 身份不匹配。先写恢复准入标记，再发布暂停调度的数据库。即使宿主保留先前的生产服务覆盖配置，标记也会阻止生产 Launcher 启动。操作员核查备份之后的外部变化后，通过显式确认清除标记，再走既有生产启用流程。
