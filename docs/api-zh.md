# API 文档

## 认证

当服务器以 `--webui-token`（或 `MCP_WEBUI_TOKEN`）启动时，**大多数**端点需要 `Authorization` 请求头。Bearer 前缀大小写不敏感：

```
Authorization: Bearer <token>
```

以下端点**无需认证**即可访问：
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

其余端点——包括大多数 `GET` 端点和所有 mutating 端点——均需要有效 Token。若未配置 `--webui-token`，所有端点均开放。

## REST API 端点

基础 URL: `http://127.0.0.1:2233`

> **版本化**: 推荐的 API 前缀为 `/api/v1/`。旧的 `/api/` 前缀保留为兼容层，路由到相同的处理器。

### 工具管理

#### GET /api/tools
获取所有工具及其当前状态。

**响应：**
```json
{
  "tools": [
    {
      "name": "Read",
      "description": "读取文本文件或图片（自动识别格式）。mode：auto（默认）/text/media。text 模式：start_line 为 1-based（默认 1；负值从文件末尾倒数，如 -100，绝对值上限 500），end_line 含端（默认 500），line_numbers 默认 true，highlight_line 高亮某一显示行，offset_chars 可替代 start_line，column_offset 续读截断提示所标记的行；max_chars 默认 15000、上限 500000；用 start_line/end_line 分页读取大文件；output_format=\"json\" 恢复旧版 JSON 结构。media 模式：返回 Base64 图片供视觉模型使用（BMP/TIFF/ICO 可解码时自动转 PNG；SVG/AVIF/HEIC 返回转换指引而非图片块；单图超过 8 MB 拒绝并给出指引）。可用 paths 批量读取。不受工作目录限制。",
      "enabled": true,
      "call_count": 42,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "Bash",
      "description": "执行 Shell 命令（Windows 上 cmd/powershell/pwsh；Unix 上 sh/bash/zsh）。默认禁用（coding/system_admin/full_power 预设启用）。优先使用专用工具：cat/head/tail → Read、sed → Edit、echo > file → Write、find → Glob、grep → Grep。同步命令受 timeout 约束（默认 30，上限 300）；一旦超时，进程不会被杀，而是转换为由 Monitor 跟踪的后台命令。async_mode 下 timeout 是看门狗：到点杀进程树，但超时前已产生的输出保留，终态显示 \"timed out (killed by the timeout watchdog)\"；disable_timeout=true 不施加进程超时（仅 async_mode）且免于空闲清理；description 为后台任务标签，Monitor 响应中回显。非法 shell 名会被显式拒绝（错误中列出本平台合法取值）。max_output_chars（默认 50000）限制输出。支持 stdin、env 变量、自定义 shell 路径与 working_dir/cwd。",
      "enabled": false,
      "call_count": 5,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Archive",
      "description": "创建、解压、列出或追加归档。格式：zip（deflate/zstd/bzip2/none 压缩 + AES-256 创建/解压）、7z（LZMA2 创建 + AES-256；extract/list；不支持 append）、tar、tar.gz/tgz、tar.zst、tar.xz、tar.bz2，以及单文件 gz/xz/bz2/zst 流（append 适用于 zip 与 tar 家族；单文件流与 7z 不支持）。extract 支持 include 筛选与 overwrite=false；list 支持 list_limit；create 支持 exclude 与大小预算；操作超时 600s（timeout_secs，0 = 不限）。7z 头加密为尽力而为：小档案可能保留明文头（无密码可读条目名/大小；内容仍为 AES-256 加密）。不支持：RAR、ISO、CAB、分卷归档、tar 系加密。限制在工作目录内。",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Office",
      "description": "创建、读取和编辑办公文档（DOCX/PPTX/XLSX/PDF/IPYNB）。operation=read 提取文本/图片/结构（read_mode（按族作用域）：text|outline|images|with_images|comments|info|layouts|paragraph|search；outline = DOCX 段落/表格索引或 PPTX 逐页形状/备注索引；comments = DOCX 批注（作者/日期/锚定段落）；info = 文档属性与统计（docx/pptx/xlsx/ipynb）或 PDF 元数据；layouts = PPTX 母版/布局清单；paragraph = 按 paragraph_index 读单个 DOCX 段落（含样式/标题信息）；search = 按 find_text + match_case/whole_word 查找，docx 报 paragraph_index、pptx 报 slide_index+shape_index 与 position/context；sheet_name、image_dpi、image_format、password（加密 PDF）、page_index（只读 PDF 单页文本））；operation=create 新建文档（markdown/blocks/paragraphs/sheets/csv/slides/cells；slides 含 title/content/layout/elements/notes）——目标已存在则失败；operation=create_from_template 用 markdown/blocks 填充模板 DOCX；operation=insert/replace/delete/format/insert_table/insert_image 编辑 DOCX/PPTX 内容，set_cell 编辑 DOCX/XLSX 单元格值（blocks、format_options、table_options、image_options 含插入时 rotation/crop/grayscale 变换、end_text、shape_index；replace 仍需 find_text 定位文本（shape_index 只把搜索收窄到该形状）；insert 配 location=\"placeholder\" 填充 element_type 指定的 p:ph 占位符）；operation=replace_text 重写文本（docx/pptx/xlsx）；operation=add_slide/move_slide/set_notes/delete_slide 管理 PPTX 页面结构（add_slide 接受 title/content（与 create 的页内容同义）以及 layout/elements/source_slide_index/notes；delete 删除 shape_index 或 element_type+table_index 指定的形状，绝不删整页；set_notes 整体替换该页备注；chart_data 经 operation=set_chart_data 配 slide_index+shape_index 替换既有图表数据；要求图表类型与系列数/点数一致，pie/doughnut/bubble 仅接受单系列；每个系列名替换该系列的标题/图例文本与工作簿表头，可选 color 写系列填充）；operation=set_properties 写 DOCX/PPTX 文档属性或 PDF Info（PDF：title/author/subject/keywords/creator/producer/creation_date/modification_date）；operation=merge_documents 合并 DOCX（merge_paths、page_breaks），pdf_merge 保留 path 自身页并把 merge_paths 依序追加其后；operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages 编辑 PDF（password 解密加密输入，输出不加密；rotation、page_indices、output_path/output_dir、pdf_move_page 的 to_index 配 page_index 或 page_indices、pdf_insert_text 的 position_x/position_y/font_size/color/font_file）。所有 create/edit 路径限制在工作目录内；read 路径不受限（与 Read 相同）。参数按 operation 作用域：传给不消费该参数的 operation 会显式报错。ipynb 单元格级编辑请用 NotebookEdit。",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Diff",
      "description": "比较文本、文件或目录差异。输出格式：unified（标准 @@ 块，默认）、inline_unified（紧凑行内）、side_by_side、summary、inline（词级）。支持 git_diff_file、ignore_blank_lines 和可配置 context_lines。与 HEAD 比较。",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "NoteStorage",
      "description": "AI 助手的短期记忆便签本：创建、列出、读取、更新、删除、搜索与追加便签；支持导出/导入 JSON（导入仅还原 title/content/tags/category：导出的 id 与时间戳不保留，每个导入便签获得新 id 与当前时间戳）。便签仅存于内存，空闲 30 分钟后自动过期。",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    }
  ]
}
```

