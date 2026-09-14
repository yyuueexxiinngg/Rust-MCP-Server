# 安全指南

## 概述

Rust MCP Server 实现了多层安全机制，在为 AI 助手提供强大功能的同时防止恶意使用。

## 安全架构

```
┌─────────────────────────────────────────────────────────────┐
│                      安全层架构                              │
├─────────────────────────────────────────────────────────────┤
│  第1层：工作目录限制                                          │
│  └── 所有文件操作限制在配置目录内                               │
├─────────────────────────────────────────────────────────────┤
│  第2层：危险命令黑名单（22种模式）                              │
│  └── 阻止 rm、format、dd、fork 炸弹等                         │
├─────────────────────────────────────────────────────────────┤
│  第3层：脚本执行启发检测                                       │
│  └── 检测解释器/脚本文件包装与规避形态                        │
├─────────────────────────────────────────────────────────────┤
│  第4层：两步确认机制                                           │
│  └── 用户必须确认危险操作                                      │
├─────────────────────────────────────────────────────────────┤
│  第5层：审计日志                                              │
│  └── 记录所有命令执行的上下文                                   │
├─────────────────────────────────────────────────────────────┤
│  第6层：资源限制                                              │
│  └── 并发限制、超时、输出/文件大小限制                           │
├─────────────────────────────────────────────────────────────┤
│  第7层：Python 沙箱                                           │
│  └── 文件系统函数拦截、阻塞 open()、路径限制                     │
├─────────────────────────────────────────────────────────────┤
│  第8层：HTTP SSRF 防护                                        │
│  └── 私有 IP 拦截、重定向逐跳重校验、连接限制                    │
├─────────────────────────────────────────────────────────────┤
│  第9层：Bearer Token 认证                                     │
│  └── mutating WebUI 端点可选 `Authorization: Bearer <token>` │
├─────────────────────────────────────────────────────────────┤
│  第10层：CORS 限制                                            │
│  └── 来源限制为 localhost / 127.0.0.1 / ::1 + null            │
└─────────────────────────────────────────────────────────────┘
```

## 安全特性

### 1. 工作目录限制

写操作工具（Write、Edit、Office create/edit、FileOps、Bash、ExecutePython、Archive、Diff、NotebookEdit，以及 `Git` 的写/网络操作）被限制在可配置的工作目录内，防止未授权修改敏感系统文件。只读工具（Glob、Read、Office read、Grep、NoteStorage）与 `Git` 的读操作可以访问文件系统中的任意路径。PDF 编辑在内存中解密加密输入，产物永不加密（见第 15 节）。

**`Git` 安全说明**：读操作不受工作目录限制（与其他只读工具一致）。写与网络操作**默认关闭**，由 `git_allow_write` / `git_allow_network` 门控；开启后写路径（`repo_path`、`paths` 以及由它们发现到的仓库根）必须落在工作目录内，且 checkout/merge/reset-hard 拒绝穿过「已存在且解析到工作树之外」的目录符号链接/联接（含 Windows reparse point）。网络远端仅 https 或本地路径，先过 Web 工具同款 SSRF 校验，再按可选的 `git_allowed_hosts` 白名单过滤；凭据绝不回显、绝不落盘。详见第 14 节。

**`Archive` 安全说明**：归档工具会校验所有源路径、目标路径和归档路径是否在工作目录内。解压出的文件无法逃逸出工作目录：条目名经 `safe_extract_path` 归一化（反斜杠转 `/`、剥去前导 `/`、拒绝盘符与 `..` 组件），并对每个已存在的路径组件做 canonicalize 校验，阻止符号链接逃逸。解压时强制执行 ZIP 炸弹防护（总大小上限 1 GB、单条目上限 100 MB、条目数上限 10,000、压缩比上限 100×——压缩比门仅适用于 zip；`max_uncompressed`/`max_entries` 可调），zip、tar 家族、单文件流与 7z 共用同一组防护参数。创建和解压时跳过归档中的符号链接并记录警告日志。非 UTF-8 的 ZIP 条目名按「UTF-8 严格解码 → GBK → CP437 回退」三级解码，避免中文名 mojibake。7z 的三项设计限制如实声明：头加密为尽力而为（小档案可能保留明文头，条目名/大小无密码可读，内容仍为 AES-256）、创建仅 LZMA2、不支持 append；7z 解压采用条目级临时文件 + 成功后原子改名，错密码/损坏/超限不会截断目标目录既有文件。

