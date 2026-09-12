# 架构概述

## 系统架构

```
┌─────────────────────────────────────────────────────────────────────┐
│                        Rust MCP Server v0.5.0                       │
├─────────────────────────────────────────────────────────────────────┤
│  ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────┐  │
│  │   WebUI (Axum)  │  │  MCP 服务       │  │   工具注册表        │  │
│  │                 │  │   (rmcp)        │  │                     │  │
│  │  ┌───────────┐  │  │                 │  │  ┌───────────────┐  │  │
│  │  │ 静态文件   │  │  │  ┌──────────┐   │  │  │ Glob         │  │  │
│  │  └───────────┘  │  │  │Streamable│   │  │  │ Read         │  │  │
│  │  ┌───────────┐  │  │  │   HTTP   │   │  │  │ Write        │  │  │
│  │  │ REST API  │  │  │  └──────────┘   │  │  │ Bash         │  │  │
│  │  │ /api/*    │  │  │                 │  │  │ ... (21工具)  │  │  │
│  │  ┌───────────┐  │  │                 │  │  └───────────────┘  │  │
│  │  │ SSE       │  │  │                 │  │                     │  │
│  │  │ /events   │  │  │                 │  │                     │  │
│  │  └───────────┘  │  │                 │  │                     │  │
│  │  ┌───────────┐  │  │                 │  │                     │  │
│  │  │ 系统指标   │  │  │                 │  │                     │  │
│  │  └───────────┘  │  │                 │  │                     │  │
│  └─────────────────┘  └─────────────────┘  └─────────────────────┘  │
├─────────────────────────────────────────────────────────────────────┤
│  ┌─────────────────┐  ┌─────────────────┐  ┌─────────────────────┐  │
│  │  服务器状态      │  │   配置系统       │  │    安全层          │  │
│  │                 │  │                 │  │                     │  │
│  │  - 工具状态     │  │  - 命令行参数   │  │  - 路径验证         │  │
│  │  - 调用统计     │  │  - 环境变量     │  │  - 危险命令检查     │  │
│  │  - 并发控制     │  │  - 默认值       │  │  - 脚本执行启发检测 │  │
│  │  - 待确认命令   │  │  - 工作目录     │  │  - 审计日志         │  │
│  │  - 工具预设     │  │                 │  │                     │  │
│  │  - 便签存储     │  │                 │  │                     │  │
│  └─────────────────┘  └─────────────────┘  └─────────────────────┘  │
└─────────────────────────────────────────────────────────────────────┘
```

## 组件详情

### WebUI (Axum Web 服务器)

WebUI 提供了一个现代化的控制面板来管理 MCP 服务器。

**功能特性：**
- **静态文件**: HTML、CSS、JS 控制面板文件（编译时嵌入）
- **REST API**: 工具管理和统计接口
- **SSE 端点**: 实时状态更新 (`/api/v1/events`)

**API 端点（带版本前缀）：**
所有端点均支持 `/api/v1/` 前缀（推荐）。旧的 `/api/` 前缀保留为兼容层。

- `GET /api/v1/tools` - 列出所有工具及其状态
- `GET /api/v1/tool/{name}/stats` - 获取工具统计信息
- `GET /api/v1/tool/{name}/detail` - 获取工具详情
- `POST /api/v1/tool/{name}/enable` - 启用/禁用工具
- `POST /api/v1/tools/batch-enable` - 批量启用/禁用工具
- `GET /api/v1/tool-presets` - 列出工具预设
- `GET /api/v1/tool-presets/current` - 获取当前预设
- `POST /api/v1/tool-presets/apply/{name}` - 应用预设
- `GET /api/v1/server-status` - 服务器运行状态
- `GET /api/v1/system-metrics` - 获取实时 CPU、内存、负载指标
- `GET /api/v1/version` - 获取服务器版本信息
- `GET /api/v1/config` - 获取配置
- `PUT /api/v1/config` - 更新配置
- `POST /api/v1/mcp/start` - 将 `mcp_running` 状态标志设为 `true`（不控制实际进程）
- `POST /api/v1/mcp/stop` - 将 `mcp_running` 状态标志设为 `false`（不控制实际进程）
- `POST /api/v1/mcp/restart` - 返回错误；不支持进程内重启（请使用外部进程管理器）
- `GET /api/v1/python-fs-access` - 查看 `execute_python` 文件系统访问状态
- `POST /api/v1/python-fs-access` - 切换 `execute_python` 文件系统访问
- `GET /api/v1/events` - SSE 实时状态更新端点

