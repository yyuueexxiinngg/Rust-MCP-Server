# 用户指南

## 目录

- [快速开始](#快速开始)
- [使用 WebUI](#使用-webui)
- [工具参考](#工具参考)
- [配置说明](#配置说明)
- [安全特性](#安全特性)
- [故障排除](#故障排除)

## 快速开始

### 安装

从 [GitHub Releases](https://github.com/yuunnn-w/Rust-MCP-Server/releases) 下载适合您平台的最新版本。

或从源码构建：
```bash
git clone https://github.com/yuunnn-w/Rust-MCP-Server.git
cd Rust-MCP-Server
./scripts/build-unix.sh  # Linux/macOS
# 或
scripts\build-windows.bat  # Windows
```

### 首次运行

```bash
# 使用默认设置启动
./rust-mcp-server

# 访问 WebUI
open http://127.0.0.1:2233  # macOS
# 或
start http://127.0.0.1:2233  # Windows
```

### 连接 MCP 客户端

配置您的 MCP 客户端连接到：
- **HTTP 传输:** `http://127.0.0.1:3344`（streamable HTTP，单端点 `/mcp`）

> **说明：** SSE 传输已于 0.5.0 移除——仅支持 streamable HTTP（stateless + JSON 响应）。

Claude Desktop 配置示例：
```json
{
  "mcpServers": {
    "rust-mcp": {
      "command": "./rust-mcp-server"
    }
  }
}
```

## 使用 WebUI

### 仪表板概览

WebUI 提供 Cyberpunk AI Command Center 控制面板：
- **HUD 头部**: 实时系统指标（CPU 环形图、内存条形图、总调用数、并发数）
- **工具网格**: 查看和管理全部工具，支持 3D 悬浮倾斜效果和霓虹边框
- **终端日志面板**: 底部面板（默认收起）实时流式显示服务端日志与 SSE 事件，带彩色日志级别（INFO/WARN/ERROR）
- **实时更新**: 基于 SSE 的实时状态更新（工具调用、并发数、MCP 服务状态）
- **动态背景**: Canvas 绘制的透视网格和浮动粒子网络

### 启用/禁用工具

**重要提示:** 服务器默认以 `minimal` 预设启动，启用 7 个安全工具（包含 `ExecutePython`，但处于沙箱模式，无文件系统访问）。您可以通过 WebUI 侧边栏或 `--preset` CLI 选项切换预设。各工具仍可独立开关。**`Office` 与 `AskUser` 默认禁用**（加入 `--disable-tools` 默认列表），需要时请在 WebUI 中启用或改用包含它们的预设。

1. 打开 WebUI 访问 `http://127.0.0.1:2233`
2. 在工具网格中找到对应工具卡片
3. 点击工具卡片上的开关
4. 更改立即生效（无需重启）

### 工具预设

侧边栏提供**工具预设**功能，可一键切换工具配置：
- **minimal**：安全只读工具 + 沙箱 Python（7 个工具，`ExecutePython` 无文件系统访问）
- **coding**：开发相关工具，包含文件编辑、任务管理和命令执行（18 个工具，`ExecutePython` 可文件系统访问）
- **data_analysis**：数据分析工具，包含 Python、差异比较、归档和网络工具（14 个工具，`ExecutePython` 可文件系统访问）
- **system_admin**：系统管理工具，包含系统信息、进程列表和命令执行（17 个，`ExecutePython` 可文件系统访问）
- **research**：研究与文档处理工具，包含网页搜索、网页抓取和文件读取（9 个工具，`ExecutePython` 无文件系统访问）
- **full_power**：启用全部 20 个工具（`ExecutePython` 可文件系统访问）

点击侧边栏中的预设按钮即可应用。当前激活的预设会显示在预设网格上方。

### 批量操作

使用侧边栏中的**批量操作**按钮可快速：
- **全部启用**：一次性启用所有工具
- **全部禁用**：一次性禁用所有工具

### 查看工具统计

点击任意工具卡片查看：
- 总调用次数
- 最近调用（15分钟内）
- 使用图表（最近2小时，5分钟间隔）
- 最近调用时间戳
- 工具描述和使用说明

### 工具状态指示器

- **空闲**: 工具可用
- **调用中...**: 工具正在被执行（执行结束后保持5秒）
- **已禁用**: 工具已关闭
- **危险**: 带有警告图标标记（需谨慎使用）

## 工具参考

### 文件操作类

#### Glob
列出目录内容，树形结构展示。

**参数：**
- `path` (string): 目录路径（必填）
- `max_depth` (number, 可选): 最大递归深度（默认：2，最大：10）
- `include_hidden` (boolean, 可选): 包含隐藏文件（默认：false）
- `pattern` (string, 可选): Glob 过滤模式，例如 `"*.rs"`
- `brief` (boolean, 可选): 精简模式 — 仅返回名称、路径、是否为目录（默认：true）
- `sort_by` (string, 可选): 排序方式：`"name"`（默认）、`"type"`、`"size"`、`"modified"`
- `offset` (number, 可选): 排序后跳过前 N 个匹配项（默认 0）——与 `max_entries` 组合可分页浏览大目录，文本页脚输出 `[Next page: offset=N]`，目录在分页间发生变化时附漂移提示
- `max_entries` (number, 可选): 单次返回上限（默认 500）；遍历上限按 `max_entries + offset` 放宽
- `flatten` (boolean, 可选): 扁平模式 — 每行一个路径的平铺列表（默认：false；配合 `output_format: "text"` 使用效果最佳）
- `output_format` (string, 可选): `"text"`（默认，纯文本）或 `"json"`（老式 JSON 结构，含 entries/children 与 char_count/line_count 统计，兼容回退）

**输出形态（text 默认）：**
- `flatten: true`：每行一个路径（目录以 `/` 结尾），尾部一行 `[Summary: N files, M dirs, truncated: true|false]`
- `flatten: false`：两空格缩进树形文本
- 分页：仍有更多条目时页脚追加 `[Next page: offset=N]`；两页之间目录发生变化时附漂移提示（JSON 形态含 `offset`/`next_offset`）

**示例：**
```json
{
  "path": "/project/src",
  "max_depth": 2,
  "pattern": "*.rs",
  "brief": true,
  "sort_by": "name",
  "flatten": true
}
```

```text
main.rs
lib.rs
[Summary: 2 files, 0 dirs, truncated: false]
```

#### FileOps
并发复制、移动、删除或重命名一个或多个文件（危险操作）。

**参数：**
- `operations` (array): 要执行的操作列表
  - `action` (string): `"copy"`、`"move"`、`"delete"` 或 `"rename"`
  - `source` (string): 源文件路径（所有操作必填）
  - `target` (string, 可选): 目标路径（copy/move 必填）或新名称（rename 必填）
  - `overwrite` (boolean, 可选): 目标存在时是否覆盖（默认：false）
- `dry_run` (boolean, 可选): 仅预览不执行（默认：false）
- `conflict_resolution` (string, 可选): `"skip"`（默认）、`"overwrite"` 或 `"rename"`

**示例：**
```json
{
  "operations": [
    {"action": "copy", "source": "a.txt", "target": "b.txt", "overwrite": true}
  ],
  "dry_run": true
}
```

#### Read
读取文本文件或图片，支持格式自动检测和模式系统。

**模式系统：**
- `auto`（默认）：自动检测文本或图片并选择适当的模式
- `text`：以纯文本方式读取，支持行号、高亮、字符偏移
- `media`：读取图片并返回 Base64 编码内容，供视觉模型直接使用（如 llama.cpp）

**媒体模式（media）的三道门：**
1. **格式归一化**：PNG/JPEG/GIF/WebP 原样返回；BMP/TIFF/ICO 可解码时自动转码为 PNG（meta 中 `converted_from` 标注原格式）；SVG 不发送图片块，而是返回可操作指引（用 `mode="text"` 读源码或先转 PNG）；AVIF/HEIC 同理（先用 ImageMagick 等转 PNG/JPEG 再重试）。
2. **单图大小门**：超过 **8 MB** 的图片在读取/解码前被拒绝，返回含实际大小与建议的文本指引（不会发出注定被客户端丢弃的图片块）。解码另有上限：解码缓冲将超过 256 MiB 的图片会被拒绝，并给出可操作的文本指引。
3. **meta 字段**：图片块的伴随文本块包含 `delivered_format`（实际交付的 mime）、`converted_from`（仅转码时出现）、`hint`（若模型无法显示图片，请换用支持视觉的模型或改用文本输出），以及原有的 path/filename/mime_type/size_bytes/width/height。

> **Read 只处理文本/媒体**：办公文档（DOC/DOCX/PPT/PPTX/XLS/XLSX/PDF/IPYNB）请改用 **Office** 工具（`operation="read"`）。Read 在这些扩展名上会返回迁移指引——工具描述与本指南均按这一边界书写。

**参数：**
- `path` (string): 文件路径（auto 模式）
- `mode` (string, 可选): 读取模式（默认：`"auto"`）
- `paths` (array, 可选): 批量模式 — 要读取的文件列表
  - `path` (string): 文件路径
  - `start_line` (number, 可选): 起始行，**1-based**（1 = 第一行，默认：1）；**负值 = 从文件末尾倒数**（如 `-100` 读最后 100 行，绝对值上限 500），负值不能与 `end_line`/`offset_chars` 组合；`0` 非法
  - `end_line` (number, 可选): 结束行，**1-based 且含端**（该行包含在输出内，默认：500），必须 ≥ `start_line`
  - `offset_chars` (number, 可选): 字符偏移量，作为 start_line 的替代
  - `column_offset` (number, 可选): 首个显示行内的 0-based 字符偏移（仅向前读取）——用于续读截断页脚标记为被切断的长行；不能与负 `start_line` 或 `offset_chars` 组合
  - `max_chars` (number, 可选): 最大返回字符数（默认：15000，**上限 500000**；超出上限会被收敛，状态行输出 `[Requested max_chars=N was capped at the 500000-character limit]`）
  - `line_numbers` (boolean, 可选): 每行前添加 1-based 行号（默认：true）
  - `highlight_line` (number, 可选): 高亮指定行（1-based，与显示行号一致），在输出中用 `>>> ` 标记
  - `output_format` (string, 可选): 输出格式：`"text"`（默认，纯文本 + 页脚提示）或 `"json"`（旧版 JSON 结构，兼容回退）；media 模式不适用

> **迁移说明**：`start_line`/`end_line` 已从 0-based 改为 1-based（含端）。旧调用 `start_line: 0` 现在会收到报错（提示用 1 表示首行，负值表示尾部读取）。旧 `(start_line=0, end_line=500)` 的默认行集与新默认 `(start_line=1, end_line=500)` 相同；`highlight_line` 同步为 1-based（旧 4 等价于新 5）；`line_numbers` 默认值由 false 改为 true，传入 `false` 可回退旧行为。

**特性：**
- 自动检测文本与图片格式
- 基于模式的读取，每种格式有专门的处理程序
- 图片输出返回 Base64 编码的图片内容，通过 MCP ImageContent 供视觉模型直接使用
- 媒体模式：BMP/TIFF/ICO 可解码时自动转 PNG、SVG/AVIF/HEIC 返回转换指引、单图 >8 MB 拒绝并给出指引
- 批量模式：并发读取多个文本文件
- 文本解码链：BOM 嗅探（UTF-8/UTF-16 LE/BE）→ 无 BOM 的 UTF-16 启发式 → UTF-8；UTF-16 输入会转码显示并在 `[Encoding: …]` 行标注（有损时额外给出警告），其他编码（如 GBK）返回 iconv 转换指引而不是乱码。无 BOM 启发式要求隔字节出现 NUL，因此**主体是非 ASCII 的无 BOM UTF-16 文件不会被识别**——它会回落到 UTF-8 桶并按二进制/不支持编码报错（绝不静默乱码）
- 文本模式的状态行**恒输出**（`[Read: lines A-B of N, max_chars=…, end of file]`）；单行超预算不再回指同一行，而是给出 `[Continue line N with column_offset=C]` 明确指引，因单行超长导致空结果时列出该行实际长度
- 每次读取默认 15K 字符（可用 `max_chars` 调整，硬上限 500000）
- 超出自动截断并提供精确的继续读取提示（`start_line`/`offset_chars`，被截断的行用 `column_offset`）
- 每个文件返回独立的行数/字符数

**示例：**
```json
// 读取图片（视觉模型）
{
  "path": "photo.bmp",
  "mode": "media"
}

// 批量读取文本文件
{
  "mode": "text",
  "paths": [
    {
      "path": "config.json",
      "start_line": 1,
      "end_line": 500,
      "line_numbers": true,
      "highlight_line": 42
    },
    {
      "path": "src/main.rs",
      "start_line": 1,
      "end_line": 100
    }
  ]
}
```

#### Write
并发写入内容到一个或多个文本文件（危险操作）。

**参数：**
- `files` (array): 要写入的文件列表
  - `path` (string): 文件路径
  - `content` (string): 要写入的内容
  - `mode` (string, 可选): "new" | "append" | "overwrite"（默认："new"）

**特性：**
- 纯文本文件创建（新建/追加/覆盖模式）
- 强制工作目录限制
- **仅纯文本**：Write **拒绝向办公扩展名（.docx/.pptx/.xlsx/.pdf/.ipynb）写文本**，返回指向 **Office** 工具（`operation="create"`）的迁移指引——防止把纯文本静默写进办公文档而损坏文件。
- 旧参数（`file_type`、`office_markdown`、`office_csv`、`docx_paragraphs`、`xlsx_sheets`、`pptx_slides`、`ipynb_cells`）已移除；传入这些参数同样会得到迁移指引。

**示例：**
```json
{
  "files": [
    {
      "path": "output.txt",
      "content": "Hello, World!",
      "mode": "new"
    },
    {
      "path": "log.txt",
      "content": "日志条目\n",
      "mode": "append"
    }
  ]
}
```

#### Grep
在文件或目录中搜索关键词。

**参数：**
- `path` (string): 文件或目录路径
- `pattern` (string): 搜索关键词或正则
- `glob` (string, 可选): 文件过滤 glob，例如 `"*.rs"`（`file_pattern` 为旧别名；两者同时给出且不同则报错）
- `file_pattern` (string, 可选): `glob` 的已弃用别名
- `use_regex` (boolean, 可选): 使用正则匹配（默认：false）
- `offset` (number, 可选): 分页偏移 — 应用 max_results 前跳过的匹配数（默认：0）
- `max_results` (number, 可选): 最大返回匹配结果数（默认：20）
- `context_lines` (number, 可选): 匹配行周围的上下文行数（默认：3）
- `output_mode` (string, 可选): 输出格式：`"detailed"`（默认，`=== file ===` 头 + 匹配行与上下文）、`"compact"`（`=== file ===` 头 + `file:line:matched_text`，无上下文）、`"location"`（`=== file ===` 头 + `file: [行号列表]`）、`"brief"`（仅 `=== file ===` 文件头列表，无行号）、`"count"`（逐文件匹配计数 + `[Total: N matches in M files]`；该合计为**当前页**口径，可用 `offset` 分页）
- `case_sensitive` (boolean, 可选): 大小写敏感匹配（默认：**true**；设为 `false` 则大小写不敏感）
- `output_format` (string, 可选): 输出格式：`"text"`（默认，纯文本 + 汇总/分页提示）或 `"json"`（旧版 JSON 结构，兼容回退）

**特性：**
- 递归目录搜索（默认深度：5，最大：10）
- 返回匹配内容片段及周围上下文
- 支持正则和字面量关键词
- 跳过二进制文件和黑名单目录
- 提示未搜索的深层目录

**示例：**
```json
{
  "path": "/project/src",
  "pattern": "TODO",
  "file_pattern": "*.rs",
  "context_lines": 3,
  "max_results": 10
}
```

#### Edit
多模式文本编辑 — 字符串替换、行级操作、统一差异补丁。支持批量操作（按输入顺序执行）和创建新文件。

**参数：**
- `operations` (array): 编辑操作列表
  - `path` (string): 要编辑的文件路径
  - `mode` (string, 可选): 编辑模式（见下方）

**文本编辑模式：**

`string_replace` 模式：
- `old_string` (string): 要查找的字符串（精确匹配，可跨多行；建议直接取自 Read 输出视图，行尾为 LF）
- `new_string` (string): 替换字符串
- `occurrence` (number, 可选): 替换第几次出现 — `1`=第一次（默认），`2`=第二次，`0`=替换所有

`line_replace` / `insert` / `delete` 模式：
- `start_line` (number): 起始行（1-based，包含；与 Read 一致）
- `end_line` (number): 结束行（1-based，包含；与 Read 一致）。insert 模式不使用。
- `new_string` (string): 替换或插入的内容

`patch` 模式：
- `patch` (string): 统一差异补丁字符串

**特性：**
- 文本模式：string_replace、line_replace、insert、delete、patch — 创建新文件或编辑现有文件
- 所有模式均返回操作摘要及预览
- 单次调用中的多个操作按输入顺序执行，后操作可见前序操作的结果
- **仅文本文件**：DOCX/PPTX/XLSX/PDF 的编辑（插入/替换/删除/格式化/表格/图片/单元格/PDF 操作）请使用 **Office** 工具；Edit 遇到办公扩展名会返回迁移指引（含建议的 operation 与 file_type）。旧的 `office_*` / `pdf_*` 模式与 `file_type` 参数已移除。批量形态一次可编辑一个或多个文件，按输入顺序应用。

**示例：**
```json
// 单操作 - 文本编辑
{
  "operations": [
    {
      "path": "src/main.rs",
      "mode": "string_replace",
      "old_string": "fn main() {",
      "new_string": "fn main() -> Result<(), Box<dyn std::error::Error>> {",
      "occurrence": 1
    }
  ]
}

// 批量操作（按输入顺序执行）
{
  "operations": [
    {
      "path": "src/main.rs",
      "mode": "line_replace",
      "start_line": 10,
      "end_line": 15,
      "new_string": "    let x = 42;\n    println!(\"{}\", x);"
    },
    {
      "path": "src/lib.rs",
      "mode": "insert",
      "start_line": 5,
      "new_string": "use std::fs;"
    }
  ]
}

// 创建新文件
{
  "operations": [
    {
      "path": "src/new_module.rs",
      "mode": "string_replace",
      "old_string": "",
      "new_string": "pub fn hello() {\n    println!(\"Hello\");\n}"
    }
  ]
}
```

### 系统工具类

#### Bash
执行 shell 命令，带安全检查（危险操作）。

**参数：**
- `command` (string): 要执行的命令
- `cwd` (string, 可选): 工作目录（默认：服务器工作目录）
- `working_dir` (string, 可选): 工作目录的别名（同时提供时覆盖 `cwd`）
- `timeout` (number, 可选): 超时秒数（默认：30，最大：300）
- `env` (object, 可选): 环境变量（键值对）
- `stdin` (string, 可选): 通过标准输入传给命令的内容
- `max_output_chars` (number, 可选): 输出字符上限（默认：50000）
- `async_mode` (boolean, 可选): 异步执行并返回 `command_id`，用 **Monitor** 工具轮询（默认：false）
- `description` (string, 可选): 后台任务标签；会回显在异步启动响应与每次 Monitor `wait`/`stream`/`signal` 响应头部
- `disable_timeout` (boolean, 可选): 仅 `async_mode` — 不施加进程超时，并让状态免于空闲清理（适合常驻监视器）
- 语义补充：**同步模式**超时不杀进程（转后台，见下）；**`async_mode`** 下 `timeout` 是**看门狗**——到点杀进程树，但**超时前已产生的输出保留**，终态显示 `timed out (killed by the timeout watchdog)`（不再是无输出的 `exit code: 1`）。非法 `shell` 名会被显式拒绝并在错误中列出本平台合法取值。
- `shell` (string, 可选): 显式指定解释器 — `"cmd"`、`"powershell"`、`"pwsh"`、`"sh"`、`"bash"`、`"zsh"`（默认按平台自动选择）
- `shell_path` (string, 可选): 自定义 shell 可执行文件路径（例如 `C:\Tools\pwh.exe`）。提供时覆盖 `shell`。需要设置 `--custom-shell-enabled` / `MCP_CUSTOM_SHELL_ENABLED`。
- `shell_arg` (string, 可选): 自定义 shell 参数（例如 `-Command`、`/C`）。未提供时按 shell 类型自动推断。

**安全特性：**
- 危险命令（黑名单命中）需要两步确认
- 脚本执行模式（脚本启发链命中）需要两步确认
- 输出按 `max_output_chars` 逐流截断（默认：50000 字符）
- **同步命令超时后不会被杀**：而是转换为由 Monitor 跟踪的后台命令（响应前置一句 `Command exceeded the …s timeout and was converted to a background command …`，超时前已产生的输出保留，`Monitor wait` 能取到真实退出码）。`async_mode` 命令仍保持超时即终止的语义，`disable_timeout=true` 则完全不施加超时；若后台注册槽已满则回落为杀进程（绝不留下不受跟踪的子进程）。

**完整输出快照（同步与异步一致）：**
- 当输出超过 `max_output_chars` 时，完整输出（`STDOUT:` / `STDERR:` 两段）会保存为快照文件，响应尾部附 `[Full output saved]` 块：
  - `output_path`：快照文件路径
  - `output_size_bytes`：快照大小
  - `next_step`：用 Read 的 `start_line`/`end_line` 分页读取完整日志
  - `cleanup`：快照保存在**系统临时目录**（`%TEMP%\rust-mcp-server-output\`），30 分钟后自动删除——**读取完成后请自行删除**
- `async_mode=true` 时，快照在命令退出后落盘；Monitor 的 `wait`/`stream` 响应会附上同样的块（运行中尚未落盘时不附）
- 落盘失败不影响命令结果（仅记录警告）

**示例：**
```json
{
  "command": "ls -la",
  "cwd": "/home/user",
  "timeout": 30,
  "shell": "bash"
}
```

#### ExecutePython
在嵌入式 RustPython 解释器中执行 Python 代码或 `.py` 脚本（无 CPython 依赖）。

**参数：**
- `code` (string): 要执行的 Python 代码（≤10000 字符）。与 `script_path` 互斥——同时给出报错，二者必须给其一
- `script_path` (string): 以 `__main__` 执行的 `.py` 脚本路径（≤1 MiB，只读；相对路径以 `working_dir` 为基准）。文件经 canonicalize 且必须是常规 `.py` 文件；编码按 BOM → PEP 263 声明 → 严格 UTF-8 → GB18030 依次判定，全部不成立时给出结构化错误（含首个非法字节偏移）。脚本所在目录会前插到 `sys.path`
- `args` (string 数组, 可选): 成为 `sys.argv[1:]`；`sys.argv[0]` 为脚本路径（script 模式）或 `"-c"`（code 模式）
- `stdin` (string, 可选): 送入 `sys.stdin`；缺省时 `sys.stdin` 为空，`input()` 抛 `EOFError`
- `timeout` (number, 可选): 执行超时**秒**数（默认 30，收敛到 1–300）
- `timeout_ms` (number, 可选): **已弃用**的毫秒别名（保留一版）；两者同时给出时 `timeout` 优先（别名按 `ceil(ms/1000)` 换算后再收敛）
- `working_dir` (string, 可选): 解释器工作目录（必须位于服务器工作目录内）。相对路径与注入的虚拟 cwd 均以它为基准；`os.chdir` 越界抛 `OSError`，且永不改变进程 cwd
- `env` (object, 可选): 仅本次执行可见的额外环境变量
- `max_output_chars` (number, 可选): `stdout` 与 `stderr` **各自**的截断上限（默认 50000；`0` 表示不截断）

**返回：** `mode`（`code`/`script`）、`script_path`（仅 script 模式）、`result`、`stdout`、`stderr`、`exit_code`、`execution_time_ms`。未捕获异常仍以工具错误 + traceback 形式返回。

**运行时语义：**
- 返回值赋给 `__result`；code 模式下若未设置 `__result`，末行表达式会自动求值（script 模式**从不**自动求值，避免结尾 `main()` 被二次执行）
- `__name__ == "__main__"` 与 `sys.modules["__main__"]` 与真实脚本一致；script 模式另设 `__file__`
- `SystemExit` 转换为 `exit_code`，而不是解释器错误
- `os.environ` 是本次调用内的**解释器本地覆盖层**（Windows 下大小写不敏感查询）：绝不修改服务器进程环境，也不会泄漏到后续调用
- 沙箱与文件系统边界见安全指南第 9 节；简要：sandbox 模式拦截文件系统原语并让元数据谓词返回 `False`，开启文件系统访问后被包装的入口点限制在解释器工作目录内

**内置库面：**
- 标准库之外，另有 **48 个编译期冻结的第三方纯 Python 发行包**（yaml、bs4/soupsieve、requests/urllib3/httpx、markdown、qrcode、xlrd/xlwt、pyotp、jwt、croniter、arrow、prettytable、unidecode/text-unidecode、certifi、python-dateutil 等）已编进二进制——无需 pip、无需联网、无需 CPython
- **sandbox** 模式下除 `anyio`、`aiofiles`、`loguru`、`dotenv` 外均可用（这四者需要真实的文件系统/子进程访问）；开启文件系统访问后四者均可用
- `click`/`typer` **有意未纳入**（RustPython VM 在 Windows 上无法导入）；数据文件类库经二进制内嵌数据表工作，CA 包额外物化到进程私有临时路径
- `MCP_PYTHON_NO_SHIM=1` 可关闭兼容 shim 套件（仅供定位回归）

**示例：**
```json
{"code": "x = 42\n__result = x * 2"}
{"script_path": "tools/report.py", "args": ["--today"], "stdin": "yes\n", "timeout": 60, "env": {"REPORT_FORMAT": "csv"}}
```

#### SystemInfo
获取全面的系统信息。**core 块（操作系统/CPU/内存/交换/运行时间）恒返回**（`system`/`cpu`/`memory` 是它的接受名，等价于不过滤）；`sections` 只筛选可选重块（`disks`/`network`/`temperature`/`processes`），空 `sections: []` 即「只要 core」。**未知 section 名会被显式拒绝并列出合法取值**（不再静默忽略）。省略 `sections` 则返回全部 section。相同参数在 5 秒内的重复调用会命中 TTL 缓存，以减少资源消耗。

**返回：**
- 操作系统名称、版本、详细版本、发行版 ID、内核版本、主机名
- CPU 架构、逻辑核心数、物理核心数、品牌、频率（MHz）、使用率（%）
- 内存：总量、已用、空闲（MB）、使用率（%）
- 交换空间：总量、已用、空闲（MB）、使用率（%）
- 系统运行时间（秒）、启动时间（Unix 时间戳）
- 平均负载（1分钟、5分钟、15分钟）——仅限 Unix
- 磁盘：名称、挂载点、文件系统、类型（HDD/SSD）、总/可用容量（GB）、使用率（%）、是否可移动、是否只读
- 网络接口：名称、MAC 地址、IP 地址（CIDR）、MTU、总接收/发送量（MB）
- 硬件温度：组件标签、当前/最高/临界温度（°C，平台支持时）

> **平台说明**：在低于 Windows 10 的系统上，`disks`（磁盘）、`network_interfaces`（网络接口）和 `components`（硬件温度）字段将返回空数组，以避免兼容性问题。其余字段（CPU、内存、操作系统信息）不受影响，正常返回。

所有浮点数值均保留两位小数。

### 实用工具类

### 归档工具

#### Archive
创建、解压、列出或追加归档。所有路径均限制在工作目录内。

**支持格式：**
- **zip**：创建/解压/列出/追加；创建方法 `deflate`（默认）/`zstd`/`bzip2`/`none`；读取面支持 bzip2/lzma/ppmd/deflate64 方法；AES-256 加密创建/解压（解压亦支持 ZipCrypto）
- **7z**：`list`/`extract`/`create`（创建仅 LZMA2，可选 AES-256；**不支持 append**）
- **tar** 及 **tar.gz/tgz/tar.zst/tar.xz/tar.bz2**：创建/解压/列出/追加
- **单文件流 gz/xz/bz2/zst**：创建/解压/列出（list 返回单流元信息；唯一条目按「解压产物名」命名——归档名去掉压缩后缀，与 extract 产物一致；不支持 append 与加密）
- **明确不做**：RAR、ISO、CAB、分卷归档、tar 系加密

**参数：**
- `operation` (string): `"create"`、`"extract"`、`"list"` 或 `"append"`
- `archive_path` (string): 归档文件路径
- `source_paths` (array, 可选): 要包含的文件/目录（`create`/`append` 时使用）
- `destination` (string, 可选): 解压目标路径（`extract` 时使用，默认工作目录）
- `compression_level` (number, 可选): 1-9（默认 6；`create`/`append` 时使用，7z 仅 create）
- `password` (string, 可选): 加密/解密密码——zip：create/append 用 AES-256 加密新条目，extract 解密 AES-256 或 ZipCrypto；7z：create 用 AES-256 加密，extract/list 解密头加密档案
- `format` (string, 可选): `auto`（extract/list/append 默认）、`zip`、`7z`、`tar`、`tar.gz`、`tgz`、`tar.zst`、`tar.xz`、`tar.bz2`、`gz`、`xz`、`bz2`、`zst`；create 缺省为 zip
- `include` (array, 可选): 仅解压路径或文件名匹配任一 glob 模式的条目（空 = 全部）
- `exclude` (array, 可选): 创建时跳过匹配任一 glob 模式的文件/目录
- `max_uncompressed` (number, 可选): 覆盖解压后总量上限（默认 1 GB）；create 时作为大小预算
- `max_entries` (number, 可选): 覆盖条目数上限（默认 10000）
- `compression_method` (string, 可选): 仅 zip create：`deflate`（默认）/`zstd`/`bzip2`/`none`（LZMA/Deflate64 在 zip crate 中只读；PPMd 上游可写但本工具不开放）
- `list_limit` (number, 可选): list 返回条目上限（默认 1000；0 = 不限；超出追加截断提示）
- `overwrite` (boolean, 可选): extract 是否覆盖同名文件（默认 true；false 跳过并报告数量）
- `max_compression_ratio` (number, 可选): extract 压缩比门覆盖（默认 100；`0` = 不限比值）。合法高压缩比归档可据此放行；单条大小与总量两道门保持生效
- `timeout_secs` (number, 可选): 操作超时秒数（默认 600；0 = 不限）；超时后操作中止，文件可能不完整

**安全与限制：**
- 解压强制执行 ZIP 炸弹防护（默认：总大小上限 1 GB、单条目上限 100 MB、条目数上限 10,000、压缩比上限 100×），可经 `max_uncompressed`/`max_entries`/`max_compression_ratio` 调整；所有表头级门在写入前预检，被拒归档在目标目录零残留；符号链接/硬链接条目跳过并记录警告
- 路径穿越防护：拒绝 `..`、绝对路径、盘符、反斜杠逃逸；解压目标逐组件校验
- **7z 限制（如实声明）**：创建仅 LZMA2；**不支持 append**；头加密为"尽力而为"——库在压缩后的头不比原始头小 20 字节时写回明文头，**小档案可能保留明文头**（无密码可读条目名/大小；内容仍为 AES-256 加密）；解压使用条目级临时文件 + 成功后原子改名，错密码/损坏不会截断既有文件
- **GBK/非 UTF-8 ZIP 条目名**：按 UTF-8 严格解码 → GBK 解码 → 回退 CP437 三级顺序处理，中文 Windows 的 GBK 名可正确列出与落盘
- **append 密码一致性**：只校验加密位（明文档+密码 / 加密档无密码会被拒绝）；**不校验密码内容是否与既有条目一致**——用错误密码 append 仍会成功并产生各条目密码不同的归档

**示例：**
```json
{"operation": "create", "archive_path": "backup.zip", "source_paths": ["src", "Cargo.toml"]}
{"operation": "create", "archive_path": "backup.tar.gz", "format": "tar.gz", "source_paths": ["src"]}
{"operation": "extract", "archive_path": "backup.7z", "destination": "./extracted", "password": "secret"}
{"operation": "list", "archive_path": "backup.zip", "list_limit": 100}
```

### 差异比较与便签工具

#### Diff
比较文本、文件或目录差异，支持多种输出格式。

**参数：**
- `operation` (string): `"compare_text"`、`"compare_files"`、`"directory_diff"` 或 `"git_diff_file"`
- `old_text` / `new_text` (string, 可选): `compare_text` 时使用
- `old_path` / `new_path` (string, 可选): `compare_files` / `directory_diff` 时使用
- `file_path` (string, 可选): `git_diff_file` 时使用（对比工作区与 HEAD 版本；仓库从目标文件所在目录向上发现，因此工作目录不在仓库内也可用，且不依赖系统 git）
- `output_format` (string, 可选): `"unified"`（标准 `@@` 块，默认）、`"inline_unified"`（紧凑行内）、`"side_by_side"`、`"summary"` 或 `"inline"`
- `context_lines` (number, 可选): 1-20（默认: 3）
- `ignore_whitespace` (boolean, 可选): 忽略全部空白差异——每行的任意空白串（行首/行尾/行内）折叠为单个空格后比较，`a b` 与 `a  b` 视为相同（默认 false）。`summary` 采用互斥口径（Added/Removed 只计纯增/纯删，Modified 计成对修改，三者和 == Total changes）
- `ignore_case` (boolean, 可选): 默认 false
- `max_output_lines` (number, 可选): 默认 500
- `word_level` (boolean, 可选): 启用词级行内高亮（默认: true）

**示例：**
```json
{"operation": "compare_text", "old_text": "foo\nbar", "new_text": "foo\nbaz", "output_format": "unified"}
{"operation": "git_diff_file", "file_path": "src/main.rs"}
```

#### NoteStorage
AI 短期内存便签本。便签仅保存在内存中，30 分钟无操作后自动清空。

**`import` 语义（0.6.0 明确）：导入 = 内容恢复（title/content/tags/category）**——导出 JSON 中的 `id` 与 `created_at`/`updated_at` **不保留**，每条导入便签获得新 id 与当前时间戳；需要身份保持请在应用层按标题/内容自行映射。

**限制：** 最多 100 条便签，每条最多 50000 字符，标题最多 200 字符，最多 10 个标签。

**参数：**
- `operation` (string): `"create"`、`"list"`、`"read"`、`"update"`、`"delete"`、`"search"`、`"append"`、`"export"` 或 `"import"`
- `id` (number, 可选): 便签 ID（`read`/`update`/`delete`/`append` 时使用）
- `title` (string, 可选): `create`/`update` 时使用
- `content` (string, 可选): `create`/`update` 时使用
- `tags` (array, 可选): `create`/`update` 时使用
- `category` (string, 可选): `create`/`update`/`list` 时使用
- `query` (string, 可选): `search` 时使用
- `append_content` (string, 可选): `append` 时使用

**示例：**
```json
{"operation": "create", "title": "用户偏好暗黑模式", "content": "...", "tags": ["偏好"], "category": "用户偏好"}
{"operation": "search", "query": "偏好"}
```

### 开发工具

#### FileStat（已删除）

`FileStat` 已在 **0.6.0 删除**（工具面收敛为 20 个）。其能力迁移到既有工具——原本能做的事没有丢失，但调用方式变了：

| 原 `FileStat` 用法 | 替代方式 |
|---|---|
| `mode="exist"` 存在性检查（以及更早的 `path_exists`） | `Glob`（`max_depth: 1` + `max_entries: 1`）或 `Read`（读取失败会报告路径不存在） |
| 单文件元数据（大小、mtime、权限、编码、行数/字符数） | `Read`——文本模式状态行报告行数、`max_chars`、`end_of_file` 与探测到的编码；OS 级元数据（大小/mtime/权限）经 `Bash`（如 `stat`/`ls -l`）或 `Git` 获取 |
| 办公文件的 `document_stats`（页/幻灯片/表数、图片数、文本字符数） | `Office`——`read_mode="info"` 返回 `{properties, stats{document_type, pages, words, characters, images, sheets}}`（不适用字段为 `null`）；PDF 同样用 `read_mode="info"`（`format="pdf_info"`） |

#### Git
无论是否安装系统 git 都可运行 git 命令。工具内置 libgit2 引擎，因此完整工作流——包括下文的写与网络操作——在未安装 git 的机器上同样可用。

**引擎（`engine`，作用于读操作）：**
- `auto`（默认）：装有系统 git 时走系统 git，否则走内置引擎。CLI 路径未实现的读操作（`tag`、`blame`、`remote`）一律走内置引擎；探测每进程只做一次，失败静默回落。
- `libgit2`：强制内置引擎（任何机器上输出一致）。
- `system`：强制 git CLI；其不能执行的 action 返回 `Action '<x>' is not supported by the system engine…`，不再是「Invalid git action」。
- 写与网络操作一律走内置引擎（显式 `engine="system"` 配写/网络操作时返回明确错误，绝不静默回落）；`options` 透传（附加 git CLI 参数）需要 `engine="system"`，否则返回迁移指引。

**两引擎参数对齐（0.6.0）：** `engine=auto`（默认）在装有系统 git 时走 git CLI，但**结构化参数在两引擎语义一致**：`rev`（log/show/diff 的版本过滤，非法 rev 明确报错而非静默回落 HEAD）、`cached`（`git diff --cached`）、`format`（status porcelain / log oneline|medium）、`stat`、`context_lines`、`max_chars`、`branch all`。`diff` 默认（无 `rev`/`cached`）为 **HEAD↔工作区**（含已暂存改动），与内置引擎和本文档一致；内置引擎的提交时间戳按提交自身时区渲染（如 `+0800`）。**配置视图一致（0.6.0 修复）**：两引擎与用户自己的 `git` 读取同一条配置链（系统级 + 用户级 + 仓库级 gitconfig），因此 `core.autocrlf` 等行尾策略在两侧与 `git diff` 完全一致（修复前内置引擎注入进程级 `GIT_CONFIG_NOSYSTEM=1`、system 引擎对子进程置空 `GIT_CONFIG_GLOBAL/SYSTEM`，会让 CRLF 工作树在 `diff` 里按原始行尾计数）。

**操作全集（20 个）：**
- 读：`status`（`format`：`default` 或 `porcelain`——porcelain 输出 `XY<space>PATH` 行，清洁仓库两引擎均输出 `## clean`；default 形式附分支/上游 ahead-behind 与已暂存/未暂存/未跟踪分组）、`diff`（`rev` 默认 HEAD↔工作区、`cached` 暂存区 vs HEAD、`stat`、`context_lines` 默认 3 / 上限 20、`path`、`max_chars`）、`log`（`rev`、`max_count` 默认 50 / 上限 1000、`format` oneline|medium、`path`；`max_chars` 同样截断其输出）、`show`（`rev`、`stat`、`max_chars`）、`blame`（`file_path` 必需、`rev`、`start_line`/`end_line`）、`branch` 列表（`all` 默认 true，含远程跟踪分支）、`tag` 列表、`remote` 列表。
- 写（需开启）：`init`（`initial_branch`）、`add`（`paths` 和/或 `all`）、`commit`（`message` 必需、`all`、`author_name`/`author_email`）、`branch` 建/删（`name`、`create`、`delete`、`force`、`start_point`）、`tag` 建/删（`name`、`delete`；给 `message` 即附注标签）、`config`（get/set；可写 `user.name`/`user.email`，可读 `core.autocrlf`；仓库级）、`checkout`（`target`、`create`、`start_point`、`force`）、`merge`（`rev`、`sub_action` start|continue|abort、`no_ff`）、`reset`（`rev`、`mode` soft|mixed|hard）、`stash`（`sub_action` list|push|pop|apply|show|drop、`message`、`index`）。
- 网络（需开启）：`clone`（`url`、`dest`、`branch`）、`fetch`（`remote`）、`pull`（`remote`、`branch`、`ff_only`）、`push`（`remote`、`refspecs`、`force`）、`remote` add（`name`、`url`）。

**显式开关（两者默认均为 false）：**
- 写操作：经 `--git-allow-write`、`MCP_GIT_ALLOW_WRITE` 或 `config.json` 中 `"git_allow_write": true` 开启；未开启时返回含这三种开启方式的错误。读操作不受影响。
- 网络操作：经 `--git-allow-network`、`MCP_GIT_ALLOW_NETWORK` 或 `"git_allow_network": true` 开启。`remote` 在添加远端时（`sub_action=add` 或给出 `url`）计为网络操作，列出时计为读操作。

**路径策略：**
- 读操作沿用读类工具规则：`repo_path` 与 `path` 过滤可指向任意位置。
- 写操作：`repo_path`/`paths` 以及由它们发现到的仓库根都必须在工作目录内。
- 网络操作：`clone` 的源可为任意本地路径（只读）；clone 目标、`fetch`/`pull`/`push` 的本地对端、以及本地路径形态的 `remote` add 必须在工作目录内。允许从域外本地路径 clone，但此后对该 `origin` 的 `fetch`/`pull`/`push` 会拒绝并给出指引。

**远端规则：**
- 允许 `https://`；`http://`、`ssh://`、`git://` 一律拒绝并给出说明。
- 每个 https URL 都过 Web 工具同款 SSRF 校验（scheme 白名单 + 拒绝环回/私网/链路本地）。该校验为操作前静态检查——传输库内部的 DNS 解析与重定向无法拦截。
- `git_allowed_hosts`（`--git-allowed-hosts`、`MCP_GIT_ALLOWED_HOSTS`，逗号分隔）：配置后远端主机必须命中列表；未配置 = 不额外限制。校验顺序：scheme → SSRF → 白名单。
- 凭据：https 远端可用 `auth {username, password}`（password = token/PAT）——绝不回显、绝不持久化，也不调用任何 credential helper。URL userinfo（`https://user:token@host/...`）在所有结果与错误中脱敏为 `scheme://[REDACTED]@host`。建议使用最小权限 PAT：MCP 请求体由客户端记录，服务端无法控制。

**超时与卡死护栏：**
- 默认：读 30 s / 写 60 s / 网络 300 s；`timeout_secs` 可覆盖（上限 3600）。超时只保证调用方返回——底层操作可能仍在收尾并持有仓库锁。
- 写/网络调用另有最小卡死护栏：最多允许 3 个已超时却仍在运行的操作；更多写/网络调用最多等 10 s 待其结束，超时即拒绝并给出指引。

**与 git CLI 的行为差异（如实声明）：**
- libgit2 不执行客户端 hooks、外部 diff/merge driver 与 LFS smudge/clean filter（clone 一个 LFS 仓库得到的是指针文件）；行尾策略取自与 git CLI 相同的配置链（系统级/用户级/仓库级 gitconfig，含 Git-for-Windows 常见的系统级 `core.autocrlf=true`），未配置时行尾按原样提交/比较。
- 身份取自仓库/全局配置或 `author_*` 参数；无系统 git 的机器上用 `config`（`user.name`/`user.email`）持久化。
- 两引擎都不改动进程环境，也不屏蔽用户级/系统级 git 配置：内置引擎与 system 引擎和用户自己的 `git` 使用同一条配置链（0.6.0 修复；修复前内置引擎注入进程级 `GIT_CONFIG_NOSYSTEM=1`，Bash/Python 子进程会继承并连带丢失机器级行尾策略，system 引擎则对子进程置空 `GIT_CONFIG_GLOBAL/SYSTEM`，导致 `diff` 与 `git diff` 的插入/删除计数不一致）。
- 空仓库（引擎差异如实声明）：对没有任何提交的仓库执行 `diff cached=true`，内置引擎返回 `Repository has no commits yet; create the first commit first.`，system 引擎按 CLI 语义展示 index vs 空树（无暂存时无输出）；`status` 报告 "no commits yet"。
- `stash` 固定作用于 `stash@{0}`；`index=true` 仅对 `pop`/`apply` 有效（恢复索引），对 `push` 返回拒绝。`pop` 冲突时保留该条目——解决并暂存后用 `drop` 删除。
- `merge` 冲突保留 MERGE_HEAD：用 `commit`（双亲为 HEAD 与 MERGE_HEAD）或 `merge sub_action=continue` 收尾，用 `sub_action=abort` 回滚；无合并进行中调用 continue/abort 返回明确错误。`pull` 冲突同规则。

**示例：**
```json
{"action": "status", "engine": "libgit2"}
{"action": "log", "format": "oneline", "max_count": 10}
{"action": "commit", "message": "fix: typo"}
{"action": "clone", "url": "https://github.com/user/repo.git", "dest": "repo"}
```


### 任务、网络与交互工具

#### Task
统一任务管理，通过 `operation` 参数执行 CRUD 操作。

**参数：**
- `operation` (string): `"create"`、`"list"`、`"get"`、`"update"` 或 `"delete"`

**create 操作：**
- `title` (string): 任务标题（最多 200 字符）
- `description` (string, 可选): 任务描述（最多 5000 字符）
- `priority` (string, 可选): `"low"`、`"medium"`、`"high"`（默认：`"medium"`）
- `tags` (array of strings, 可选): 分类标签

**list 操作：**
- `status` (string, 可选): 按 `"pending"`、`"in_progress"`、`"completed"` 过滤
- `priority_filter` (string, 可选): 按 `"low"`、`"medium"`、`"high"` 过滤
- `tag_filter` (string, 可选): 按单个标签过滤
- `limit` (number, 可选): 最多返回的任务数

**get 操作：**
- `id` (number): 要获取的任务 ID

**update 操作：**
- `id` (number): 任务 ID
- `new_title` (string, 可选): 新标题（最多 200 字符）
- `new_description` (string, 可选): 新描述（最多 5000 字符）
- `new_status` (string, 可选): 新状态（`"pending"`、`"in_progress"`、`"completed"`）
- `new_priority` (string, 可选): 新优先级（`"low"`、`"medium"`、`"high"`）
- `tags` (array of strings, 可选): 整组替换的标签列表
- `add_tags` / `remove_tags` (array of strings, 可选): 要添加/移除的标签（未提供 `tags` 时与当前标签合并；**同一调用内先执行移除、再执行添加**）。标签上限 5 个、每个 50 字符——超限（第 6 个、超长、空标签）与「满 5 个时再添加」均为**显式报错**，不再静默丢弃

**delete 操作：**
- `id` (number): 要删除的任务 ID（每次一个）

**示例：**
```json
{"operation": "create", "title": "实现登录页", "priority": "high", "tags": ["frontend", "auth"]}
{"operation": "list", "status": "pending", "priority_filter": "high", "limit": 10}
{"operation": "get", "id": 1}
{"operation": "update", "id": 1, "new_status": "completed", "add_tags": ["done"]}
{"operation": "delete", "id": 1}
```

#### WebSearch
通过服务端配置的搜索后端搜索网页：默认为 `duckduckgo`（零 Key），可用 `--web-search-provider` 切换为 `moonshot` 远端 API（**任一步失败都会自动回落到 DuckDuckGo**）。返回 JSON 结果（title/url/snippet，后端提供时含可选 `date`/`site_name`），并带 **`provider` 字段标明实际服务的后端**（发生回落时为 `duckduckgo`）——**snippet 是短摘要，不是全文**；需要全文时用 **WebFetch** 只抓取少数关键 URL。引用结果时请标注来源链接 `[title](url)`。`region` 与 `language` 过滤**仅 DuckDuckGo 后端生效**。HTTP 5xx/429 等瞬时失败最多尝试 3 次（重试 2 次，指数退避 1s/2s）；错误带分类前缀（`Search timed out:` / `Search failed (network):` / `Search failed (authentication):` / `Search failed:`），原始信息保留。

**参数：**
- `query` (string): 搜索词（最多 500 字符）
- `num_results` (number, 可选): 返回结果数（1-20，默认：10）
- `region` (string, 可选): 地区代码（如 `"us-en"`、`"cn-zh"`；仅 DuckDuckGo 后端生效）
- `language` (string, 可选): 语言代码（如 `"en"`、`"zh"`；仅 DuckDuckGo 后端生效）

**示例：**
```json
{"query": "Rust MCP server tutorial", "num_results": 5}
```

> **网络与代理**：WebSearch 默认直连 DuckDuckGo。若该连接被阻断或拦截（超时、连接重置、反爬页面），结果可能为空——此时 `note` 字段会追加警告（空结果未经后端确认）。服务器进程遵循标准代理环境变量（`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`，`NO_PROXY` 为例外列表）与 Windows 系统代理设置；请在启动服务器前设置（代理不属于 `config.json` 或 CLI 配置面）。也可改用 Moonshot 后端（`--web-search-provider moonshot` + 下文端点与密钥选项）。

#### WebFetch
抓取公开 http/https URL 的内容，`extract_mode` 可选 text/html/markdown。`text` 模式（默认）下，`text/plain` 与 `text/markdown` 响应**原样返回**（verbatim）；其余页面用 readability 抽取**正文**（去掉导航、侧栏、页脚等噪声），抽取失败时回退为整页纯文本。自动跟随重定向（301/302/303/307/308，最多 5 跳）——**每一跳都按同一套公开地址规则全量重校验、并重新 pinning 后才发出请求**，因此重定向可把 https 降级为 http，但**永远到不了私有、回环或非 http(s) 目标**。仅接受公开 http/https 地址（私有/回环地址拒绝）；需要登录或依赖 JavaScript 的页面可能返回登录页或不完整内容（抽取结果为空时会提示该页可能依赖 JavaScript）；超大页面可能被截断（`max_chars`）或拒绝（50 MB 上限）；超过 8 MB 的页面跳过正文抽取、直接走整页回退。发生重定向且最终地址与请求地址不同时，响应会附带 `final_url`。

**参数：**
- `url` (string): 要抓取的 URL
- `max_chars` (number, 可选): 最大返回字符数（默认：50000，最大：100000）
- `extract_mode` (string, 可选): `"text"`、`"html"` 或 `"markdown"`

**示例：**
```json
{"url": "https://example.com/article", "max_chars": 5000}
```

#### AskUser
通过 MCP elicitation 向用户提问或请求确认。**需要客户端支持 elicitation**：未声明 `elicitation.form` 能力的客户端会立即失败（错误文案会区分该情况）。**默认禁用**（在 `--disable-tools` 默认列表中，且 minimal 预设不含）。

**参数：**
- `question` (string): 要提问的问题（最多 1000 字符）
- `options` (array, 可选): 可选项列表（最多 10 项）
- `timeout_sec` (number, 可选): 超时秒数（默认：120，最大：600）；旧别名 `timeout`
- `default_value` (string, 可选): 用户未响应时返回的默认值

**示例：**
```json
{"question": "是否继续安装？", "options": ["是", "否"], "default_value": "否"}
```

### Notebook 与监控工具

#### NotebookEdit
读取、写入和编辑 Jupyter `.ipynb` 笔记本文件。**read 与 write 均限制在工作目录内**。

**参数：**
- `operation` (string): `"read"`、`"write"`、`"add_cell"`、`"edit_cell"` 或 `"delete_cell"`
- `path` (string): `.ipynb` 文件路径
- `output_format` (string, 可选): `"text"`（默认）或 `"json"`

**read 操作：** 返回笔记本单元格与元数据。

**write 操作：**
- `cells` (array): 单元格对象列表，每项含 `cell_type`（`"code"`/`"markdown"`/`"raw"`）与 `source`（字符串数组）

**add_cell 操作：**
- `cell_content` (string): 单元格源码内容
- `cell_type` (string, 可选): `"code"`（默认）、`"markdown"` 或 `"raw"`；单元格追加到末尾

**edit_cell 操作：**
- `cell_index` (number): 要编辑的单元格索引（0-based）
- `cell_content` (string): 新的单元格源码内容

**delete_cell 操作：**
- `cell_index` (number): 要删除的单元格索引（0-based）

**示例：**
```json
{"operation": "read", "path": "notebook.ipynb"}
```

#### Monitor
监控以 `async=true` 启动的长时间 Bash 命令。操作：stream、wait、signal。Windows 上 `signal`（`terminate`、`kill`、`interrupt`）以 `taskkill /T /F` 强制终止整个进程树——控制台进程无法优雅终止，三个信号名行为一致；未记录进程 ID 或信号名非法时返回错误；对已完成命令的 `signal` 直接报告最终状态、不发送信号。用 `wait` 确认最终状态。

**参数：**
- `command_id` (string): Bash 以 `async=true` 执行时返回的命令 ID（必填）。同步超时转换而来的后台命令同样以此跟踪
- 命令以 `description` 启动时，每次 `wait`/`stream`/`signal` 响应头部都会回显 `description: …`
- `operation` (string, 可选): `"stream"`、`"wait"`（默认）或 `"signal"`。**`stream` 对已结束的命令立即返回**（缓冲输出 + 终态行 `[completed] Command already completed with …`），不再阻塞到调用 timeout；对**运行中**的命令则在 `timeout`（stream 默认 30 s）内持续跟随新输出，超时后返回已缓冲内容并附 `[timeout] Monitor timed out after N lines`（跟随语义，非缺陷）
- `timeout` (number, 可选): 超时秒数（wait 默认 60，stream 默认 30）
- `signal` (string, 可选): `signal` 操作发送的信号：`"terminate"`（默认；SIGTERM）、`"kill"`（SIGKILL）、`"interrupt"`（SIGINT）。Windows 上三值均强制终止进程树（`taskkill /T /F`）；未知值返回错误
- `max_lines` (number, 可选): stream 模式最多返回的输出行数（默认 100）

**示例：**
```json
{"operation": "stream", "command_id": "cmd_abc123"}
```

> **完整输出**：当异步命令输出超过 `max_output_chars` 时，`wait`/`stream` 响应会在命令退出后附 `[Full output saved]` 块（含 `output_path`、`next_step` 与 `cleanup` 提醒）；运行中尚未落盘时不附。

> **命令状态保留期**：命令状态在**最后一次活动后 300 s**由后台周期任务（每 60 s 一次）清理——保留期内 `wait`/`stream`/`signal` 正常；过期后 `wait` 返回 `Command '<id>' has been cleaned up`、`stream`/`signal` 返回 `Command not found: <id>`。全量输出快照另有 30 分钟 TTL（见上）。运行中的命令（含同步超时转换而来的后台命令）不会被清理。

### Office 工具

#### Office
创建、读取和编辑办公文档（DOCX/PPTX/XLSX/PDF/IPYNB）。**默认禁用**（与 AskUser 同批加入 `--disable-tools` 默认列表；minimal/research 预设不含，coding/data_analysis/system_admin/full_power 预设包含）。

**路径策略：** `read` 不受工作目录限制；`create`/`create_from_template` 与全部编辑操作限制在工作目录内（`template_path`、`image_path`、`merge_paths` 与 `blocks`/`elements` 内图片路径的每一项同样受限）。

**operation 全集（27 个）：**
- `read`：提取文本、图片或结构化信息。`read_mode` 按族作用域——docx：`text`（默认）| `with_images` | `images` | `outline` | `comments` | `info` | `paragraph` | `search`；pptx：`text` | `images` | `outline` | `info` | `layouts` | `search`；xlsx/ipynb：`text` | `info`；pdf：`text` | `images` | `info`；doc/ppt/xls 保留旧的 `text`/`images`/`with_images`。`sheet_name` 指定 XLS/XLSX 工作表；`image_dpi`（默认 150）与 `image_format`（png/jpg）控制 PDF/PPTX 页面渲染；`password` 解锁加密 PDF；`page_index` 在 `read_mode="text"` 时只返回该页文本（越界响亮报错，其它 read_mode/族收到它会显式报错）；**`read_mode="images"` 没有单页形态**——多页 PDF 逐页渲染并**全部**回传图像块（该模式拒绝 `page_index`），图像 token/带宽随页数增长。图片交付在 meta 中记录 `delivered_format`，渲染的 PDF 页另记录 `method`（`pdfium`/`poppler`/`embedded_images`）、`fallback_reasons` 与 `image_dpi`；`converted_from` 与 `hint` 仅属 Read 媒体模式。8 MB 门仅作用于渲染页（PDF/PPTX）与经过格式转换路径的图片。
  - `outline`（DOCX）输出标题树（`#`/`##`… + 段落索引 `[pN]` + 样式名）、全段落清单、表清单（`[tN]` 行列数与首行）、图片计数、段落总数与目录域探测；`[pN]`/`[tN]` 可直接用于 `format_options.target_ref.paragraph_index` 与 `set_cell` 的 `table_index`。
  - `outline`（PPTX）逐页输出布局名、形状清单（`shape[N]`，与 `shape_index` 同一寻址顺序）、表格与备注摘要；段落/标题/幻灯片/每页形状清单按 200 条截断并附提示。
  - `comments`（DOCX）列出批注条目（`id`/`author`/`date`/锚定段落/范围文本，范围文本 512 字符截断）——无批注返回 `count: 0`；锚点不是顶层段落时给出 `paragraph_index: null` 与说明。范围配对为**尽力而为**：按嵌套配对（合法 OOXML 前提下成立），未闭合的范围会持续并入后续段落文本（受 512 字符上限约束）。
  - `info`（docx/pptx/xlsx/ipynb）返回 `{properties{title, author, subject, keywords, comments, category, created, modified}, stats{document_type, pages, words, characters, images, sheets}}`——不适用字段为 `null`；PDF 不在此模式覆盖内（用 PDF 的 `info` 模式，`format: "pdf_info"`）。该模式下 `sheet_name` 被忽略（与其它「模式无关参数」的既有惯例一致）。
  - `layouts`（PPTX）输出母版/布局/占位符清单，并列出 `add_slide.layout` 可用的名称集合（deck 自带布局名 + 7 个 crate 预设）。
  - `paragraph`（DOCX）按 `paragraph_index` 读单个段落（与 `outline` 的 `[pN]` 同序），报告文本/样式/标题信息。
  - `search`（DOCX/PPTX）按 `find_text` 匹配，支持 `occurrence`（0=全部，缺省 1）、`match_case`（缺省 false）、`whole_word`（缺省 false），输出 `position`（字符偏移）与 ±40 字符的 `context` 窗口；超过 200 条命中会截断并附说明。
- `create`：新建文档。内容参数按类型选择——DOCX 用 `blocks`（结构化内容：paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code）或 `markdown`（二者互斥，同给报错）；XLSX 用 `sheets` 或 `csv`（二者互斥，同给报错；CSV 支持 `--- Sheet 名 ---` 分隔多表；工作表名预校验：非空、≤31 字符、不含 `* ? : [ ] \ /`、不以撇号开头/结尾、大小写不敏感去重，被拒的创建不留任何残留文件）；PPTX 用 `slides`（每张：`title`/`content`/`layout`（`centeredTitle`/`titleAndContent`/`twoColumn`/`sectionHeader`/`blank`/`titleOnly`/`titleAndBigContent`，缺省 `titleAndContent`）/`elements`（`text_box`/`table`/`chart`/`image`/`shape`/`connector`/`background`）/`notes`；给了 `elements` 时追加在 title/content 之上）；IPYNB 用 `cells`；PDF 用 `markdown`（纯 Rust 管线创建——不需要 LibreOffice/Python；**默认页面为 US Letter 612×792 pt**，`pdfrs` 的 `PageLayout::portrait()` 缺省值，本轮无 A4 需求依据故保持并在此写明）。`file_type` 必填且必须与目标扩展名一致。**拒覆盖**：目标已存在则报错，不会覆盖。DOCX 标题写入真实 Heading1..9 样式（Word 导航窗格/目录可用，读回为 `#` 标题）。
- `create_from_template`：复制模板 DOCX 到目标，再用 `blocks` 或 `markdown` 追加内容（可用 `find_text`/`location` 定位）；模板路径受限；填充失败会删除半成品。
- `replace_text`：文本替换（DOCX/PPTX 文档级，`occurrence` 控制；XLSX 为整表重建式）。PPTX 走幻灯片 XML 就地改写——图片/图表/备注/布局保留，`slide_index` 生效（缺省 = 全部页，给定 = 单页），`preview` 报告各页替换数。
- `insert` / `replace` / `delete`：以 `find_text` + `location`（before/after/replace）编辑 DOCX/PPTX，内容来自 `blocks` 或 `markdown`；`element_type` 供 `delete` 选择元素类型（paragraph/table/image/heading/any）。DOCX 另支持语义块：`location=block_below`（标题下整块）与 `location=block_between`（两锚点之间，配 `end_text`）——整块（段落与表格）重写，不触碰其余内容。
- `insert` / `replace` / `delete` / `format` 另接受 `paragraph_index`（DOCX，与 `outline` 输出的 `[pN]` 同序；与 `find_text` 互斥；`insert` 缺省 `location=after`）；`format` 的 `target=table` + `row_index`/`col_index` 可定点单元格（DOCX 按栅格列解析合并区域并在 preview 报告锚点；PPTX 按行列序寻址 `a:tc`）。
- `format`（**仅 DOCX/PPTX**）：`format_type` 快捷式（DOCX：bold/italic/heading1..6/strikethrough；PPTX：bold/italic/underline/strikethrough/hyperlink）或 `format_options`——DOCX 目标 `text`/`paragraph`/`table`/`document`，PPTX 目标 `text`/`paragraph`/`background`；`target_ref` 以 `paragraph_index`/`table_index`/`char_range` 定点（字符区间按 run 切分，不破坏超链接与图片）。DOCX 表格目标支持合并/底纹/边框/列宽/内边距；document 目标设置页面（纸张/方向/页边距）、页眉/页脚（支持 `{page}`/`{numpages}` 域）与起始页码。PPTX 写入白名单 `rPr`/`pPr` 属性；`background` 设纯色或渐变（显式颜色或 6 个内置方案）。PPTX `format_type="hyperlink"` 设置/删除/列出本页超链接。
- `insert_table`：markdown 表格 → DOCX/PPTX；两者都接受 `table_options`——DOCX：style/header/header_fill/alternating_rows/alternating_fill/border/layout/width/column_widths/align/cell_padding/cell_margins/merge/vertical_align/cell_fill；PPTX：子集 header/header_fill/column_widths/align/vertical_align（显式给出 `column_widths` 时表格 `ext@cx` = 各列宽之和）。PPTX 另接受 `placement` 几何。
- `insert_image`：插入图片。DOCX 用 `image_width`（英寸）或 `image_options{width, height, align, rotation, crop{x,y,width,height}, grayscale}`——变换在**插入时**应用（crop → rotate → grayscale，重编码为 PNG），EMU 几何按变换后像素尺寸计算，源文件从不修改。PPTX 用 `placement{left, top, width, height}`（英寸；未给分量保持固定缺省），并**拒绝** `image_width`/`image_options` 并指向 `placement`。
- `set_cell`：单元格文本替换。DOCX 用 `table_index`/`row_index`/`col_index`/`cell_text`（0-based，越界逐级报错；单元格重写为单段落并保留首段样式）；XLSX 用 `sheet_name`（缺省首表）/`row_index`/`col_index`/`cell_text`。
- `add_slide` / `move_slide` / `set_notes`：既有 PPTX 的结构编辑。`add_slide` 追加或插入一页（`slide_index` = 插入位置，缺省追加）——用 `title`/`content`（与 `create` 的页内容同义）加 `elements`/`layout` 生成新页，或 `source_slide_index` 复制既有页（图片/图表部件随页搬运）；`move_slide` 把 `slide_index` 重排到 `to_index`；`set_notes` 写或清空（`notes: ""`）演讲者备注（**整体替换**该页备注，无追加形态）。`delete` 传 `shape_index`，或 `element_type` + `table_index`，**只删被寻址的形状（表格/图片等），绝不删整页**；删页要用 `delete_slide`。三者均为增量包级改写：未涉及的部件逐字节不变（含 notes/charts/自定义 Override 的 deck 亦保真）。
- `set_properties`：写文档属性——DOCX/PPTX：`properties{title, author, subject, keywords, comments}` 落 `core.xml`、`category` 落 `app.xml`（zip 级单部件改写，其余部件逐字节保留；`author` 同步 `lastModifiedBy`）；**PDF**：`properties{title, author, subject, keywords, creator, producer, creation_date, modification_date}` 写入 PDF Info 字典（两个日期接受 ISO-8601 或 PDF `D:…` 形态；加密输入先解密，输出不加密）。
- `merge_documents`：把 `merge_paths` 中的 DOCX 追加到既有目标 `path`（目标必须已存在）；`page_breaks` 控制每个源前是否插分页（缺省 true）。**样式以首份（目标）为准**；图片重编号（`rIdImageMerge*`）、源列表编号重基、外部超链接重编号；源含字段域（TOC/PAGE 等）时拒绝；源的书签/批注/节属性不迁移，源引用的非基础样式回落 Normal。
- `delete_slide`：按 `slide_index` 删除 PPTX 幻灯片；就地删除该页部件、其 `.rels`、Content-Types Override、`p:sldId` 条目与（未被共享的）notes，**不重编号其余页**；写前做包级引用断言，不一致则报错且零写入。
- `pdf_delete_page` / `pdf_insert_image` / `pdf_insert_text` / `pdf_replace_text` / `pdf_merge` / `pdf_rotate_page` / `pdf_insert_page` / `pdf_move_page` / `pdf_extract_pages`：PDF 编辑，全部支持 `password`。`page_index` 为 0-based 且寻址单页；`pdf_delete_page`/`pdf_extract_pages`/`pdf_move_page` 另接受 `page_indices`（多页），与单页参数互斥；`rotation`（角度）驱动 `pdf_rotate_page`；`pdf_move_page` 用 `to_index` 配 `page_index`（单页）或 `page_indices`（整块按给定顺序移动）；`pdf_delete_page` 拒绝删除最后一页（至少保留 1 页）；`pdf_extract_pages` 要么写单文件（`output_path`），要么按页拆分到目录（`output_dir`，`{stem}_page_{n}.pdf`），且绝不覆盖既有文件；**`pdf_merge` 的 `path` 是基准文档**（必须已存在），`merge_paths` 依序**追加在基准页之后**（结果页数 = 基准页数 + 各源页数，绝不丢弃 `path` 自身页）。`pdf_insert_text` 接受 `position_x`/`position_y`（默认 72/700）、`font_size`（默认 12）、`color`（`"RRGGBB"`）与 `font_file`（限制在工作目录内；仅 TrueType/glyf 轮廓，≤64 MiB），非拉丁文本自动嵌入 CJK 字体子集，缺字时响亮报错。`pdf_replace_text` 在页面字体无法编码替换文本时（子集字体的常见情形）用补充字体改写命中文本段：拉丁文本用页面 base-14 Helvetica，非拉丁文本嵌入系统 CJK 字体子集；两者都不可行时才中止并保持文件零改动（preview 会说明使用了补充字体）。`pdf_insert_image` 接受整数/实数/间接 `/MediaBox`（并支持继承）。渲染页的 meta 不报告耗时；验收中的渲染耗时数字为 **PDFium 已热加载之后**的取值（DLL 每进程只装载一次，首次调用承担装载开销），不构成端到端性能承诺。
- `set_chart_data`（PPTX）：以 `slide_index` + `shape_index` 寻址既有图表，用 `chart_data{categories, series[{name, values, color?}]}` 替换其数据。要求图表类型与系列数/点数一致，`pie`/`doughnut`/`bubble` 仅接受单系列；每个系列名替换该系列的标题/图例文本（以及工作簿表头），可选 color 写入系列填充。全部校验在写入前完成，被拒绝的调用不会改动文件（逐字节不变）。
- `insert` + `location="placeholder"`（PPTX）：用 `element_type`（类型名、`idx=<n>` 或裸序号）填充既有 `p:ph` 占位符，而不是新增文本框；选择器无法命中时返回可用占位符清单。

**限制与如实声明：**
- 内容上限：`markdown`/`csv` 单次最大 100 MB；
- ZIP 防护：DOCX/PPTX/XLSX（ZIP 族）打开前检查解压后总量（上限 500 MB），模板与编辑路径同样适用；
- **XLSX 的 `replace_text`/`set_cell` 为重建式写入（lossy）**：只保留单元格值，公式与格式不保留；含公式的工作簿直接拒绝（"XLSX file contains formulas…"）；xlsx 面**没有** `format`/`insert`/`replace`/`delete`/`insert_table`/`insert_image` 实现（错误信息会点明并指向 `set_cell`）；
- 不支持编辑 `.doc`/`.ppt`/`.xls` 旧格式（请先转换为 .docx/.pptx/.xlsx）；
- **DOCX 编辑往返边界（预存在，如实声明）**：每次 DOCX 编辑都经 `docx-rs` 读→写模型，未建模部件（`word/theme/theme1.xml`、`people.xml` 等）会从编辑产物中丢失；工具写入的样式一律使用显式字体/颜色，不依赖主题资源。图片字节保真已修复，但仍有两项边界：① 不同部件（如页眉与正文）在同一关系 id 下引用**不同图片**时，该歧义 id 不回贴；② 脚注/批注/文本框内的图片不在上游库媒体收集器覆盖面内。
- **PPTX 元素限制**：生成的标题/正文一律为普通文本框（`txBox`，不写母版占位符），大纲视图与占位符继承受限（可用 `insert` + `location="placeholder"` 填充真实占位符）；单页最多一个 `table` 元素与一个 `background` 元素，且 `table` 需 `titleAndContent` 布局并替换该页要点文本；一个 `text_box` 的格式整体应用（不支持段内 run 混排）；渐变仅线性；
- **PPTX 图表（0.6.0 行为变更）**：`legend` 接受 `right`/`left`/`top`/`bottom`/`none`，`data_labels: true` 开启数值标签，`axis_titles{x,y}` 写轴标题（饼/环图无轴，显式报错），`series[].color` 写系列填充；嵌入工作簿改为真实图表数据（不再写静态参照件），系列引用按族分组；**pie/doughnut/bubble 超过一个系列会被拒绝**，不再静默丢弃多余系列；
- **PDF 文本面**：`pdf_insert_text` 与 `pdf_replace_text` 基于 WinAnsi/TrueType——非拉丁文本需要嵌入字体子集（`pdf_insert_text` 自动处理），`pdf_replace_text` 对无法编码的字符串拒绝执行（列出违规字符，文件逐字节不变），CFF/OpenType 轮廓字体（`.otf`）被拒绝。`pdf_insert_text` 整个调用使用同一字体，多行按 1.2× 行距排版，字体文件必须位于工作目录内；
- **`replace` 的内容语义**：不带块位置的 `replace` 会重写段落内容，该段内的超链接与内联图片会随之丢失（需保留时请用 `blocks`/`format`）。**参数作用域**：参数按消费它的 operation 作用域——传给无关 operation（如 `read` 收到 `chart_data`、PPTX 路径收到 `image_options`、`match_case` 出现在 `read_mode="search"` 之外）现在会显式报错，而不是被静默忽略；
- 排版观感（布局、主题、背景渐变方向、超链接点击）未做实机像素级验证（本机无 Office/LibreOffice），实机复验留用户侧。

**示例：**
```json
{"operation": "read", "file_type": "docx", "path": "report.docx", "read_mode": "outline"}
{"operation": "read", "file_type": "xlsx", "path": "data.xlsx", "sheet_name": "Sheet1"}
{"operation": "create", "file_type": "docx", "path": "out.docx", "blocks": [{"type": "heading", "level": 1, "text": "标题"}, {"type": "paragraph", "text": "正文"}]}
{"operation": "create_from_template", "file_type": "docx", "path": "out.docx", "template_path": "tpl.docx", "markdown": "## 追加内容"}
{"operation": "replace_text", "file_type": "docx", "path": "report.docx", "old_string": "旧文本", "new_string": "新文本"}
{"operation": "format", "file_type": "pptx", "path": "deck.pptx", "shape_index": 1, "format_options": {"text": {"bold": true, "size": 20}}}
{"operation": "add_slide", "file_type": "pptx", "path": "deck.pptx", "layout": "titleAndContent", "elements": [{"type": "text_box", "text": "要点", "left": 0.5, "top": 1.5}]}
{"operation": "merge_documents", "file_type": "docx", "path": "main.docx", "merge_paths": ["part1.docx"], "page_breaks": true}
{"operation": "set_cell", "file_type": "docx", "path": "report.docx", "table_index": 0, "row_index": 1, "col_index": 2, "cell_text": "已复核"}
{"operation": "pdf_merge", "file_type": "pdf", "path": "merged.pdf", "merge_paths": ["a.pdf", "b.pdf"]}
```


### PDF 能力与限制

**能力**
- 读取（`read_mode="info"`，`format: "pdf_info"`）返回 `page_count`、`pdf_version`、`encrypted`、标准 Info 字段（title/author/subject/keywords/creator/producer/creation_date/modification_date）以及最多 50 个自定义键（值 512 字符截断，溢出计数记在 `custom_skipped`）。
- 文本提取、页面转图渲染（PDFium → pdftoppm → 内嵌图片提取，meta 记录 `method`/`fallback_reasons`/`image_dpi`）、页面操作（旋转/插入/移动/删除/提取）、Info 写入、带字体子集的文本插入，以及 markdown→PDF 创建。
- **加密**：加密输入按五种状态报告（需口令／口令错误／不支持的 security handler／不支持的版本／加密字典畸形）。给出正确 `password` 会在内存中解密；产物**永不加密**，`pdf_merge` 拒绝加密源。
- 创建为纯 Rust（pdfrs）实现——不需要 LibreOffice 或 Python；CJK 字体走系统探测，也可用 `PDFRS_UNICODE_FONT_PATH`（启动期一次性设置）指定字体文件。无可用字体时，非 ASCII 文档响亮报错而不是产出缺字文档。

**限制（如实声明）**
- 字体子集嵌入每次调用约 8.8 KB 结构开销；单次调用只嵌入一种字体，混排脚本可能需要多次调用。
- 仅支持 TrueType（`glyf`）轮廓；CFF/OpenType 字体（`.otf`、`SourceHanSans*` 等）被拒绝。多字面 TTC 只用第 0 个字面；显式 `font_file` 上限 64 MiB，markdown 图片上限 8 MiB。
- 提取页只物化 `MediaBox`/`CropBox`/`Resources`/`Rotate`；继承的 `BleedBox`/`TrimBox`/`ArtBox`/`UserUnit` 不物化，依赖这些键的页面可能改变语义。
- 提取/拆分绝不覆盖既有文件；`output_path` 与 `output_dir` 互斥。
- Grep 的办公文档文本路径对加密 PDF 返回空文本（不会提示输入口令）——这类文件请用 Office `read`。加密 PDF 的 `read_mode="images"` 会消费 `password`（同样五态报错），`read_mode="text"` 亦需口令。
- macOS 上创建管线可能优先使用系统字体而忽略配置的字体路径（上游查找顺序）；Windows 目标不受影响——该平台属 best-effort。
- **已知上游瑕疵**：自动生成的表格题注可能首字符错编（如 `$able 1.` 而非 `Table 1.`），对生成的题注请保守处理。
- 不支持公钥（证书）加密的 PDF 编辑；只实现标准 `password`（RC4/AES）路径。
- 本轮不做：表单域、注释、书签、签名、OCG 图层、PDF/A，以及写出加密产物。

## 0.6.0 行为变更

本轮只在旧版会「静默做错事」的地方收紧行为。完整清单（同时记入 `CHANGELOG-zh.md`）：

| 领域 | 0.6.0 之前 | 0.6.0 |
|---|---|---|
| PDF 页面操作 | `pdf_insert_text` 把内容写到错误对象（把页码当对象 ID） | 内容写入被寻址的页对象；写前回读自检 |
| `pdf_insert_text` / `pdf_replace_text` | 仅拉丁文本、无字体处理；不可编码字符被写成乱码 | WinAnsi/TrueType 子集嵌入、多行 + 颜色 + 字体文件；替换串不可编码时拒绝并列出违规字符 |
| `set_properties` | 仅 DOCX/PPTX | 支持 PDF Info（日期归一化、加密输入解密、输出不加密） |
| `read`（文本） | 页脚仅部分情况输出；单行超预算回指同一行；`max_chars` 无上限 | 状态行恒输出；超预算单行给出 `[Continue line N with column_offset=C]`；若单行本身就超预算导致本页无内容，则报告该行实际长度；`max_chars` 上限 500000 |
| `read`（编码） | 仅 UTF-8 | BOM/UTF-16 探测 + `[Encoding: …]` 行；非 UTF-8 返回 iconv 指引而非乱码 |
| Bash 超时 | 超时即杀进程 | 同步超时转换为由 Monitor 跟踪的后台命令（保留输出、报告真实退出码）；新增 `description` 与 `disable_timeout` |
| ExecutePython 超时 | `timeout_ms`（毫秒，默认 5000） | `timeout`（秒，默认 30，上限 300）；`timeout_ms` 保留为弃用别名且 `timeout` 优先 |
| ExecutePython 环境 | `os.environ` 写入泄漏到服务器进程；`os.chdir` 改进程 cwd | `os.environ` 为单次调用覆盖层（Windows 下大小写不敏感），`os.chdir` 受解释器工作目录约束——均不触碰服务器进程 |
| ExecutePython 文件系统谓词 | `os.path.*`/`pathlib` 谓词同时绕过包装层与沙箱 | sandbox 模式返回 `False`（无存在性 oracle），fs 模式以解释器工作目录为基准、越界返回 `False`；`os.open`/`pathlib.Path.open` 仍是未包装的已文档化边界 |
| ExecutePython 返回 | 无 `exit_code`、无 `sys.argv`/`stdin`/`__main__` | 真实脚本语义：`sys.argv`、`sys.stdin`、`__main__`/`__file__`、`SystemExit` → `exit_code` |
| Office PPTX 图表 | 嵌入静态参照工作簿；pie/doughnut 静默丢系列；`legend`/`data_labels` 被锁死 | 写入真实数据工作簿、引用按族分组、pie/doughnut/bubble 多系列拒绝、`legend`/`data_labels`/`axis_titles`/系列色可用 |
| Office PPTX `image_width` | 静默忽略 | 显式报错并指向 `placement` |
| Office 参数 | 多条读/编辑路径静默忽略无关参数 | 参数按 operation 作用域，否则显式报错 |
| Office 图表数据更新 | 无更新入口 | `set_chart_data`（同类型/同计数、单系列族强制、全部校验先于写入） |
| 工具面 | 21 个工具（含 `FileStat`） | 20 个——`FileStat` 删除（见上方迁移表） |
| Grep 分页 | 无 `count` 模式；过滤参数只有 `file_pattern` | 新增 `output_mode="count"`（合计为当前页口径）与 `glob`（`file_pattern` 成为弃用别名） |

## 配置说明

### 命令行选项

```bash
./rust-mcp-server [选项]

选项：
      --webui-host <主机>              WebUI 监听地址 [默认：127.0.0.1]
      --webui-port <端口>              WebUI 监听端口 [默认：2233]
      --mcp-host <主机>                MCP 服务监听地址 [默认：127.0.0.1]
      --mcp-port <端口>                MCP 服务监听端口 [默认：3344]
      --max-concurrency <数量>         最大并发调用数 [默认：10]
      --disable-tools <工具列表>       要禁用的工具，逗号分隔
      --working-dir <路径>             文件操作工作目录 [默认：.]
      --log-level <级别>               日志级别：trace、debug、info、warn、error [默认：info]
      --disable-webui                  禁用 WebUI 控制面板
      --preset <预设>                启动时应用的工具预设：minimal/coding/data_analysis/system_admin/research/full_power/none [默认：minimal]
      --system-prompt <提示词>       自定义系统提示词，通过 MCP instructions 传递给 LLM
      --allow-dangerous-commands <ID>  允许的危险命令 ID（1-22；21/22 = PowerShell Remove-Item -Recurse/-Force、Format-Volume/Clear-Disk/diskpart）
      --allowed-hosts <主机列表>       自定义允许的 Host 头，用于 DNS 重绑定保护（逗号分隔）
      --disable-allowed-hosts          禁用 allowed_hosts 检查（不推荐公网部署使用）
      --webui-token <令牌>             用于保护 mutating WebUI 端点的 Bearer Token
      --custom-shell-enabled           允许 Bash 工具使用自定义 shell_path / shell_arg
      --web-search-provider <后端>     Web 搜索后端：duckduckgo（默认，无需 Key）或 moonshot（远端 API，失败自动回落到 DuckDuckGo）[默认：duckduckgo]
      --moonshot-search-url <URL>      Moonshot 兼容搜索端点的完整 URL（POST {"text_query": ...} + Bearer 认证）
      --moonshot-api-key <密钥>        Moonshot API Key（敏感：不写入 config.json、不记录日志、不回显）
  -h, --help                           显示帮助
  -V, --version                        显示版本
```

> **搜索后端凭据提示**：这三个选项对应环境变量 `MCP_WEB_SEARCH_PROVIDER`、`MCP_MOONSHOT_SEARCH_URL`、`MCP_MOONSHOT_API_KEY`——**优先使用环境变量**（`--moonshot-api-key` 会出现在进程列表中）；`--moonshot-search-url` 会写入 `config.json`，**不要在 URL 的查询字符串里夹带凭据**；`--moonshot-api-key` 不会写入 `config.json`（手工写入可被启动时读取，但服务器下次持久化回写时会移除该键，与 `--webui-token` 同行为），也不会出现在日志与工具输出中。

### 环境变量

所有 CLI 选项都可以通过环境变量设置：

```bash
export MCP_WEBUI_PORT=8080
export MCP_MAX_CONCURRENCY=20
export MCP_LOG_LEVEL=debug
export MCP_DISABLE_TOOLS="Bash,SystemInfo"
export MCP_ALLOWED_HOSTS="192.168.1.100,example.com"
export MCP_WEBUI_TOKEN="my-secret-token"
export MCP_MOONSHOT_API_KEY="my-search-key"
./rust-mcp-server
```

### 配置文件

服务器使用可执行文件目录下的 `config.json` 进行持久化。配置从多个来源加载，优先级如下（从高到低）：

1. **CLI 参数** — 显式传入的 flags 始终具有最高优先级
2. **`config.json`** — 若存在则加载，但仅当文件中显式存在某字段时才覆盖低优先级来源
3. **环境变量** — 当 CLI 和 config.json 均未提供该字段时使用
4. **内置默认值** — 最低优先级

- **运行时更改**：通过 WebUI 或 API 进行的工具启用/禁用、预设应用和配置更新会立即持久化到 `config.json`。

您也可以在项目根目录创建 `.env` 文件用于本地开发：

```
MCP_WEBUI_PORT=8080
MCP_MAX_CONCURRENCY=20
MCP_WORKING_DIR=/safe/path
MCP_DISABLE_TOOLS=Write,Bash
```

### Bearer Token 认证

若要保护运行时配置更改，请使用 `--webui-token` 启动服务器：

```bash
./rust-mcp-server --webui-token my-secret-token
```

配置后，**大多数** WebUI 端点需要：

```
Authorization: Bearer my-secret-token
```

以下端点无需认证即可访问：
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

其余端点——包括敏感的 `GET` 端点如 `/api/v1/config`、`/api/v1/system-metrics`、`/api/v1/version`，以及所有 mutating 端点——均需要有效 Token。这可防止未授权用户启用危险工具或更改服务器配置。

## 安全特性

### MCP 端点 CORS

`/mcp` 端点放行 WebUI/MCP 端口的回环来源，外加浏览器对**不透明来源**（`file://` 页面、沙箱 iframe、`data:` 等）发送的字面量 `null`，因此单文件网页可直接调用本服务。`--allowed-origins` / `MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"`（逗号分隔，无 WebUI 字段）可追加**回环**来源——`http(s)://localhost`、`http(s)://127.0.0.1`、`http(s)://[::1]`，端口任意——这正是其它本地端口上的页面所需（例如端口 8080 上的 llama.cpp WebUI）；非回环项忽略并在启动日志告警，且永不输出通配 `*`。预检响应显式列出允许的请求头（`accept`、`authorization`、`content-type`、`mcp-protocol-version`、`mcp-session-id`），因为 `*` 不覆盖 `Authorization`。

配置优先级为 CLI > `config.json` > 环境变量 > 内置默认，且存储值为 `null` 的键视为**未设置**——因此只要存储值为 `null`，`MCP_ALLOWED_ORIGINS` 即生效。服务启动时会把生效值回写进 `config.json`，此后以文件中的具体清单为准；要修改请用 `--allowed-origins` 或直接编辑 `config.json`。

### 工作目录限制

只读文件工具（`Glob`、`Read`、`Grep`）与 `Git` 的读操作以及 **Office 的 `read` 操作**不受工作目录限制。

写操作工具（`Write`、`Edit`、`FileOps`、**Office 的 `create`/`create_from_template` 与编辑操作**、**`Git` 的写/网络操作**——默认关闭，由 `git_allow_write`/`git_allow_network` 门控）以及执行类工具（`Bash`、`ExecutePython`）被限制在配置的工作目录内：

```bash
./rust-mcp-server --working-dir /var/mcp-safe
```

路径穿越尝试（`../`）对受限工具会被阻止。

### 危险命令黑名单

`Bash` 工具默认阻止 22 种危险命令模式：

| ID | 命令 | 描述 |
|----|------|------|
| 1 | rm | 删除文件（Linux） |
| 2 | del | 删除文件（Windows） |
| 3 | format | 格式化磁盘 |
| 4 | mkfs | 创建文件系统 |
| 5 | dd | 磁盘复制 |
| 6 | :(){:|:&};: | Fork 炸弹 |
| 7 | eval | 代码执行 |
| 8 | exec | 进程替换 |
| 9 | system | 系统调用 |
| 10 | shred | 安全删除 |
| 11 | rd /s | 删除目录树（Windows） |
| 12 | format | 格式化磁盘（Windows） |
| 13 | diskpart | 磁盘分区（Windows） |
| 14 | reg | 注册表操作（Windows） |
| 15 | net | 网络/账户管理（Windows） |
| 16 | sc | 服务控制（Windows） |
| 17 | schtasks | 计划任务（Windows） |
| 18 | powercfg | 电源配置（Windows） |
| 19 | bcdedit | 启动配置（Windows） |
| 20 | wevtutil | 事件日志（Windows） |
| 21 | Remove-Item | PowerShell 递归/强制删除（`-Recurse`/`-Force`，与 `rm -rf` 等价） |
| 22 | Format-Volume / Clear-Disk / Initialize-Disk / diskpart | PowerShell 卷/磁盘销毁 |

**允许特定命令：**
```bash
./rust-mcp-server --allow-dangerous-commands 1,3
```

### 两步确认

当检测到危险命令（黑名单命中）或脚本执行模式（脚本启发链命中）时：

1. 首次调用返回安全警告
2. 命令存入待确认列表（5分钟超时）
3. 第二次相同调用执行命令
4. 用户必须通过 AI 助手明确确认

### 命令审查模型

Bash 命令审查基于两条启发式防线——**危险命令黑名单（22 模式）**与**脚本执行启发链**——命中时由两步确认兜底。命令注入模式检测链已按用户批准的决策移除：shell 运算符（`|`、`&&`、`||`、`;`）、命令替换（一般位置的 `$()`、非首位的反引号）与重定向（`<`、`>`）不再触发确认，包含它们的命令普遍直接执行（如 `cat a | grep b`、`echo a && echo b`、`echo $(whoami)`）。

**仍触发两步确认：** ① 黑名单 22 模式命中——命令以黑名单前缀起始（如 `rm -rf /`、`eval $(whoami)`），且检测**感知本次调用的生效 shell**：`shell="powershell"`/`"pwsh"`（或 `shell_path` 指向 PowerShell、`shell_arg=-Command`）时 21/22 两族连**裸 cmdlet**（`Remove-Item -Recurse -Force <dir>`、`Format-Volume`）一起拦截，同名文本在 cmd/sh 下仍只按命令文本匹配、不受影响；② 脚本执行启发链——解释器/脚本文件包装（`sh evil.sh`、`cmd /C evil.bat`、`source file`、`. file`、反引号开头的命令）与规避形态（裸 TAB、宽 Unicode 空白、`$IFS`）。

**已知边界（如实声明）：** 黑名单大多按命令**起始前缀**锚定匹配（少数纯子串模式如 fork 炸弹不受位置限制）。命令串中**非首位**的危险原语——如 `echo ok; rm -rf /`、`cat a | rm -rf /`、`echo $(rm -rf /)`——不会被黑名单拦截，注入确认兜底也已随检测链移除；该暴露为用户批准的设计取舍。缓解恒存：所有命令经 [AUDIT] 审计日志留痕；Bash 默认禁用（minimal 预设不启用、默认 `--disable-tools` 含 Bash）；WebUI 可随时启停工具；`--allow-dangerous-commands` 开启属管理员显式动作。

## 故障排除

### 服务器无法启动

**检查端口占用：**
```bash
# Linux/macOS
lsof -i :2233
lsof -i :3344

# Windows
netstat -ano | findstr :2233
netstat -ano | findstr :3344
```

**更换端口：**
```bash
./rust-mcp-server --webui-port 8080 --mcp-port 9000
```

### 工具无法工作

**检查工具是否启用：**
- 打开 WebUI 确认工具开关为开启状态
- 或通过 API 检查：`GET http://127.0.0.1:2233/api/tools`

**检查工作目录：**
```bash
./rust-mcp-server --working-dir /correct/path
```

### MCP 客户端无法连接

**传输方式：** 仅支持 streamable HTTP（stateless + JSON 响应，单端点 `/mcp`）——不再有传输模式配置项需要检查。

**测试 MCP 端点：**
```bash
# streamable HTTP（唯一传输方式）
curl -X POST http://127.0.0.1:3344/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

**403 Forbidden: Host header is not allowed**

此错误表示 MCP 服务器因 DNS 重绑定保护而拒绝了请求（rmcp v1.5.0+）。

**如果使用 `--mcp-host 0.0.0.0`：** 服务器会自动检测本机网卡 IP。若自动检测失败，可使用以下方式：

```bash
# 选项 1：显式指定允许的 Host
./rust-mcp-server --mcp-host 0.0.0.0 --allowed-hosts 192.168.1.100

# 选项 2：禁用检查（不推荐公网部署使用）
./rust-mcp-server --mcp-host 0.0.0.0 --disable-allowed-hosts
```

### 性能问题

**增加并发数：**
```bash
./rust-mcp-server --max-concurrency 50
```

**监控资源使用：**
```bash
# 通过 WebUI HUD
打开 http://127.0.0.1:2233 查看头部系统指标

# 通过 API
curl http://127.0.0.1:2233/api/system-metrics

# Linux/macOS
top -p $(pgrep rust-mcp-server)

# Windows
tasklist | findstr rust-mcp-server
```

## 获取帮助

- [GitHub Issues](https://github.com/yuunnn-w/Rust-MCP-Server/issues)
- [GitHub Discussions](https://github.com/yuunnn-w/Rust-MCP-Server/discussions)

---

For English version, see [user-guide.md](user-guide.md)