**`Office` 安全说明**：读取路径不受工作目录限制（与 Read 一致）；创建与编辑路径（含 `template_path`、`image_path`、`merge_paths`）经工作目录前缀校验。创建操作拒绝覆盖既有文件；`create_from_template` 的模板文件受 100 MB 文件大小门与 500 MB 解压内容门约束。读取/编辑 Office 文件（ZIP 容器）前校验解压总大小不超过 500 MB，防 ZIP 炸弹。XLSX 编辑为重建式（lossy 边界）：不保留公式与格式，含公式时直接拒绝，避免静默丢失。

**`NoteStorage` 安全说明**：便签完全存储在内存中，30 分钟无操作后自动清空。不会持久化到磁盘，也无法在服务器重启后保留。此工具设计为 AI 短期推理的草稿本，而非长期存储。

**工作原理：**
1. 写操作的所有路径被规范化为绝对路径
2. 解析符号链接
3. 检测并阻止路径穿越模式（`../`）
4. 工作目录外的路径对写操作被拒绝
5. 工具路径参数（写面与读面）中的相对路径一律以 `working_dir` 为基准解析；进程当前工作目录不参与路径语义

**配置：**
```bash
# 限制到特定目录
./rust-mcp-server --working-dir /var/mcp-safe

# 使用环境变量
export MCP_WORKING_DIR=/var/mcp-safe
./rust-mcp-server
```

**安全检查（仅写操作）：**
```rust
// 伪代码
fn validate_path(path: &Path, working_dir: &Path) -> bool {
    let normalized = normalize_path(path); // 规范化前置校验
    let canonical = working_dir.canonicalize()?;
    canonical.starts_with(normalized)
}
```

### 2. 危险命令黑名单

`Bash` 工具默认阻止 22 种危险命令模式。

**被阻止的命令：**