**认证：**
配置 `--webui-token` 后，**大多数**端点需要 `Authorization: Bearer <token>`（Bearer 前缀大小写不敏感）。以下端点保持开放：
`GET /api/v1/tools`、`GET /api/v1/status`、`GET /api/v1/tool-presets`、`GET /api/v1/python-fs-access`、`GET /api/v1/events`。
其余端点——包括大多数 `GET` 端点和所有 mutating 端点——均需要有效的 Token。

**默认绑定地址**: `127.0.0.1:2233`

### MCP 服务 (rmcp)

使用 `rmcp` crate 实现模型上下文协议。

**传输：**
- **streamable-http**: 唯一的传输方式；stateless + JSON 响应。协议内建 SSE 回退仅用于早发通知；旧版 `sse` 传输已于 0.5.0 移除，且不再有传输模式配置项。

**默认绑定地址**: `127.0.0.1:3344`

**协议支持：**
- JSON-RPC 2.0
- MCP 协议版本与客户端协商（支持至 2026-07-28；已知 legacy 版本原样返回；未知请求回落 2025-11-25）
- 工具发现和调用

**能力：**
- 不声明 `tools.listChanged` 能力，也不推送 `notifications/tools/list_changed`（stateless 传输）；客户端应按需重新列出工具。

### 工具注册表

21 个内置工具，按类别组织：

#### 文件操作类（6 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `Glob` | 列出目录内容，支持增强过滤（最大深度10）。多模式 glob/regex 匹配、排除模式、文件大小/时间过滤。对 UTF-8 文本文件返回字符数和行数。 | 否 | 否 |
| `Read` | 读取文本文件或图片。文本模式：`start_line` 从 1 开始（默认 1，负值从末尾读），`end_line` 为闭区间（默认 500），`output_format="json"` 返回旧 JSON 结构。媒体模式返回 Base64 图片供视觉模型使用，含三道门：BMP/TIFF/ICO 可解码时自动转 PNG（SVG/AVIF/HEIC 返回转换指引而不发图片块）、单图超过 8 MB 前置拒绝并给出指引、meta 含 `delivered_format`/`converted_from`/`hint`。办公文档（DOCX/PPTX/XLSX/PDF/IPYNB）由 Office 工具处理（`operation="read"`）。支持 `paths` 批量读取。不受工作目录限制。 | 否 | 否 |
| `Grep` | 在文件中搜索模式，支持增强过滤（最大深度10）。正则、区分大小写、整词、多行模式。支持搜索办公文档文本内容。 | 否 | 否 |
| `Write` | 并发写入文本文件（创建/追加/覆盖，mode=new/overwrite/append）。创建 Office 文档（DOCX/PPTX/XLSX/PDF/IPYNB）已迁至 Office 工具（`operation="create"`）。限制在工作目录内。 | 是 | 是 |
| `FileOps` | 并发复制、移动、删除或重命名文件和目录。支持 dry_run 预览和 conflict_resolution。 | 是 | 是 |
| `Edit` | 文本编辑：string_replace（默认）、line_replace、insert、delete、patch（行号 1-based）。Office 文档编辑已迁至 Office 工具（`operation="insert"`、`"replace_text"`、`"set_cell"` 或 pdf_* 系列）。限制在工作目录内，可创建新文件。 | 是 | 是 |