**字段说明：**
- `name`: 工具标识符
- `description`: 人类可读的描述
- `enabled`: 工具当前是否启用
- `call_count`: 总调用次数
- `is_calling`: 工具是否正在被调用
- `is_busy`: 是否达到并发限制
- `is_dangerous`: 是否为危险操作工具
#### GET /api/tool/{name}/stats
获取特定工具的详细统计信息。
**响应：**
```json
{
  "name": "Read",
  "total_calls": 42,
  "recent_calls_15min": 5,
  "stats_history": [0, 1, 2, 3, 2, 1, 0, 0, 0, 0],
  "recent_call_times": ["2024-03-15 12:00:00", "2024-03-15 11:55:00"],
  "avg_duration_ms": 125.5,
  "error_rate": 0.0
}
```

**字段说明：**
- `name`: 工具名称
- `total_calls`: 启动以来的总调用次数
- `recent_calls_15min`: 最近15分钟的调用次数
- `stats_history`: 每5分钟间隔的调用次数数组（最近2小时）
- `recent_call_times`: 最近调用的时间戳
- `avg_duration_ms`: 平均调用耗时（毫秒）
- `error_rate`: 错误率（百分比）
#### GET /api/tool/{name}/detail
获取工具的详细信息。
**响应：**
```json
{
  "name": "Read",
  "description": "Read text file content with line range support",
  "usage": "Usage: Provide a 'path' parameter with optional 'start_line' and 'end_line'...",
  "enabled": true,
  "is_dangerous": false
}
```

#### POST /api/tool/{name}/enable
启用或禁用工具：
**请求：**
```json
{
  "enabled": false
}
```

**响应：**
```json
{
  "success": true,
  "tool": "Read",
  "enabled": false
}
```

**持久化：** 更改会立即写入 `config.json`。若持久化失败，端点返回 `500 Internal Server Error`。

#### POST /api/tools/batch-enable
批量启用或禁用多个工具：
**请求：**
```json
{
  "tools": ["Read", "Write", "Bash"],
  "enabled": true
}
```

**响应：**
```json
{
  "success": true,
  "enabled": true,
  "changed": ["Read", "Write", "Bash"],
  "failed": []
}
```

**持久化：** 处理完成后更新 `config.disable_tools` 并保存到 `config.json`。若持久化失败，端点返回 `500 Internal Server Error`。

### 工具预设

#### GET /api/tool-presets
获取所有可用的工具预设：
**响应：**
```json
[
  {
    "name": "minimal",
    "description": "Minimal safe mode: read-only, computation, and sandboxed Python tools only",
    "tool_count": 7
  },
  {
    "name": "coding",
    "description": "Coding & development: full file operations, git, commands, Python with FS access, Archive, Office, NotebookEdit",
    "tool_count": 18
  },
  {
    "name": "data_analysis",
    "description": "Data analysis: Python with FS access, web tools, file reading/writing, Diff, Archive, Office, NotebookEdit",
    "tool_count": 14
  },
  {
    "name": "system_admin",
    "description": "System administration: system info, processes, commands, Python with FS access, file operations, Archive, Office, Monitor",
    "tool_count": 17
  },
  {
    "name": "research",
    "description": "Research & documentation: web search, content fetching, file reading, notes, task tracking, user elicitation, NotebookEdit",
    "tool_count": 9
  },
  {
    "name": "full_power",
    "description": "Full power: all 20 tools enabled",
    "tool_count": 20
  }
]
```

#### GET /api/tool-presets/current
获取当前激活的预设名称：
**响应：**
```json
{
  "success": true,
  "preset": "coding"
}
```

#### POST /api/tool-presets/apply/{name}
应用工具预设。此操作会原子性地根据预设配置启用/禁用工具：
**响应：**
```json
{
  "success": true,
  "preset": "coding"
}
```

**持久化：** 预设名称和生成的 `disable_tools` 列表会保存到 `config.json`。若持久化失败，端点返回 `500 Internal Server Error`。

**可用预设：**
- `minimal`: 安全只读工具 + 沙箱 Python（7 个，`ExecutePython` 无文件系统访问）
- `coding`: 开发相关工具，包含文件编辑、任务管理和命令执行（18 个，`ExecutePython` 可文件系统访问）
- `data_analysis`: 数据分析工具，包含 Python、差异比较、归档和网络工具（14 个，`ExecutePython` 可文件系统访问）
- `system_admin`: 系统管理工具，包含系统信息、进程、命令和文件操作（17 个，`ExecutePython` 可文件系统访问）
- `research`: 研究与文档处理工具，包含网页搜索、网页抓取和文件读取（9 个，`ExecutePython` 无文件系统访问）
- `full_power`: 启用全部 20 个工具（`ExecutePython` 可文件系统访问）

### 服务器状态
#### GET /api/v1/status
`/api/v1/tools` 的别名。返回所有工具的状态：

> **已废弃**: 请改用 `GET /api/v1/tools`。此端点保留以维持向后兼容。
#### GET /api/server-status
获取服务器运行时状态：
**响应：**
```json
{
  "current_calls": 2,
  "max_concurrency": 10,
  "mcp_running": true
}
```

**字段说明：**
- `current_calls`: 当前正在执行的工具调用数
- `max_concurrency`: 允许的最大并发调用数
- `mcp_running`: MCP 服务是否正在运行

### 配置管理