| ID | 命令 | 匹配模式 | 平台 | 风险 |
|----|------|----------|------|------|
| 1 | rm | `rm -rf /`, `rm -rf /*` | Linux | 数据销毁 |
| 2 | del | `del /`, `del C:\`, `del *.* /s/q` | Windows | 数据销毁 |
| 3 | format | `format /`, `format C:` | 两者 | 磁盘擦除 |
| 4 | mkfs | `mkfs.`, `mkfs /dev/` | Linux | 文件系统销毁 |
| 5 | dd | `dd if=/dev/zero of=/` | Linux | 磁盘覆盖 |
| 6 | fork 炸弹 | `:(){:|:&};:` | Linux | 拒绝服务攻击 |
| 7 | eval | `eval $(`, ``eval ``` | Linux | 代码注入 |
| 8 | exec | `exec `, `exec(` | Linux | 进程替换 |
| 9 | system | `system(`, `system (` | 两者 | 系统调用 |
| 10 | shred | `shred -`, `shred /` | Linux | 安全删除 |
| 11 | rd | `rd /s /q`, `rmdir /s /q` | Windows | 目录删除 |
| 12 | format | `format` | Windows | 磁盘擦除 |
| 13 | diskpart | `diskpart` | Windows | 磁盘操作 |
| 14 | reg | `reg delete`, `reg add` | Windows | 注册表更改 |
| 15 | net | `net user`, `net stop` | Windows | 网络/账户 |
| 16 | sc | `sc delete`, `sc config` | Windows | 服务控制 |
| 17 | schtasks | `schtasks /create` | Windows | 计划任务 |
| 18 | powercfg | `powercfg /` | Windows | 电源设置 |
| 19 | bcdedit | `bcdedit /` | Windows | 启动配置 |
| 20 | wevtutil | `wevtutil cl` | Windows | 事件日志清除 |
| 21 | PowerShell Remove-Item | `powershell … Remove-Item` + `-Recurse`/`-Force`（含 `shell="powershell"` 下的裸 cmdlet） | Windows | 递归/强制删除（与 `rm -rf` 等价） |
| 22 | PowerShell 磁盘破坏 | `powershell … Format-Volume`/`Clear-Disk`/`Initialize-Disk`/`diskpart`（含裸 cmdlet） | Windows | 卷/磁盘销毁 |

**允许特定命令：**
```bash
# 允许 rm (ID 1) 和 format (ID 3)
./rust-mcp-server --allow-dangerous-commands 1,3
```

### 3. 命令审查模型（黑名单 + 脚本启发）

Bash 命令审查采用两条启发式防线——**危险命令黑名单（22 模式）**与**脚本执行启发链**——命中时由**两步确认**机制（见第 4 节）兜底。经用户批准的决策（对齐命令注入防线弱化），命令注入模式检测链已移除：shell 运算符、命令替换与重定向等元字符不再触发确认，含这些符号的命令普遍直接执行。

**直接执行（无确认）：**

- 管道与链式：`|`、`&&`、`||`
- 命令分隔：`;`
- 命令替换：`$()`（一般位置）、反引号（非命令首位）
- 重定向：`<`、`>`

```bash
# 以下命令直接执行，不触发确认：
cat a | grep b
echo a && echo b
echo $(whoami)
```

**仍触发两步确认：**

1. 危险命令黑名单 22 模式——命令起始位匹配黑名单前缀（如 `rm -rf /`、`eval $(whoami)`）或命中纯子串模式（如 fork 炸弹）；检测**感知本次调用的生效 shell**：`shell="powershell"`/`"pwsh"`（或 `shell_path` 指向 PowerShell、`shell_arg=-Command`）时，21/22 两族同时匹配**裸 cmdlet**（`Remove-Item -Recurse -Force <dir>`）与包裹形式（`powershell -Command "…"`）；非 PowerShell shell（cmd/sh/bash）仍按命令文本匹配，不受影响
2. 脚本执行启发链——解释器/脚本文件包装（`sh evil.sh`、`cmd /C evil.bat`、`source file`、`. file`、反引号开头命令）与规避形态（裸 TAB、宽 Unicode 空白、`$IFS`）

**已知边界（如实声明）：** 黑名单大多按命令**起始前缀**锚定匹配（少数纯子串模式如 fork 炸弹不受起始位置限制）。命令串中**非首位**的危险原语——如 `echo ok; rm -rf /`、`cat a | rm -rf /`、`echo $(rm -rf /)`——不会被黑名单拦截，注入确认兜底也已随检测链移除；该暴露为用户批准的设计取舍。缓解恒存：所有命令经 [AUDIT] 审计日志留痕；Bash 默认禁用（minimal 预设不启用、默认 `--disable-tools` 含 Bash）；WebUI 可随时启停工具；`--allow-dangerous-commands` 开启属管理员显式动作。

**用户自护建议：** 保持 minimal 预设或仅在受信任环境启用 Bash；对含运算符但未触发确认的命令保持警觉；定期审查 [AUDIT] 审计日志。

### 4. 两步确认机制

危险命令（黑名单 22 模式命中）与脚本执行模式（脚本启发链命中）需要通过 AI 助手进行明确的用户确认。

**流程：**
```
1. 首次调用
   └── 返回安全警告
   └── 命令存入待确认列表
   └── 5分钟超时开始
   
2. 用户确认
   └── 用户与 AI 助手查看警告
   └── 用户明确批准执行
   
3. 第二次调用（5分钟内）
   └── 命令匹配待确认条目
   └── 从待确认列表移除
   └── 命令执行
```

**注意：** 待确认命令的哈希计算包含 `shell_path` 和 `shell_arg` 参数，防止通过更换 shell 路径绕过确认。

**确认响应：**
```
安全警告：检测到危险命令 'rm (delete files)'。

命令：rm -rf /home/user/temp

此命令可能对系统或数据造成损害。
请与用户确认是否执行此命令。

如果用户同意，请使用相同参数再次调用 
Bash 工具以确认执行。
```

### 5. 审计日志

所有命令执行尝试都会被记录以供审查。

**日志格式：**
```
[AUDIT] Execute command attempt: cwd=/path, command=ls -la
[AUDIT] Dangerous command pending confirmation: id=1, command=rm -rf /
[AUDIT] Script execution command pending confirmation: command=sh evil.sh
[AUDIT] Dangerous command executed after confirmation: id=1, command=rm -rf /tmp/old
[AUDIT] Script execution command executed after confirmation: command=sh evil.sh
[AUDIT] Command executed: exit_code=0, cwd=/path, resolved_cwd=/path, command=ls -la
[AUDIT] Command started in async mode: id=cmd_abc123, pid=Some(1234), cwd=/path, resolved_cwd=/path, command=sleep 100
[AUDIT] Saved async full output snapshot: command_id=cmd_abc123, path=<system temp>/rust-mcp-server-output/snapshot-….log
[AUDIT] Command timed out: timeout=30, cwd=/path, command=sleep 100
```

**启用调试日志：**
```bash
RUST_LOG=debug ./rust-mcp-server
```

### 6. 并发限制

通过可配置的并发限制防止资源耗尽。

- **默认：** 10 个并发调用
- **最大：** 可通过 `--max-concurrency` 配置
- **每工具：** 所有工具共享同一个并发池

### 7. 超时保护

防止长时间运行的命令挂起。

- **默认：** 30 秒
- **最大：** 300 秒（5 分钟）
- **配置：** 每个命令的超时参数
- **行为：** **同步**命令超时后**不会**被杀，而是转换为由 `Monitor` 跟踪的后台命令（超时前已产生的输出保留，进程身份不变，`Monitor wait` 能取到真实退出码）。`async_mode=true` 时超时作用于后台命令；`disable_timeout=true`（仅 async）不施加进程超时且免于空闲清理

### 8. 输出与内容大小限制

防止大输出或文件导致内存耗尽。

- **命令输出：** 按 `max_output_chars` 逐流截断（默认 50000 字符），UTF-8 安全截断；超限时全量输出快照落系统临时目录（`%TEMP%/rust-mcp-server-output/`），响应附 `[Full output saved]` 与「阅读后及时删除」提醒，快照 30 分钟后自动清理
- **文件写入：** 最大内容大小 100MB
- **媒体图片：** 单图 8MB 上限（超出返回可操作指引，不发送必然被客户端丢弃的图片块）；通用文件读取上限 100MB
- **网页抓取：** 单响应 50MB 上限（WebFetch），超出拒绝
- **网页正文抽取：** text 模式的 HTML 正文抽取设 8 MB 输入门；超过输入门跳过抽取并回退整页纯文本剥离（抽取失败同样回退）
- **Read 文本：** `max_chars` 默认 15,000，上限 500,000 字符（超出上限的请求会收敛并在状态行说明）
- **Python 代码：** 最大 10,000 字符；`script_path` 文件上限 1 MiB 且必须是 `.py`
- **PDF 字体/图片：** 显式 `font_file` 上限 64 MiB，PDF 创建引用的 markdown 图片上限 8 MiB（两者均先经元数据尺寸检查再读取）
- **Shell 命令：** 最大 10,000 字符
- **Markdown 行内解析器：** 最大递归深度 50，防止栈溢出 DoS 攻击

### 9. Python 沙箱

`ExecutePython` 工具在 RustPython 解释器中以沙箱方式运行用户代码；文件系统访问可按服务器经 WebUI/API 切换。

**sandbox 模式（未开启文件系统访问，默认）：**
- `builtins.open`、`_io.open`/`io.open`、`_io.FileIO` 与 `os`/`nt`/`posix` 的文件系统函数（`listdir`、`mkdir`、`remove`、`rename`、`stat`、`walk` 等）抛 `OSError`
- `subprocess` 与 `ctypes` 作为安全基线被拦截
- 元数据谓词 `os.path.{exists,isfile,isdir,lexists,islink,isjunction}` 与 `pathlib.Path.{exists,is_dir,is_file}` **返回 `False`**——与「不可访问」同答，因此不能作为存在性 oracle（上述读写类原语仍抛错）

**开启文件系统访问后：**
- 被包装的入口点限制在工作目录内；路径前缀校验前先用 `os.path.realpath` 解析符号链接
- 相对路径以解释器工作目录为基准（`working_dir` 本身必须位于服务器工作目录内）；越界的元数据谓词返回 `False`（零信息泄露）
- `os.chdir` 拒绝树外目标，且永不改变进程工作目录
- `lexists`/`islink` 额外要求父目录也解析到树内（保留悬空链接语义）

**预存在边界（0.6.0 未改）：** 开启文件系统访问时，`os.open` 与 `pathlib.Path.open` **未**被包装，传给它们的绝对路径仍可能越出工作目录。谓词已于 0.6.0 收紧（此前同时绕过包装层与沙箱拦截）；上述写类原语仍是已知且有文档记录的边界。

**子进程不受审查：** 开启文件系统访问后，`subprocess`/`os.system` 可启动任意进程，这些进程**不**经过 Bash 的危险命令审查，其 cwd 与写入也不受本服务器限制。`env`/`os.environ` 为单次调用覆盖层：服务器进程环境永不被修改，`os.environ` 仅该次执行可见。

**其他运行期事实：** `script_path` 为只读、经 canonicalize、必须是 ≤1 MiB 的 `.py` 文件，其所在目录会前插到 `sys.path`（因此可 import 同目录模块）；traceback 可能回显该文件的源码行。兼容 shim 套件（`MCP_PYTHON_NO_SHIM=1` 可关闭）只补 VM 缺口，不放宽拦截面。冻结的第三方库不改变拦截面；其非 `.py` 数据文件由二进制内嵌表提供（CA 包另会物化到进程私有临时路径，仅 Rust 侧 TLS 读取）。

**执行超时** 由 Rust watchdog 强制：超时后本次调用返回错误，但底层执行线程不会被执行器强杀；重复超时可能累积线程（计数到 3 个卡死线程后拒绝新执行）。

**重要：sandbox 模式不限制网络访问**
- sandbox 模式（`allow_fs_access = false`）只限制文件系统访问，不限制网络。`socket`、`urllib`、`http.client`、`ftplib`、`ssl` 等标准库模块完全可用。
- ⚠️ **警告**：在不受信任的环境中执行 Python 代码时，即便关闭文件系统访问，攻击者仍可通过 `urllib.request.urlopen` 下载并执行远程代码。

**已知限制：超时不终止执行线程**
- `ExecutePython` 工具在超时后仅返回错误响应，不会强制终止底层 RustPython 执行线程。重复执行超时代码可能导致线程和内存资源累积。建议在不受信任的环境中限制该工具的使用频率。

### 10. HTTP SSRF 防护

`WebFetch` 工具包含服务器端请求伪造防护。

**防护措施：**
- 拦截私有 IP 段：`127.0.0.0/8`、`10.0.0.0/8`、`172.16.0.0/12`、`192.168.0.0/16`、`169.254.0.0/16`、`::1`、`::`、`fc00::/7`、`fe80::/10`
- 拦截 IPv4 映射 IPv6 地址（`::ffff:127.0.0.1`）
- 拦截 IPv4 兼容 IPv6 地址（`::x.x.x.x`）
- DNS 解析检查：解析域名主机以检测指向私有 IP 的解析尝试
- 解析结果固定到连接（pinning）：每个已解析地址显式绑定，防止 DNS 重绑定
- 拦截 `localhost` 和 `.localhost` 域名
- 重定向手动逐跳跟随：仅跟随 301/302/303/307/308，上限 5 跳，整链 120 秒总时限；每一跳都先用完整校验链重新校验目标（scheme 白名单 + localhost/私有 IP/DNS 全量解析），并用该跳解析出的地址重新固定（pinning）后才发出请求；`Location` 缺失的 3xx 不跟随，按非 2xx 状态失败；`Location` 无法解析的 3xx 不跟随，直接返回解析错误
- 重定向允许由 https 降级到 http（与浏览器行为一致），但降级后的目标仍须通过同一校验链
- 连接超时：10 秒；请求超时：30 秒
- 未设置每主机空闲连接上限；连接复用遵循 reqwest 默认连接池配置

### 11. 搜索后端凭据管理（Moonshot API key）

`WebSearch` 的后端可配置：默认 `duckduckgo`（无需凭据，现行为）；设为 `moonshot` 时使用远端 API（`POST {"text_query": …}` + `Authorization: Bearer <key>`），任何失败都自动回退 DuckDuckGo——回退结果在输出的 `note` 中说明，`provider` 字段标明实际服务方，每次回退同时记录一条 warn 日志。密钥与端点按以下方式处理：

- **不落盘：** `moonshot_api_key` 带 `#[serde(skip_serializing)]`，并在配置写盘前被显式移除；手工写入 `config.json` 的值在启动时可被读取，但随后的持久化回写会把该键删除（与 `webui_token` 同行为）
- **不进日志：** 启动日志中显示为 `Some([REDACTED])`；远端失败只记录「后端名 + 错误分类 + HTTP 状态码」（如 `unavailable (status; HTTP 500), falling back to 'duckduckgo'`），**不记录响应体的任何片段、请求头或密钥**
- **不回显：** 不进入 WebUI 配置读取/更新字段集（`GET`/`PUT /api/v1/config` 均不含该字段），WebUI 无对应输入框
- **不进工具输出：** 远端失败的细节只进日志——回退成功时输出 DuckDuckGo 结果与兜底说明，回退也失败时才返回 DuckDuckGo 的错误分类；任何路径的响应都不含密钥
- **端点校验：** `moonshot_search_url` 必须是 http/https 且不得内嵌凭据（拒绝 `http://user:pass@host/`）；`provider` 非法、缺少端点或密钥时启动即失败（fail-fast，不静默降级）
- **响应有界：** 远端响应体流式读取、累计超过 1 MiB 立即中断并转入回退（无 `Content-Length` 的远端同样有界）
- **仅管理面可配：** 三个字段均不进入 `PUT /api/v1/config`，只能通过 CLI、环境变量或 `config.json` 配置

建议优先使用环境变量 `MCP_MOONSHOT_API_KEY`（`--moonshot-api-key` 会出现在进程命令行中）；`moonshot_search_url` 会写入 `config.json`，因此不要在 URL 查询串中夹带凭据。

### 12. Bearer Token 认证

配置 `--webui-token` 后，**大多数** WebUI 端点需要 `Authorization: Bearer <token>` 请求头（Bearer 前缀大小写不敏感）。这可以防止未授权访问运行时配置更改（启用危险工具、应用预设、更新配置）。

以下端点保持无认证：
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

其余端点——包括敏感的 `GET` 端点如 `/api/v1/config`、`/api/v1/system-metrics`、`/api/v1/tool/{name}/stats`、`/api/v1/version`——均需要有效 Token。

### 13. CORS 限制

WebUI CORS 层限制为 `localhost`、`127.0.0.1` 和 `::1` 来源（`http` 和 `https`）。已完全移除 `AllowOrigin::any()` 回退，防止不受信任域名的跨源攻击。

MCP 端点（`/mcp`）采用同样的显式列表，且永不输出 `*`：WebUI 端口、MCP 端口与两套 scheme 下的回环别名，外加浏览器对**不透明来源**（`file://` 页面、沙箱 iframe、`data:` 等）发送的字面量 `null` 来源。`--allowed-origins` / `MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"` 可扩展该名单，但只接受回环来源（`http(s)://localhost|127.0.0.1|[::1]`，端口任意）——其它条目一律忽略并告警。预检响应显式列出允许的请求头（`accept`、`authorization`、`content-type`、`mcp-protocol-version`、`mcp-session-id`），因为 `*` 不覆盖 `Authorization`。

### 14. Git 写/网络操作

`Git` 读操作沿用读类工具规则（不受工作目录限制）。写与网络操作**需显式开启**：两者默认均关闭，未开启时每次调用都返回含三种开启方式的指引（`--git-allow-write` / `MCP_GIT_ALLOW_WRITE` / `config.json "git_allow_write"`，网络侧为 `--git-allow-network` / `MCP_GIT_ALLOW_NETWORK` / `"git_allow_network"`）。写与网络传输一律走内置 libgit2 引擎。

**路径：** 写操作的 `repo_path`/`paths`（以及由它们发现到的仓库根）必须落在工作目录内；`fetch`/`pull`/`push` 的本地对端与 clone 目标同样受限。clone 的源可为任意本地路径（只读）；允许从工作目录外 clone，但此后对该 `origin` 的操作会被拒绝并给出指引。checkout/merge/reset-hard 拒绝穿过「已存在且解析到工作树之外」的目录符号链接/联接（含 Windows reparse point），覆盖由仓库内容驱动的写入穿越面。

**远端：** 仅接受 `https://` 或本地路径（`http://`、`ssh://`、`git://` 一律拒绝）。每个 https URL 都过与 Web 工具同款的 SSRF 规则（scheme 白名单 + 拒绝环回/私网/链路本地），配置 `git_allowed_hosts` 时还须命中该主机白名单——校验顺序：scheme → SSRF → 白名单。SSRF 校验为操作前静态检查：传输库内部的 DNS 解析与重定向无法拦截（与 WebFetch 的逐跳重校验不同）。

**凭据：** `auth {username, password}`（password = token/PAT）仅用于 https 远端——绝不回显于结果或错误、绝不写入 `config.json`，也不调用任何 credential helper。URL userinfo 在所有结果与错误（含自动生成的合并提交消息）中脱敏为 `scheme://[REDACTED]@host`。建议使用最小权限 PAT：MCP 请求体由客户端记录，服务端无法控制。

**行为差异：** libgit2 不执行客户端 hooks、外部 diff/merge driver 与 LFS smudge/clean filter，因此引擎不会执行任何由仓库配置指定的命令（clone 一个 LFS 仓库得到指针文件）。**配置视图（0.6.0 修复）：** 内置引擎与 system 引擎、以及用户自己的 `git` 读取同一条配置链（系统级 + 用户级 + 仓库级 gitconfig，含 `core.autocrlf`）——修复前内置引擎注入进程级 `GIT_CONFIG_NOSYSTEM=1`、system 引擎对子进程置空 `GIT_CONFIG_GLOBAL/SYSTEM`，会让机器级行尾策略被静默忽略（`diff` 按原始 CRLF 计数，与用户 `git diff` 不一致，见 F6-P2-1）；两者均不再改动进程环境，也不再屏蔽用户级/系统级配置。`merge`/`pull` 冲突保留 `MERGE_HEAD`，直到 `commit` 或 `merge sub_action=continue`（或 `sub_action=abort`）收尾；`stash pop` 冲突保留该 stash 条目。

### 15. PDF 处理

- **加密输入：** `read`（PDF）与全部 `pdf_*` 操作以及 PDF 的 `set_properties` 均可传 `password`。缺口令/错口令/不支持的加密方式给出明确状态（需口令／口令错误／不支持的 security handler／不支持的版本／加密字典畸形），而不是静默空输出。口令绝不在结果、preview 或日志中回显，也不落盘到 `config.json`。
- **输出永不加密：** 编辑带密码的 PDF 会在内存中解密后重建产物，因此产出的 PDF 不含 `/Encrypt` 字典；操作 preview 会显式说明这一点。
- **写前置：** 所有 PDF 编辑先断言结果非空、在内存中回读序列化字节，最后才原子写盘——校验失败时原文件逐字节不变（页面操作另保持页树 `/Count`、`/Parent` 一致）。
- **字体与图片：** `pdf_insert_text` 嵌入子集字体（仅 TrueType/glyf 轮廓；CFF/OpenType 轮廓字体被明确拒绝并给出指引），缺字时响亮报错而不是写 `.notdef`。显式 `font_file` 必须位于工作目录内且上限 64 MiB；PDF 创建引用的 markdown 图片上限 8 MiB。
- **进程级副作用：** 启动时服务器会一次性设置 `PDFRS_UNICODE_FONT_PATH`（操作者已设置则不覆盖），供 PDF 创建管线定位 CJK 字体。该变量会被随后启动的子进程（Bash/Python/Git）继承；它承载的是字体路径，不是秘密。
- **披露面：** 加密 PDF 按操作逐个报错（Grep 的办公文档文本路径对它不披露信息、返回空文本，属已文档化边界）；PDF 页码/参数误用在任何写入前被拒绝。

## 工具分类

### 安全工具
以下工具大多属于只读或非破坏性操作，使用相对安全。`minimal` 预设默认启用其中 7 个。只读文件工具不受工作目录限制：
- `Glob` - 目录列表（不受工作目录限制）
- `Read` - 文件读取（不受工作目录限制；媒体模式含 8MB 单图门与格式归一）
- `Grep` - 文件内容搜索（不受工作目录限制）
- `WebFetch` - URL 内容抓取（具备 SSRF 防护；重定向手动逐跳跟随，每跳全量重校验并重新 pinning）
- `Git` - Git 仓库操作：读操作不受限（与其他只读工具一致）；写与网络操作需显式开启（`git_allow_write`/`git_allow_network`，默认均 false）、限制在工作目录内，详见第 14 节
- `SystemInfo` - 全面系统信息（操作系统、CPU、内存、磁盘、网络接口、温度）；在低于 Windows 10 的旧版本系统上会自动跳过磁盘、网络和温度数据
- `ExecutePython` - 在嵌入式 RustPython 解释器中执行 Python 代码（无 CPython 依赖）；标准库外加 48 个冻结的第三方纯 Python 发行包。文件系统访问可经 WebUI/API 切换；sandbox 模式拦截文件系统原语并让元数据谓词返回 `False`（见第 9 节）。两种模式下网络访问均不受限。
- `Diff` - 比较文本、文件或目录差异（只读操作，文件/目录模式限制在工作目录内）
- `NoteStorage` - AI 短期内存便签本（30 分钟无操作自动清空）
- `Task` - 创建、列出、更新和删除任务，包含标题、描述、优先级和标签
- `WebSearch` - 搜索网页（后端可配置：默认 DuckDuckGo，或 Moonshot 兼容远端 API，远端失败自动回退 DuckDuckGo；凭据处理见第 11 节；使用外部网络，结果可能变化）
- `AskUser` - 向用户提问或请求确认；**默认禁用**，且依赖客户端 MCP elicitation 能力（未声明 `elicitation.form` 的客户端立即失败）
- `Monitor` - 轮询异步 Bash 命令状态（wait/stream/signal）；不访问文件系统

### 危险工具（8个）
这些工具需要谨慎使用。除 `Git` 外均默认禁用；`Git` 保持读操作默认启用，其写与网络操作保持显式开启（`git_allow_write` / `git_allow_network`）：
- `Write` - 文件写入（可能覆盖数据，限制在工作目录内，100MB 限制）
- `FileOps` - 复制、移动、删除或重命名文件和目录（限制在工作目录内）
- `Edit` - 多模式文件编辑（可能修改文件，限制在工作目录内）
- `Office` - 创建/读取/编辑 Office 文档（读取路径不受工作目录限制；创建/编辑路径受限；创建拒绝覆盖；500MB 解压门；XLSX 编辑为重建式，不保留公式与格式）
- `Git` - Git 仓库操作（读操作不受限；写与网络操作默认关闭并需门控，写路径限制在工作目录内，https 远端过 SSRF 校验与可选 `git_allowed_hosts` 白名单，凭据绝不回显——详见第 14 节）
- `Bash` - Shell 命令执行（具备危险命令黑名单、脚本执行启发检查、两步确认和自定义 shell 路径支持）
- `Archive` - 归档创建/解压/列表/追加（限制在工作目录内；格式矩阵与防护见上文 Archive 安全说明）
- `NotebookEdit` - 读取、写入和编辑 Jupyter .ipynb 笔记本文件（限制在工作目录内）

## 最佳实践

### 管理员指南

1. **设置受限工作目录**
   ```bash
   ./rust-mcp-server --working-dir /var/mcp-safe
   ```
   - 为 MCP 操作创建专用目录
   - 设置适当的文件系统权限
   - 定期审计目录内容

2. **默认工具策略**
   ```bash
   # 使用 minimal 预设启动（默认）
   ./rust-mcp-server --preset minimal
   
   # 使用更严格的预设或不应用预设
   ./rust-mcp-server --preset none
   ```
    - `minimal` 预设仅启用安全的只读工具（7 个）
    - 仅在需要时切换到更高预设（`coding`、`data_analysis`、`system_admin`、`research`、`full_power`）
   - 仅在受信任环境中启用 `Bash`

3. **定期审查审计日志**
   ```bash
   # 过滤审计日志
   grep "\[AUDIT\]" /var/log/mcp-server.log
   
   # 实时监控
   tail -f /var/log/mcp-server.log | grep "\[AUDIT\]"
   ```

4. **网络安全**
   - 仅绑定到本地主机（默认：127.0.0.1）
   - 如需外部暴露使用防火墙规则
   - 远程访问考虑使用 VPN

5. **定期更新**
   - 保持服务器更新到最新安全补丁
   - 查看更新日志了解安全更新

### 用户指南

1. **确认前验证**
   - 确认前始终查看完整命令
   - 理解每个参数和标志的作用
   - 不确定时不要确认

2. **使用具体路径**
   - 尽可能避免使用通配符
   - 使用工作目录内的绝对路径
   - 破坏性操作前仔细检查目标路径

3. **检查工作目录**
   - 确认您在正确的目录中操作
   - 使用 `pwd` 或 `Glob` 确认位置

4. **报告可疑活动**
   - 监控意外的工具调用
   - 报告任何可疑的 AI 行为

## 安全检查清单

生产环境部署前：

- [ ] 工作目录已正确配置和限制
- [ ] 仅启用了必要的工具
- [ ] 危险命令已正确配置
- [ ] 审计日志已启用并正在监控
- [ ] 服务器绑定到本地主机或安全网络
- [ ] 并发限制适合您的硬件
- [ ] 建立了定期日志审查流程
- [ ] 备份策略已就绪
- [ ] 服务器运行最新版本

## 事件响应

### 如果检测到可疑活动

1. **立即行动**
   ```bash
   # 通过 WebUI 或 API 停止 MCP 服务
   curl -X POST http://127.0.0.1:2233/api/mcp/stop
   ```

2. **审查日志**
   ```bash
   # 检查最近的审计日志
   grep "\[AUDIT\]" /var/log/mcp-server.log | tail -100
   ```

3. **检查文件系统**
   - 审查工作目录中的文件
   - 检查未授权的更改
   - 验证系统完整性

## 报告安全问题

请在公开披露前私下报告安全漏洞：

1. 在 GitHub 上创建私人安全公告
2. 包含详细的复现步骤
3. 提供影响评估
4. 给予合理的修复时间

## 第三方组件与许可证

本仓库包含源自第三方项目的内容，版权与许可证声明见仓库根 `THIRD_PARTY_NOTICES.md`：

- **Kimi Code 0.41.0**（MIT License，Copyright (c) 2026 Moonshot AI）——来源 `packages/agent-core/src/tools/builtin/web/`；涉及 `src/mcp/tools/web_search.rs` 的搜索错误分类前缀文案（与上游 `classifySearchError` 逐字相同）、`src/mcp/tools/web_fetch.rs` 的 passthrough 设计思路，以及 Web 工具描述文案的改写借鉴。
- `THIRD_PARTY_NOTICES.md` 按 MIT 许可证要求，随软件的所有副本与实质性部分保留版权声明与许可证全文。

## 参考

- [OWASP 命令注入](https://owasp.org/www-community/attacks/Command_Injection)
- [OWASP 路径遍历](https://owasp.org/www-community/attacks/Path_Traversal)
- [MCP 安全模型](https://modelcontextprotocol.io/)

---

For English version, see [security.md](security.md)