#### 查询与数据类（2 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `FileStat` | 获取文件/目录元数据。mode="exist" 用于轻量级存在性检查。完整模式对 UTF-8 文本文件返回字符数和行数，对办公文件（DOCX/PPTX/PDF/XLSX）额外返回 `document_stats`（页面/幻灯片/工作表数量、嵌入图片数量、文本字符数）。 | 否 | 否 |
| `Git` | 运行 git 命令（status、diff、log、show、branch、tag、blame、init、add、commit、config、checkout、merge、reset、stash、remote、clone、fetch、pull、push），无论是否安装系统 git：`engine=auto`（默认）装有系统 git 时走系统 git、否则回落内置 libgit2 引擎；`engine=libgit2`/`engine=system` 强制单一引擎。读操作支持 path/rev 过滤、max_count、format/stat/cached 与 blame 行区间；写与网络操作需显式开启（`git_allow_write`/`git_allow_network`，默认均 false），且一律走内置引擎。网络远端仅 https 或本地路径（过 SSRF 校验；可选 `git_allowed_hosts` 白名单）；读路径不受限，写路径必须在工作目录内。 | 是 | 读否 / 写·网络是 |

#### 系统工具类（3 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `SystemInfo` | 获取系统信息，支持通过 sections 参数获取进程列表。在旧版 Windows 上自动跳过磁盘、网络和温度数据。 | 否 | 否 |
| `Bash` | 执行 shell 命令，支持 working_dir、stdin、async_mode。输出按 `max_output_chars` 逐流截断（默认 50000 字符）；超限时全量输出快照落系统临时目录，响应附 `[Full output saved]` 与阅读后删除提醒。使用 Monitor 监控异步命令。 | 是 | 是 |
| `ExecutePython` | 执行 Python 代码。所有 Python 标准库模块均可使用。文件系统访问可通过 WebUI 切换。 | 否 | 是（仅在启用文件系统访问时） |

#### 网络工具类（1 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `WebFetch` | 抓取公开 http/https URL（浏览器 User-Agent），extract_mode：text（默认；text/plain 与 text/markdown 原样返回，其余 HTML 页面做正文抽取，抽取失败回退整页纯文本剥离）、html（原始）、markdown（转换）。仅接受公开地址（SSRF 防护 + 解析地址固定）；重定向手动逐跳跟随（301/302/303/307/308，最多 5 跳，每跳全量重校验并重新 pinning，整链 120 秒总时限）；单响应上限 50 MB，正文抽取另有 8 MB 输入门，超大页面按 `max_chars` 截断；跟随重定向且落到不同地址时输出 `final_url`。 | 否 | 否 |

#### 实用工具类（3 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `Archive` | 创建、解压、列出或追加归档。格式：zip（deflate/zstd/bzip2/none + AES-256）、7z（LZMA2 创建 + AES-256；解压/列表；不支持追加）、tar、tar.gz/tgz、tar.zst、tar.xz、tar.bz2，以及单文件 gz/xz/bz2/zst 流。解压支持 include 过滤与 overwrite=false；列表支持 list_limit；创建支持 exclude 与大小预算；操作超时 600s。7z 头加密为尽力而为（小档案可能保留明文头）。不支持 RAR/ISO/CAB/分卷与 tar 系加密。 | 是 | 是 |
| `Diff` | 比较文本、文件或目录差异。输出格式：`unified`（标准 `@@` 块，默认）、`inline_unified`（紧凑行内）、`side_by_side`、`summary`、`inline`。支持 `git_diff_file`、`ignore_blank_lines` 和可配置 `context_lines`。文件/目录模式限制在工作目录内。 | 否 | 是（文件/目录模式） |
| `NoteStorage` | AI 短期内存便签本，支持 export/import。便签 30 分钟无操作后自动清空。 | 否 | 否 |