#### GET /api/config
获取当前服务器配置：
**响应：**
```json
{
  "webui_host": "127.0.0.1",
  "webui_port": 2233,
  "mcp_host": "127.0.0.1",
  "mcp_port": 3344,
  "max_concurrency": 10,
  "working_dir": ".",
  "log_level": "info"
}
```

#### PUT /api/config
更新配置（有限选项）：
**请求：**
```json
{
  "max_concurrency": 20
}
```

**响应：**
```json
{
  "success": true,
  "message": "Configuration updated.",
  "changes": ["max_concurrency: 20"],
  "restart_required": false
}
```

**可更新字段：**
- `webui_host`
- `webui_port`
- `mcp_host`
- `mcp_port`
- `max_concurrency`（范围：1-1000）
- `working_dir`
- `log_level` (`"trace"`、`"debug"`、`"info"`、`"warn"`、`"error"`)
- `system_prompt`

**注意：** 修改 `mcp_host`、`mcp_port`、`webui_host`、`webui_port`、`log_level` 或 `working_dir` 后需要重启服务器才能完全生效。当涉及这些字段时，响应将包含 `restart_required: true`。

**持久化：** 此端点更新 `AppConfig` 并立即将更改写入可执行文件目录下的 `config.json`。下次启动时，服务器若检测到该文件将直接加载。

### 系统指标

#### GET /api/system-metrics
获取实时系统资源使用情况：
**响应：**
```json
{
  "cpu_percent": 12.5,
  "memory_total": 17179869184,
  "memory_used": 8589934592,
  "memory_percent": 50.0,
  "cpu_cores": 8,
  "uptime_seconds": 3600,
  "load_average": [0.5, 0.3, 0.2],
  "process_count": 245
}
```

**字段说明：**
- `cpu_percent`: 全局 CPU 使用率百分比（0-100）
- `memory_total`: 总物理内存（字节）
- `memory_used`: 已使用物理内存（字节）
- `memory_percent`: 内存使用率百分比（0-100）
- `cpu_cores`: 逻辑 CPU 核心数
- `uptime_seconds`: 系统运行时间（秒）
- `load_average`: 1分钟、5分钟、15分钟平均负载（Windows 上可能为零）
- `process_count`: 运行中的进程总数

### MCP 服务控制

#### POST /api/mcp/start
启动 MCP 服务：
**响应：**
```json
{
  "success": true,
  "message": "MCP service status set to running. Note: full restart requires process manager."
}
```

#### POST /api/mcp/stop
停止 MCP 服务：
**响应：**
```json
{
  "success": true,
  "message": "MCP service status set to stopped. Note: full shutdown requires process manager."
}
```

#### POST /api/mcp/restart
返回错误；不支持进程内 MCP 重启。请使用外部进程管理器重启服务器。

**响应：**
```json
{
  "success": false,
  "error": "In-process MCP restart is not supported. Please restart the server process using your process manager."
}
```

### Python 文件系统访问切换

#### GET /api/python-fs-access
获取 `ExecutePython` 工具的当前文件系统访问状态：
**响应：**
```json
{
  "success": true,
  "enabled": false
}
```

#### POST /api/python-fs-access
启用或禁：`ExecutePython` 工具的文件系统访问：
**请求：**
```json
{
  "enabled": true
}
```

**响应：**
```json
{
  "success": true,
  "enabled": true
}
```

**注意：** 当文件系统访问被禁用（默认）时，`ExecutePython` 以沙箱模式运行，`builtins.open`、`_io.FileIO` 以及 `os`/`nt`/`posix` 模块被阻止。启用后，Python 代码可以访问配置的工作目录内的文件。
### 搜索

#### GET /api/search?q={query}
按名称或描述搜索工具：
**响应：**
```json
["Read","Grep","Glob"]
```

### 版本信息

#### GET /api/version
获取服务器版本及元数据：
**响应：**
```json
{
  "name": "rust-mcp-server",
  "version": "0.6.0",
  "description": "A high-performance MCP server with WebUI control panel"
}
```

### 实时更新 (SSE)

#### GET /api/v1/events
服务器推送事件端点，用于实时更新：
**事件类型：**

##### ToolCallCount
工具调用次数变化时触发：
```json
{
  "type": "ToolCallCount",
  "tool": "Read",
  "count": 42,
  "isCalling": false,
  "isBusy": false
}
```

##### ToolEnabled
工具启用/禁用时触发：
```json
{
  "type": "ToolEnabled",
  "tool": "Read",
  "enabled": true
}
```

##### McpServiceStatus
MCP 服务状态变化时触发：
```json
{
  "type": "McpServiceStatus",
  "running": true
}
```

##### ConcurrentCalls
并发调用数变化时触发：
```json
{
  "type": "ConcurrentCalls",
  "current": 2,
  "max": 10
}
```

##### Log
由 `rust_mcp_server` crate 生成的每条 `INFO` 及以上级别的日志记录触发一次（供 WebUI 终端面板显示）；空白消息的记录会被跳过：
```json
{
  "type": "Log",
  "level": "info",
  "message": "Tool 'Read' call started"
}
```

`level` 为日志级别（`info`、`warn` 或 `error`）；`message` 按字符截断至 512。

## MCP 协议

MCP 服务通过 streamable HTTP（stateless + JSON 响应，无 `Mcp-Session-Id`）使用 JSON-RPC 2.0。服务器不声明 `tools.listChanged` 能力，也不推送 `notifications/tools/list_changed`；客户端应按需重新列出工具。
基础 URL: `http://127.0.0.1:3344/mcp`

### 初始化

请求：

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "initialize",
  "params": {
    "protocolVersion": "2024-11-05",
    "capabilities": {},
    "clientInfo": {
      "name": "example-client",
      "version": "1.0.0"
    }
  }
}
```

### 列出工具

请求：

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "tools/list"
}
```

响应：