#### 网络与交互工具类（2 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `WebSearch` | 搜索网页（浏览器 User-Agent）：后端可配置——默认 DuckDuckGo，或 Moonshot 兼容远端 API（`POST {"text_query": …}` + Bearer；任何失败自动回退 DuckDuckGo，输出 `note` 说明兜底、`provider` 标明实际服务方）。region/language 过滤仅对 DuckDuckGo 后端生效。返回 JSON 结果（title/URL/snippet，可选 date/site_name）；snippet 为短摘要而非全文，需要全文时用 WebFetch 抓取少数关键 URL。错误分类为四个前缀：`Search timed out:`、`Search failed (network):`、`Search failed (authentication):`、`Search failed:`。 | 否 | 否 |
| `AskUser` | 向用户提问或请求确认，支持 options/timeout_sec/default_value。依赖客户端 MCP elicitation 能力：未声明 `elicitation.form` 的客户端立即失败。默认禁用。 | 否 | 否 |

#### 任务管理类（1 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `Task` | 统一任务管理，通过 operation 参数支持 CRUD 操作（create/list/get/update/delete） | 否 | 否 |

#### 办公文档与监控类（3 个工具）
| 工具名 | 描述 | 危险操作 | 工作目录限制 |
|--------|------|----------|-------------|
| `Office` | 创建、读取和编辑 Office 文档（DOCX/PPTX/XLSX/PDF/IPYNB），共 22 个 operation：read、create、create_from_template、replace_text、insert、replace、delete、format、insert_table、insert_image、delete_slide、set_cell、pdf_delete_page、pdf_insert_image、pdf_insert_text、pdf_replace_text、pdf_merge、merge_documents、set_properties、add_slide、move_slide、set_notes。DOCX 支持结构化内容块、深度格式化、文档级元素与合并；PPTX 支持元素级建页、包级页面编辑（增页/重排/备注/删除）与保真的 XML 级文本替换（图片/图表/备注不丢失）；`read_mode=outline` 输出结构索引（段落/表格/形状），可直接用于编辑选择器。读取路径不受工作目录限制（同 Read）；创建/编辑路径受限；创建拒绝覆盖既有文件；XLSX 编辑为重建式（不保留公式与格式，含公式时拒绝）。默认禁用，归属 coding/data_analysis/system_admin/full_power 预设。 | 是 | 读取否 / 创建·编辑是 |
| `NotebookEdit` | 读取、写入和编辑 Jupyter .ipynb 笔记本文件。写操作受工作目录沙箱限制。 | 是 | 是 |
| `Monitor` | 监控通过 async=true 启动的长时间运行 Bash 命令。操作：stream、wait、signal。Windows 上 signal（terminate、kill、interrupt）强制终止整个进程树（taskkill /T /F）；信号名非法或未记录进程 ID 时返回错误。 | 否 | 否 |

### Web 工具内部结构（WebFetch / WebSearch）

两个 Web 工具的架构要点（与工具描述、安全指南保持同一口径）：

- **重定向循环与纯函数缝（WebFetch）**：不启用 reqwest 的自动重定向（`redirect::Policy::none()`），而是手动逐跳循环——每次迭代先对该跳目标做完整 `validate_url`（scheme 白名单 + localhost/私有 IP + DNS 全量解析），再用该跳解析出的地址新建 client 并逐一 `resolve()` 固定（pinning），然后才发出请求；跳数上限 5，整链 120 秒总时限。跳转决策抽为纯函数 `plan_hop`（`HopDecision`：Follow / TooMany / StopFinal / BadLocation），可离线做全矩阵单测；跳转响应体不读取、不缓冲。最终响应继续走既有「状态码 → Content-Type → 50 MB 双门 → 编码 → 抽取 → `max_chars`」管线；重定向落到不同地址时输出 `final_url`。
- **正文抽取管线（WebFetch，text 模式）**：仅当「text 模式 + 非 passthrough（非 text/plain、text/markdown）+ 内容类型为 HTML + 正文 ≤ 8 MB」时尝试 `dom_smoothie`（Readability 移植）抽取正文；抽取成功返回正文文本，失败（空页 / JS 壳页 / 解析错误）回退既有的整页 `strip_html_tags`；仅「尝试过且失败、结果仍为空」时给出「可能需要 JavaScript」提示。`html` / `markdown` 模式、passthrough 与非 HTML 类型的路径不变。
- **后端抽象与回退链（WebSearch）**：`SearchProvider`（DuckDuckGo / Moonshot）+ 纯函数 `resolve_backend` 从配置解析后端；Moonshot 路径 `POST {"text_query": …}` + `Authorization: Bearer`，响应体流式累计、超过 1 MiB 即断，非 200 或畸形 JSON 一律视为失败；失败时记一条 warn（仅后端名 + 错误分类 + HTTP 状态码，不含响应体/请求头/密钥）并回退 DuckDuckGo，输出以 `provider` 标明实际服务方、`note` 说明结果来自兜底；两端都失败时返回 DuckDuckGo 的分类错误（既有四前缀契约不变）。密钥不落盘、不进日志、不回显，仅可经 CLI / 环境变量 / `config.json` 配置。

### 资源 (Resources)

服务器将工作目录暴露为 MCP 资源（`file:///`）。客户端可以：
- **列出资源**：获取工作目录条目，包含 `uri`、`name` 和 `description`
- **读取资源**：通过 `file:///{相对路径}` 获取目录列表或文件内容

资源内容以 `TextResourceContents` 形式返回，MIME 类型为 `text/plain`。

### 提示词 (Prompts)

3 个内置提示词可供客户端使用：

| 提示词 | 描述 |
|--------|-------------|
| `system_diagnosis` | 分析系统信息并识别问题的指南 |
| `file_analysis` | 分析代码文件和目录结构的指南 |
| `security_checklist` | 执行危险操作前的检查清单 |

提示词通过 `prompts/get` 获取，返回一系列 `User` 角色的 `PromptMessage`。

### 服务器状态 (ServerState)

跨所有组件的共享状态，使用 `Arc` 实现线程安全共享。所有字段均为私有或 `pub(crate)`；通过封装方法进行访问。

**组件：**
- **工具注册表**: `DashMap<String, ToolStatus>`（并发 HashMap），映射工具名到元数据
- **统计信息**: 调用次数、历史记录、最近调用（受 `tokio::sync::RwLock` 保护）
- **并发控制**: `tokio::sync::Semaphore` 限制并发调用，外加 `AtomicUsize` 原子计数器记录 `current_calls` 和 `max_concurrency`
- **待确认命令**: `DashMap<String, PendingCommand>` 存储待确认命令
- **便签与任务**: `DashMap` 集合，支持超时自动清理
- **配置**: `tokio::sync::RwLock<AppConfig>`，并缓存 `webui_token`（`StdRwLock<Option<Arc<str>>>`）和 `system_prompt` 以支持快速同步读取
- **允许主机缓存**: `tokio::sync::RwLock<Option<Vec<String>>>`，避免重复枚举网络接口

### 安全层

多层安全系统：

1. **路径验证**: 规范化和工作目录检查
2. **危险命令检测**: 20 种可配置的危险命令模式
3. **脚本执行启发检测**: 解释器/脚本文件包装的启发式检测
4. **两步确认**: 危险操作需要用户确认
5. **审计日志**: 所有命令执行都被记录
6. **Bearer Token 认证**: mutating WebUI 端点可选 `Authorization: Bearer <token>`
7. **CORS 限制**: 来源限制为 `localhost`、`127.0.0.1` 和 `::1`
8. **Python 沙箱**: 文件系统函数拦截，配合 `os.path.realpath` 前缀校验
9. **HTTP SSRF 防护**: 私有 IP 拦截、固定 IP 的 DNS 重绑定防护、重定向逐跳跟随并逐跳重校验（≤5 跳）
10. **归档防护**: 解压路径归一化与符号链接逃逸校验，ZIP 炸弹防护（总量 1 GB / 单条目 100 MB / 条目数 10,000 / 压缩比 100×）
11. **Office 防护**: 读取路径不受限、创建/编辑路径受限；创建拒绝覆盖；解压内容上限 500 MB