```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "tools": [
      {
        "name": "Read",
        "description": "读取文本文件或图片（自动识别格式）。mode：auto（默认）/text/media。text 模式：start_line 为 1-based（默认 1；负值从文件末尾倒数，如 -100，绝对值上限 500），end_line 含端（默认 500），line_numbers 默认 true，highlight_line 高亮某一显示行，offset_chars 可替代 start_line，column_offset 续读截断提示所标记的行；max_chars 默认 15000、上限 500000；用 start_line/end_line 分页读取大文件；output_format=\"json\" 恢复旧版 JSON 结构。media 模式：返回 Base64 图片供视觉模型使用（BMP/TIFF/ICO 可解码时自动转 PNG；SVG/AVIF/HEIC 返回转换指引而非图片块；单图超过 8 MB 拒绝并给出指引）。可用 paths 批量读取。不受工作目录限制。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "path": {"type": "string", "description": "文件路径（auto 模式）"},
            "mode": {"type": "string", "enum": ["auto", "text", "media"], "description": "读取模式（默认 auto）：auto 自动检测文本/图片；text 纯文本；media 返回图片块（BMP/TIFF/ICO 可解码时自动转 PNG；SVG/AVIF/HEIC 返回指引；单图 >8 MB 拒绝）"},
            "start_line": {"type": "integer", "description": "起始行，1-based（1 = 第一行，默认：1）；负值从文件末尾倒数（绝对值上限 500），不能与 end_line/offset_chars 组合；0 非法"},
            "end_line": {"type": "integer", "description": "结束行，1-based 且含端（默认：500），必须 >= start_line"},
            "offset_chars": {"type": "integer", "description": "字符偏移量，作为 start_line 的替代"},
            "max_chars": {"type": "integer", "description": "最大返回字符数（默认：15000，上限 500000）"},
            "column_offset": {"type": "integer", "description": "首个显示行内的 0-based 字符偏移（仅向前读取）；用于续读截断提示标记为被切断的行；不能与负 start_line 或 offset_chars 组合"},
            "line_numbers": {"type": "boolean", "description": "每行前添加 1-based 行号（默认：true）"},
            "highlight_line": {"type": "integer", "description": "要高亮的行号（1-based，与显示行号一致）"},
            "output_format": {"type": "string", "description": "输出格式：\"text\"（默认，纯文本 + 页脚提示）或 \"json\"（旧版 JSON 结构，兼容回退）；media 模式不适用"},
            "paths": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "path": {"type": "string"},
                  "mode": {"type": "string", "description": "读取模式（同 ReadParams.mode）"},
                  "start_line": {"type": "integer", "description": "起始行，1-based（1 = 第一行，默认：1）；负值从文件末尾倒数（绝对值上限 500），不能与 end_line/offset_chars 组合；0 非法"},
                  "end_line": {"type": "integer", "description": "结束行，1-based 且含端（默认：500），必须 >= start_line"},
                  "offset_chars": {"type": "integer"},
                  "max_chars": {"type": "integer"},
                  "line_numbers": {"type": "boolean", "description": "每行前添加 1-based 行号（默认：true）"},
                  "highlight_line": {"type": "integer", "description": "要高亮的行号（1-based，与显示行号一致）"},
                  "output_format": {"type": "string", "description": "输出格式：\"text\"（默认，纯文本 + 页脚提示）或 \"json\"（旧版 JSON 结构，兼容回退）；media 模式不适用"}
                },
                "required": ["path"]
              }
            }
          }
        }
      },
      {
        "name": "Edit",
        "description": "在一个批次中编辑一个或多个文本文件。文本模式：string_replace（默认）、line_replace、insert、delete、patch。string_replace 的 old_string 直接取自 Read 输出视图（LF 行尾，即使原文件是 CRLF）；occurrence：1=第一次（默认）、2=第二次、0=全部。line_replace/insert/delete 使用 1-based 行号。限制在工作目录内；可创建新文件。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "operations": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "path": {"type": "string"},
                  "mode": {"type": "string", "enum": ["string_replace", "line_replace", "insert", "delete", "patch"]},
                  "old_string": {"type": "string"},
                  "new_string": {"type": "string"},
                  "occurrence": {"type": "integer"},
                  "start_line": {"type": "integer", "description": "起始行（1-based，含端）"},
                  "end_line": {"type": "integer", "description": "结束行（1-based，含端）"},
                  "patch": {"type": "string"}
                },
                "required": ["path"]
              }
            }
          },
          "required": ["operations"]
        }
      },
      {
        "name": "Office",
        "description": "创建、读取和编辑办公文档（DOCX/PPTX/XLSX/PDF/IPYNB）。operation=read 提取文本/图片/结构（read_mode（按族作用域）：text|outline|images|with_images|comments|info|layouts|paragraph|search；outline = DOCX 段落/表格索引或 PPTX 逐页形状/备注索引；comments = DOCX 批注（作者/日期/锚定段落）；info = 文档属性与统计（docx/pptx/xlsx/ipynb）或 PDF 元数据；layouts = PPTX 母版/布局清单；paragraph = 按 paragraph_index 读单个 DOCX 段落（含样式/标题信息）；search = 按 find_text + match_case/whole_word 查找，docx 报 paragraph_index、pptx 报 slide_index+shape_index 与 position/context；sheet_name、image_dpi、image_format、password（加密 PDF）、page_index（只读 PDF 单页文本））；operation=create 新建文档（markdown/blocks/paragraphs/sheets/csv/slides/cells；slides 含 title/content/layout/elements/notes）——目标已存在则失败；operation=create_from_template 用 markdown/blocks 填充模板 DOCX；operation=insert/replace/delete/format/insert_table/insert_image 编辑 DOCX/PPTX 内容，set_cell 编辑 DOCX/XLSX 单元格值（blocks、format_options、table_options、image_options 含插入时 rotation/crop/grayscale 变换、end_text、shape_index；replace 仍需 find_text 定位文本（shape_index 只把搜索收窄到该形状）；insert 配 location=\"placeholder\" 填充 element_type 指定的 p:ph 占位符）；operation=replace_text 重写文本（docx/pptx/xlsx）；operation=add_slide/move_slide/set_notes/delete_slide 管理 PPTX 页面结构（add_slide 接受 title/content（与 create 的页内容同义）以及 layout/elements/source_slide_index/notes；delete 删除 shape_index 或 element_type+table_index 指定的形状，绝不删整页；set_notes 整体替换该页备注；chart_data 经 operation=set_chart_data 配 slide_index+shape_index 替换既有图表数据；要求图表类型与系列数/点数一致，pie/doughnut/bubble 仅接受单系列；每个系列名替换该系列的标题/图例文本与工作簿表头，可选 color 写系列填充）；operation=set_properties 写 DOCX/PPTX 文档属性或 PDF Info（PDF：title/author/subject/keywords/creator/producer/creation_date/modification_date）；operation=merge_documents 合并 DOCX（merge_paths、page_breaks），pdf_merge 保留 path 自身页并把 merge_paths 依序追加其后；operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages 编辑 PDF（password 解密加密输入，输出不加密；rotation、page_indices、output_path/output_dir、pdf_move_page 的 to_index 配 page_index 或 page_indices、pdf_insert_text 的 position_x/position_y/font_size/color/font_file）。所有 create/edit 路径限制在工作目录内；read 路径不受限（与 Read 相同）。参数按 operation 作用域：传给不消费该参数的 operation 会显式报错。ipynb 单元格级编辑请用 NotebookEdit。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "operation": {"type": "string", "enum": ["read", "create", "create_from_template", "insert", "replace", "delete", "format", "insert_table", "insert_image", "add_slide", "move_slide", "set_notes", "set_chart_data", "delete_slide", "set_cell", "set_properties", "replace_text", "merge_documents", "pdf_delete_page", "pdf_insert_image", "pdf_insert_text", "pdf_replace_text", "pdf_merge", "pdf_rotate_page", "pdf_insert_page", "pdf_move_page", "pdf_extract_pages"], "description": "共 27 项 operation。"},
            "file_type": {"type": "string", "enum": ["docx", "pptx", "xlsx", "pdf", "ipynb"], "description": "文件类型；read 与 create/create_from_template 必填（docx 覆盖 .doc、pptx 覆盖 .ppt、xlsx 覆盖 .xls）"},
            "path": {"type": "string", "description": "目标文件路径。read 不受工作目录限制；create/edit 受限。"},
            "read_mode": {"type": "string", "enum": ["text", "outline", "images", "with_images", "comments", "info", "layouts", "paragraph", "search"], "description": "read 模式（按族）：docx = text|with_images|images|outline|comments|info|paragraph|search；pptx = text|images|outline|info|layouts|search；xlsx/ipynb = text|info；pdf = text|images|info；doc = text|with_images|images；ppt = text|images；xls = text。outline：结构清单（段落/表格/形状索引与备注）；comments：DOCX 批注（作者/日期/锚定段落）；info：文档属性与统计（docx/pptx/xlsx/ipynb）或 PDF 元数据（format=pdf_info）；layouts：PPTX 母版/布局/占位符清单；paragraph：按 paragraph_index 读单个 DOCX 段落（样式/标题信息）；search：按 find_text + match_case/whole_word 查找，docx 报 paragraph_index、pptx 报 slide_index+shape_index"},
            "sheet_name": {"type": "string", "description": "XLS/XLSX：指定工作表名称"},
            "image_dpi": {"type": "integer", "description": "PDF/PPTX 页面渲染 DPI（默认 150）"},
            "image_format": {"type": "string", "enum": ["png", "jpg"], "description": "PDF/PPTX 渲染图片格式（默认 png）"},
            "markdown": {"type": "string", "description": "创建 DOCX/PDF 的 Markdown 内容（也是 insert/replace/insert_table 的内容来源）；与 blocks 互斥"},
            "blocks": {"type": "array", "items": {"type": "object"}, "description": "DOCX 结构化内容块（paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code），用于 create/insert/replace；与 markdown 互斥"},
            "paragraphs": {"type": "array", "items": {"type": "string"}, "description": "DOCX：段落文本数组"},
            "sheets": {"type": "array", "items": {"type": "object"}, "description": "XLSX：工作表数据数组"},
            "csv": {"type": "string", "description": "XLSX：CSV 内容（构建工作表）"},
            "slides": {"type": "array", "items": {"type": "object"}, "description": "PPTX：幻灯片数组（每张：title/content/layout/elements/notes）"},
            "cells": {"type": "array", "items": {"type": "object"}, "description": "IPYNB：单元格数组"},
            "template_path": {"type": "string", "description": "create_from_template 的模板 DOCX 路径（限制在工作目录内）"},
            "old_string": {"type": "string", "description": "replace_text：要替换的文本（docx/pptx 文档级；xlsx 整表重建式）"},
            "new_string": {"type": "string", "description": "replace_text：替换文本"},
            "occurrence": {"type": "integer", "description": "replace_text：1=第一次（默认），0=全部；read_mode=search：0=全部，n=第 n 个匹配"},
            "find_text": {"type": "string", "description": "insert/replace/delete 的定位锚文本，或 read_mode=\"search\" 的查找词；read_mode=\"paragraph\" 不接受它（该模式只按 paragraph_index 定位，传入会显式报错）"},
            "location": {"type": "string", "description": "相对 find_text 的位置：before | after | replace | block_below | block_between（后两者为 DOCX replace/delete 的块语义；block_between 另需 end_text）。location=\"placeholder\"（PPTX insert）改为填充 element_type 选定的 p:ph 占位符"},
            "element_type": {"type": "string", "description": "delete（find_text 路径）：paragraph | table | image | heading | any；insert + location=\"placeholder\"（PPTX）：占位符类型名（title/body/ctrTitle/subTitle/obj…，可带 \"type=\" 前缀）、idx=<n> 或裸数字"},
            "format_type": {"type": "string", "description": "格式快捷式：bold | italic | heading1..6 | strikethrough（DOCX）；bold | italic | underline | strikethrough | hyperlink（PPTX）"},
            "format_options": {"type": "object", "description": "operation=format 的结构化格式（DOCX 目标 auto/text/paragraph/table/document；PPTX 目标 text/paragraph/background；target_ref 选 paragraph_index/table_index/char_range）"},
            "table_options": {"type": "object", "description": "operation=insert_table：DOCX 接受 style | header | header_fill | alternating_rows | alternating_fill | border | layout | width | column_widths | align | cell_padding | cell_margins | merge | vertical_align | cell_fill；PPTX 接受子集 header | header_fill | column_widths | align | vertical_align。显式给出 column_widths 时 PPTX 表格的 ext@cx = 各列宽之和"},
            "image_path": {"type": "string", "description": "insert_image 的图片路径（限制在工作目录内）"},
            "image_width": {"type": "number", "description": "insert_image 图片宽度（英寸；仅 DOCX 生效，PPTX 会显式报错并指向 placement）"},
            "slide_index": {"type": "integer", "description": "PPTX：幻灯片索引（0-based）；add_slide：插入位置（缺省追加）；move_slide：源页；set_notes/delete_slide/set_chart_data：目标页"},
            "shape_index": {"type": "integer", "description": "PPTX：按 p:spTree 下标寻址形状（与 read_mode=outline 同一顺序）：format/delete 直接寻址该形状；replace 仍需 find_text 定位文本，shape_index 只把搜索收窄到该形状（重写整形状文本用 replace_text）"},
            "page_index": {"type": "integer", "description": "PDF：页面索引（0-based）；read_mode=text 只读该页，并作为 pdf_rotate_page/pdf_insert_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_delete_page/pdf_move_page 的目标/插入位置"},
            "table_index": {"type": "integer", "description": "表格索引（0-based，set_cell/delete 用）"},
            "row_index": {"type": "integer", "description": "set_cell / format target=table（DOCX）：行索引（0-based；DOCX 按栅格列解析合并区域。set_cell 按原始单元格序寻址）"},
            "col_index": {"type": "integer", "description": "set_cell / format target=table（DOCX）：列索引（0-based，按栅格列计数）"},
            "cell_text": {"type": "string", "description": "set_cell：新单元格文本"},
            "merge_paths": {"type": "array", "items": {"type": "string"}, "description": "源文件路径：pdf_merge 为 PDF（保留 path 的页面顺序，追加在其页面之后）、merge_documents 为 DOCX（每项受限）"},
            "page_breaks": {"type": "boolean", "description": "merge_documents：每个追加的源文档前是否插分页（缺省 true）"},
            "end_text": {"type": "string", "description": "replace/delete 配 location=block_between：终止锚文本"},
            "properties": {"type": "object", "description": "set_properties：DOCX/PPTX 文档属性（title/author/subject/keywords/comments 写 core.xml，category 写 app.xml）；PDF 写 Info（title/author/subject/keywords/creator/producer/creation_date/modification_date）；create 亦读取 properties.author 作为 creator"},
            "image_options": {"type": "object", "description": "insert_image（DOCX）：尺寸/对齐覆盖（{height, width, align}）加**插入时**变换 {rotation（90 的倍数）、crop {x, y, width, height}（源图像像素）、grayscale}。源文件从不修改；PPTX 会拒绝 image_options 并指向 placement"},
            "elements": {"type": "array", "items": {"type": "object"}, "description": "add_slide（PPTX）：幻灯片元素（text_box/table/chart/image/shape/connector/background）；图片与图表部件随页搬运"},
            "layout": {"type": "string", "description": "add_slide（PPTX）：新页布局（crate 预设名或目标 deck 自带布局名）"},
            "source_slide_index": {"type": "integer", "description": "add_slide（PPTX）：复制该既有页而非新建；与 elements/layout 互斥"},
            "title": {"type": "string", "description": "add_slide（PPTX）：新页标题（写入布局的标题占位符，之后可用 insert location=\"placeholder\" 寻址；与 source_slide_index 互斥）"},
            "content": {"type": "array", "items": {"type": "string"}, "description": "add_slide（PPTX）：新页要点，写入布局的正文占位符（与 source_slide_index 互斥）"},
            "to_index": {"type": "integer", "description": "move_slide（PPTX）：目标位置（0-based）"},
            "notes": {"type": "string", "description": "add_slide/set_notes（PPTX）：演讲者备注；set_notes 传空串清空，写入为**整体替换**该页备注（无追加形态）"},
            "paragraph_index": {"type": "integer", "description": "DOCX 段落索引（0-based，与 read_mode=outline 的 [pN] 同序）：insert/replace/delete/format，以及 read_mode=paragraph；与 find_text 互斥"},
            "placement": {"type": "object", "description": "PPTX insert_image/insert_table 几何 {left, top, width, height}（英寸）；未给的分量保持固定缺省值"},
            "chart_data": {"type": "object", "description": "set_chart_data（PPTX）：{categories, series:[{name, values, color?}]} 替换 slide_index+shape_index 所寻址图表的数据。要求图表类型与系列数/点数一致，pie/doughnut/bubble 仅接受单系列；每个系列名替换该系列标题/图例文本与工作簿表头，可选 color 写入系列填充。校验不通过时不写入任何内容"},
            "match_case": {"type": "boolean", "description": "read_mode=search：区分大小写（默认 false）"},
            "whole_word": {"type": "boolean", "description": "read_mode=search：仅整词匹配（默认 false）"},
            "password": {"type": "string", "description": "加密 PDF 输入（read/pdf_* 操作与 PDF 的 set_properties）。响应、preview 与日志中绝不回显"},
            "rotation": {"type": "integer", "description": "pdf_rotate_page：旋转角度"},
            "page_indices": {"type": "array", "items": {"type": "integer"}, "description": "pdf_delete_page/pdf_extract_pages/pdf_move_page：0-based 页码（多页）；pdf_move_page 按给定顺序作为整块移动到 to_index"},
            "output_path": {"type": "string", "description": "pdf_extract_pages：单文件输出路径（与 output_dir 互斥）"},
            "output_dir": {"type": "string", "description": "pdf_extract_pages：拆分输出目录（每页 {stem}_page_{n}.pdf，绝不覆盖）"},
            "position_x": {"type": "number", "description": "pdf_insert_text：x 坐标（PDF 点，默认 72）"},
            "position_y": {"type": "number", "description": "pdf_insert_text：y 坐标（PDF 点，默认 700）"},
            "font_size": {"type": "number", "description": "pdf_insert_text：字号（默认 12）"},
            "color": {"type": "string", "description": "pdf_insert_text：文字颜色 RRGGBB"},
            "font_file": {"type": "string", "description": "pdf_insert_text：字体文件（限制在工作目录内；仅 TrueType/glyf 轮廓，≤64 MiB）"}
          },
          "required": ["operation", "path"]
        }
      },
      {
        "name": "Git",
        "description": "运行 git 命令（status、diff、log、show、branch、tag、blame、init、add、commit、config、checkout、merge、reset、stash、remote、clone、fetch、pull、push），无论是否安装系统 git：engine=auto（默认）装有系统 git 时走系统 git、否则回落内置 libgit2 引擎；engine=libgit2 / engine=system 强制单一引擎。读操作支持 rev/path 过滤、max_count、format/stat/cached 与 blame 行区间；system 引擎映射同一套结构化参数（rev、cached、format、stat、context_lines、max_chars、all），rev 或路径无法解析一律显式报错。写操作需显式开启（--git-allow-write / MCP_GIT_ALLOW_WRITE / config.json 的 \"git_allow_write\"）且一律走内置引擎：init、add（paths/all）、commit（message、all、author_name/author_email；可续作进行中的 merge，写入双亲）、branch 与 tag 的建删（name/create/delete/force/start_point）、config（get/set 仓库级 user.name 与 user.email；core.autocrlf 可读）、checkout（target、create、start_point、force）、merge（rev；sub_action start|continue|abort；冲突保留 MERGE_HEAD，用 commit 或 merge continue 收尾）、reset（rev、mode soft|mixed|hard）、stash（sub_action list|push|pop|apply|show|drop；冲突的 pop 保留 stash 条目待后续 drop）。网络操作同样需显式开启（--git-allow-network / MCP_GIT_ALLOW_NETWORK / \"git_allow_network\"），且只接受 https 远端或本地路径（fetch/pull/push 的本地端点必须在工作目录内；clone 源可为任意本地路径）：clone（url/dest/branch）、fetch、pull（remote/branch/ff_only）、push（remote/refspecs/force）、remote（add；list 属读操作，放行）。每个 https URL 先过 SSRF 校验，设置了 git_allowed_hosts 时再按主机白名单；auth{username,password} 凭据绝不回显。读路径不受限；写路径必须在工作目录内。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "action": {"type": "string", "description": "status、diff、log、show、branch、tag、blame（读；remote 列出亦属读）| init、add、commit、config、checkout、merge、reset、stash（写）| remote add、clone、fetch、pull、push（网络）"},
            "engine": {"type": "string", "description": "读操作引擎：auto（默认）、libgit2 或 system；写与网络操作一律走内置 libgit2 引擎"},
            "repo_path": {"type": "string", "description": "仓库路径（默认：工作目录）"},
            "path": {"type": "string", "description": "路径过滤（diff/log/show）"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "附加 git CLI 参数；需要 engine=\"system\"（内置引擎会拒绝并给出迁移指引）"},
            "timeout_secs": {"type": "integer", "description": "操作超时秒数（默认：读 30 / 写 60 / 网络 300；上限 3600）"},
            "rev": {"type": "string", "description": "diff/log/show/blame 的版本（默认 HEAD）、merge 目标或 reset 目标"},
            "format": {"type": "string", "description": "status：default | porcelain；log：oneline | medium"},
            "stat": {"type": "boolean", "description": "仅输出 diffstat 摘要（diff、show）"},
            "cached": {"type": "boolean", "description": "对比暂存区与 HEAD（diff）"},
            "context_lines": {"type": "integer", "description": "diff 上下文行数（默认 3，上限 20）"},
            "max_chars": {"type": "integer", "description": "diff、show、log 返回的最大字符数"},
            "max_count": {"type": "integer", "description": "log 最大提交数（默认 50，上限 1000）"},
            "all": {"type": "boolean", "description": "branch 列表：含远程跟踪分支（默认 true）；add：暂存全部变更；commit：先暂存已跟踪文件"},
            "file_path": {"type": "string", "description": "blame 的文件路径（必需）"},
            "start_line": {"type": "integer", "description": "blame 起始行（1-based）"},
            "end_line": {"type": "integer", "description": "blame 结束行（1-based）"},
            "name": {"type": "string", "description": "分支或标签名（branch/tag 建删）"},
            "create": {"type": "boolean", "description": "创建分支（branch；省略则为列表）"},
            "delete": {"type": "boolean", "description": "删除分支或标签"},
            "force": {"type": "boolean", "description": "强制移动分支/替换标签/检出/push"},
            "start_point": {"type": "string", "description": "分支创建（或 checkout create）的起点版本（默认 HEAD）"},
            "initial_branch": {"type": "string", "description": "init 的初始分支名（默认：引擎默认分支）"},
            "paths": {"type": "array", "items": {"type": "string"}, "description": "要暂存的路径（add），仓库相对路径或仓库内绝对路径"},
            "message": {"type": "string", "description": "提交消息、标签消息（有则为附注标签）、merge/stash 消息"},
            "author_name": {"type": "string", "description": "作者与提交者姓名覆写（commit、附注标签）"},
            "author_email": {"type": "string", "description": "作者与提交者邮箱覆写（commit、附注标签）"},
            "sub_action": {"type": "string", "description": "merge：start | continue | abort；stash：list | push | pop | apply | show | drop；config：get | set；remote：list | add"},
            "key": {"type": "string", "description": "config 键（可写：user.name、user.email；可读：core.autocrlf）"},
            "value": {"type": "string", "description": "config 值（config set；控制字符被拒绝）"},
            "target": {"type": "string", "description": "checkout 目标：分支名或版本"},
            "mode": {"type": "string", "description": "reset 模式：soft | mixed（默认）| hard"},
            "index": {"type": "boolean", "description": "stash pop/apply 时恢复索引（stash push 传 true 会被拒绝）"},
            "no_ff": {"type": "boolean", "description": "即使可快进也创建合并提交（merge）"},
            "abort": {"type": "boolean", "description": "已弃用别名，等价于 merge sub_action=\"abort\""},
            "url": {"type": "string", "description": "clone 源（https:// 或本地路径；clone 源可为任意本地路径）"},
            "dest": {"type": "string", "description": "clone 目标目录（必须在工作目录内）"},
            "remote": {"type": "string", "description": "远程名（默认 origin）或远程 URL/本地路径（fetch/pull/push；remote add 用 url + name）"},
            "branch": {"type": "string", "description": "分支名（clone --branch；pull 远程分支）"},
            "refspecs": {"type": "array", "items": {"type": "string"}, "description": "显式 push refspec，如 [\"refs/heads/main:refs/heads/main\"]"},
            "ff_only": {"type": "boolean", "description": "pull 仅允许快进"},
            "auth": {"type": "object", "description": "https 远端凭据 {\"username\", \"password\"}（password = token/PAT；绝不回显、绝不落盘）"}
          },
          "required": ["action"]
        }
      },
      {
        "name": "ExecutePython",
        "description": "在嵌入式 RustPython 解释器中执行 Python 代码或 .py 脚本（无 CPython 依赖）。code（≤10000 字符）与 script_path（.py 文件，≤1 MiB，按 __main__ 执行）二选一；args 成为 sys.argv[1:]（sys.argv[0] 为脚本路径或 \"-c\"）；stdin 送入 sys.stdin（缺省为空，input() 抛 EOFError）。timeout 单位为秒（默认 30，clamp 1-300）；旧名 timeout_ms 仍接受且 timeout 优先。working_dir 必须位于服务器工作目录内，并成为解释器工作目录（相对路径与 os.chdir 均受其约束）；env 仅本次调用可见，os.environ 为解释器本地覆盖层，不修改服务器进程。用 __result 返回值（code 模式末行表达式也会自动求值）；返回 mode/result/stdout/stderr/exit_code，stdout 与 stderr 各自按 max_output_chars（默认 50000）截断。除标准库外，二进制内冻结 48 个第三方纯 Python 发行包；requests 开箱可用（解释器自有的物化 CA 包可按只读资产读取，写仍限制在工作目录内）；sandbox 模式（未开文件系统访问）下除 anyio、aiofiles、loguru、dotenv 之外均可用，这四者需开启文件系统访问。进程工作目录与环境变量永不修改。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "code": {"type": "string", "description": "要执行的 Python 代码（≤10000 字符）。将返回值赋给 __result；code 模式末行表达式也会自动求值。与 script_path 互斥"},
            "script_path": {"type": "string", "description": "以 __main__ 执行的 .py 脚本路径（≤1 MiB，只读；相对路径以 working_dir 为基准）。与 code 互斥"},
            "args": {"type": "array", "items": {"type": "string"}, "description": "sys.argv[1:]；sys.argv[0] 为脚本路径（script 模式）或 \"-c\"（code 模式）"},
            "stdin": {"type": "string", "description": "送入 sys.stdin 的内容；缺省时 sys.stdin 为空，input() 抛 EOFError"},
            "timeout": {"type": "integer", "minimum": 1, "maximum": 300, "default": 30, "description": "执行超时秒数（默认 30，上限 300）"},
            "timeout_ms": {"type": "integer", "description": "已弃用的毫秒别名；两者同时给出时 timeout 优先"},
            "working_dir": {"type": "string", "description": "解释器工作目录（必须位于服务器工作目录内；相对路径与 os.chdir 均受其约束）"},
            "env": {"type": "object", "description": "仅本次执行可见的环境变量；os.environ 为解释器本地覆盖层，服务器进程环境永不修改"},
            "max_output_chars": {"type": "integer", "default": 50000, "description": "stdout/stderr 各自截断前保留的最大字符数（默认 50000）"}
          },
          "required": []
        }
      },
      {
        "name": "AskUser",
        "description": "向用户提问，支持可选 timeout 与 default_value；经 MCP elicitation 支持多选。需要客户端 elicitation 支持：未声明 elicitation.form 能力的客户端会立即失败。",
        "inputSchema": {
          "type": "object",
          "properties": {
            "question": {"type": "string", "description": "要提问的问题（必填，最多 1000 字符）"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "可选项列表（最多 10 项）"},
            "timeout_sec": {"type": "integer", "description": "超时秒数（默认 120，最大 600）；旧别名 timeout"},
            "default_value": {"type": "string", "description": "用户未响应时返回的默认值"}
          },
          "required": ["question"]
        }
      }
    ]
  }
}
```