## 数据流

### 工具执行流程

```
1. 客户端发送工具调用请求（通过 MCP 协议）
2. MCP 处理器接收并解析请求
3. 在 ServerState 中检查工具是否启用
4. 从信号量获取并发许可
5. 路由到工具实现
6. 执行安全检查（路径/命令验证）
7. 在超时保护下执行工具逻辑
8. 记录统计信息并更新状态
9. 释放并发许可
10. 向客户端返回结果
11. 触发 WebUI 的 SSE 更新
```

### WebUI 更新流程

```
1. 工具执行更新 ServerState
2. 状态变更触发 SSE 广播
3. 连接的 WebUI 客户端接收更新
4. UI 组件自动刷新
```

### 命令执行安全流程

```
命令输入
    ↓
工作目录验证
    ↓
危险命令检查（黑名单：20 种模式）
    ↓
脚本执行启发检测（解释器/脚本文件包装）
    ↓
两步确认（如需要）
    ↓
在审计日志 + 超时保护下执行
    ↓
输出按 max_output_chars 逐流截断（默认 50000 字符）
    ↓
超限时全量快照落系统临时目录（附清理提醒）
```

## 配置系统

**配置源**（按优先级排序）：
1. **CLI 参数** — 显式传入的 flags 始终具有最高优先级
2. **`config.json`**（可执行文件目录下）— 若存在则加载，但仅当文件中显式存在某字段时才覆盖低优先级来源
3. **环境变量** — 当 CLI 和 config.json 均未提供该字段时使用
4. **默认值** — 最低优先级

**持久化：**
生效配置按上述优先级合并后写入 `config.json`。通过 WebUI 进行的运行时更改（工具启用/禁用、预设应用）会立即持久化。`webui_token`、`system_prompt` 和 `moonshot_api_key` 字段永远不会序列化到磁盘（带有 `#[serde(skip_serializing)]` 标记，并在写入前被显式移除）。

**主要配置选项：**

| 选项 | CLI 参数 | 环境变量 | 默认值 |
|------|----------|----------|--------|
| WebUI 主机 | `--webui-host` | `MCP_WEBUI_HOST` | `127.0.0.1` |
| WebUI 端口 | `--webui-port` | `MCP_WEBUI_PORT` | `2233` |
| MCP 主机 | `--mcp-host` | `MCP_HOST` | `127.0.0.1` |
| MCP 端口 | `--mcp-port` | `MCP_PORT` | `3344` |
| 最大并发 | `--max-concurrency` | `MCP_MAX_CONCURRENCY` | `10` |
| 工作目录 | `--working-dir` | `MCP_WORKING_DIR` | `.` |
| 日志级别 | `--log-level` | `MCP_LOG_LEVEL` | `info` |
| 禁用工具 | `--disable-tools` | `MCP_DISABLE_TOOLS` | 见下方 |
| 危险命令 | `--allow-dangerous-commands` | `MCP_ALLOW_DANGEROUS_COMMANDS` | （无） |
| 系统提示词 | `--system-prompt` | `MCP_SYSTEM_PROMPT` | （无） |
| WebUI Token | `--webui-token` | `MCP_WEBUI_TOKEN` | （无） |
| 自定义 Shell | `--custom-shell-enabled` | `MCP_CUSTOM_SHELL_ENABLED` | false |
| Web 搜索后端 | `--web-search-provider` | `MCP_WEB_SEARCH_PROVIDER` | `duckduckgo` |
| Moonshot 搜索端点 | `--moonshot-search-url` | `MCP_MOONSHOT_SEARCH_URL` | （无） |
| Moonshot API Key | `--moonshot-api-key` | `MCP_MOONSHOT_API_KEY` | （无；不落盘） |

**工具预设：**
服务器默认以 `minimal` 预设启动（启用 8 个工具，`ExecutePython` 处于沙箱模式）。可用预设：
- `minimal`：8 个工具，`ExecutePython` 无文件系统访问
- `coding`：19 个工具，`ExecutePython` 可文件系统访问
- `data_analysis`：15 个工具，`ExecutePython` 可文件系统访问
- `system_admin`：18 个工具，`ExecutePython` 可文件系统访问
- `research`：10 个工具，`ExecutePython` 无文件系统访问
- `full_power`：21 个工具，`ExecutePython` 可文件系统访问

`Office` 与 `AskUser` 在 `--disable-tools` 默认禁用列表中；`Office` 仅由 coding/data_analysis/system_admin/full_power 显式启用，`AskUser` 由 coding/system_admin/research/full_power 显式启用。使用 `--preset <name>` 设置启动预设，或 `--preset none` 跳过自动应用。

## 技术栈

- **运行时**: Tokio（异步运行时）
- **Web 框架**: Axum
- **MCP 协议**: rmcp crate
- **序列化**: serde + serde_json
- **日志**: tracing + tracing-subscriber
- **CLI 解析**: clap
- **并发**: tokio::sync (Semaphore, RwLock)
- **集合**: dashmap（并发 HashMap）
- **办公文档**: docx-rs v0.4（DOCX 读写）、ppt-rs v0.2（PPTX）、lopdf v0.39（PDF 编辑/文本提取）、calamine v0.34（XLS/XLSX 读取）、rust_xlsxwriter v0.94（XLSX 写入）。Office 面统一收拢在 `office/{mod,read,create,edit,edit_docx,edit_pptx,edit_pdf,docx_content,pptx_content,pptx_package}.rs`（原 `read_office.rs` 已迁入 `office/read.rs`，`edit/{docx,pptx,pdf}.rs` 已迁出至 `office/`；`edit/` 仅保留 `{mod,text}.rs`；`docx_content.rs`/`pptx_content.rs` 承载结构化内容/元素模型，`pptx_package.rs` 承载增量式 PPTX 包编辑）；`office_converter.rs`/`office_utils.rs` 为兼容 re-export，实际实现拆分在 `office_format.rs`、`office_extract.rs`（纯 Rust）、`office_render.rs`（外部工具）与 `office_stats.rs`。
- **PDF 渲染**: pdfium-render v0.9.4（PDF 页面转图片渲染；PDFium 库预置于 assets/，构建时若缺失自动下载）。支持 ARM64（Apple Silicon / ARM64 Linux），下载文件经过 SHA256 校验，并内置原生 Rust `.tgz` 解压回退机制。
- **文档转换**: LibreOffice（启动时检测，用于旧版 .doc/.ppt 和 PPTX 幻灯片渲染——PPTX 现在在 LibreOffice 不可用时具有纯 Rust 原生回退方案）
- **系统指标**: sysinfo（CPU、内存、进程监控）
- **Git 引擎**: git2 v0.21（vendored libgit2 1.9.7；Windows 上 `https` 传输走系统 WinHTTP，不链接 OpenSSL）——`Git` 工具的内置引擎，无需安装系统 git；读操作可选用系统 git CLI（`engine=system`），写与网络操作一律走内置引擎。
- **第三方许可**: 见仓库根 `THIRD_PARTY_NOTICES.md`（含 MIT 许可证全文与 Kimi Code 0.41.0 来源归属）

---

For English version, see [architecture.md](architecture.md)