### 调用工具

请求：```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "method": "tools/call",
  "params": {
    "name": "Read",
    "arguments": {
      "paths": [
        {"path": "/path/to/file.txt", "start_line": 1, "end_line": 100}
      ]
    }
  }
}
```

成功响应（文本工具）：```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "result": {
    "content": [
      {
        "type": "text",
        "text": "   1 | File content here...\n   2 | More content...\n\n[File info: total_lines=150, lines_displayed=2, hint: start_line=3 end_line=502]"
      }
    ]
  }
}
```

错误响应：
```json
{
  "jsonrpc": "2.0",
  "id": 3,
  "error": {
    "code": -32602,
    "message": "Invalid params",
    "data": "Path is outside working directory (write operation)"
  }
}
```

> **Office 工具错误形态（有意约定）**：用户可操作的问题（`operation`/参数非法、组合不支持）以普通 `tools/call` 结果返回——`success: false` JSON 指引或纯文本指引；read 面路径解析与 I/O 失败以协议层 JSON-RPC 错误返回，create/edit 面的一切失败（含路径校验与系统错误）以 `success: false` JSON 结果返回。

## 错误代码

### JSON-RPC 错误代码

| 代码 | 含义 | 描述 |
|------|------|------|
| -32700 | 解析错误 | 无效：JSON |
| -32600 | 无效请求 | 无效：JSON-RPC 请求 |
| -32601 | 方法未找到 | 未知方法 |
| -32602 | 无效参数 | 无效的方法参数 |
| -32603 | 内部错误 | 服务器内部错误 |
| -32000 | 服务器错误 | 通用服务器错误 |
| -32001 | 工具已禁用 | 工具当前被禁用 |
| -32002 | 安全错误 | 安全检查失败 |

### HTTP 状态代码
| 状态 | 端点 | 含义 |
|------|------|------|
| 200 | 全部 | 成功 |
| 400 | `/api/config`、`/api/tool/{name}/enable` | 参数无效（如并发数越界、日志级别非法） |
| 401 | mutating 端点（`POST`、`PUT`、`DELETE`）配置 `--webui-token` 时 | 缺少或无效的 Bearer token |
| 404 | `/api/tool/{name}/*`、`/api/search`、未知的 `/api/*` 路由 | 工具未找到或端点不存在 |
| 500 | 全部 | 服务器内部错误 |

**错误响应体（REST API）：**
```json
{
  "success": false,
  "error": "Tool 'unknown_tool' not found"
}
```

## 示例

### 启用工具

```bash
curl -X POST http://127.0.0.1:2233/api/v1/tool/Bash/enable \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer <token>" \
  -d '{"enabled": true}'
```

### 获取工具统计

```bash
curl http://127.0.0.1:2233/api/v1/tool/Read/stats \
  -H "Authorization: Bearer <token>"
```

### 通过 HTTP 调用 MCP 工具

```bash
curl -X POST http://127.0.0.1:3344/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/call",
    "params": {
      "name": "ExecutePython",
      "arguments": {
        "code": "import math\nprint(math.pi * 2)"
      }
    }
  }'
```

### 监听 SSE 事件

```bash
curl http://127.0.0.1:2233/api/v1/events
```

---

For English version, see [api.md](api.md)
