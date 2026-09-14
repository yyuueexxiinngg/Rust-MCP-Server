# User Guide

## Table of Contents

- [Getting Started](#getting-started)
- [Using WebUI](#using-webui)
- [Tool Reference](#tool-reference)
- [Configuration](#configuration)
- [Security Features](#security-features)
- [Troubleshooting](#troubleshooting)

## Getting Started

### Installation

Download the latest release for your platform from [GitHub Releases](https://github.com/yuunnn-w/Rust-MCP-Server/releases).

Or build from source:
```bash
git clone https://github.com/yuunnn-w/Rust-MCP-Server.git
cd Rust-MCP-Server
./scripts/build-unix.sh  # Linux/macOS
# or
scripts\build-windows.bat  # Windows
```

### First Run

```bash
# Start with default settings
./rust-mcp-server

# Access WebUI
open http://127.0.0.1:2233  # macOS
# or
start http://127.0.0.1:2233  # Windows
```

### Connecting from MCP Client

Configure your MCP client to connect to:
- **HTTP Transport:** `http://127.0.0.1:3344` (streamable HTTP, single endpoint `/mcp`)

> **Note:** The SSE transport was removed in 0.5.0 — only streamable HTTP (stateless + JSON responses) is supported.

Example configuration for Claude Desktop:
```json
{
  "mcpServers": {
    "rust-mcp": {
      "command": "./rust-mcp-server"
    }
  }
}
```

## Using WebUI

### Dashboard Overview

The WebUI provides a Cyberpunk AI Command Center:
- **HUD Header**: Live system metrics (CPU ring gauge, memory bar, total calls, concurrency)
- **Tool Grid**: View and manage all tools with 3D tilt hover effects and neon accent borders
- **Terminal Log Panel**: Bottom panel (collapsed by default) streaming server log lines and SSE events with colored log levels (INFO/WARN/ERROR)
- **Real-time Updates**: SSE-based live status updates for tool calls, concurrency, and MCP service status
- **Animated Background**: Canvas-based perspective grid and floating particle network

### Enabling/Disabling Tools

**Important:** The server starts with the `minimal` preset by default, which enables 7 safe tools including `ExecutePython` (sandboxed, no filesystem access). You can switch presets via the WebUI sidebar or the `--preset` CLI option. Individual tools can still be toggled independently. **`Office` and `AskUser` are disabled by default** (included in the default `--disable-tools` list); enable them in the WebUI or use a preset that includes them.

1. Open WebUI at `http://127.0.0.1:2233`
2. Find the tool card in the grid
3. Toggle the switch on the tool card
4. Changes take effect immediately (no restart needed)

### Tool Presets

The sidebar provides **Tool Presets** for one-click configuration:
- **minimal**: Safe read-only tools + sandboxed Python (7 tools, `ExecutePython` fs=false)
- **coding**: Development-focused tools including file editing, task management, and command execution (18 tools, `ExecutePython` fs=true)
- **data_analysis**: Data analysis tools including Python, Diff, Archive, and web tools (14 tools, `ExecutePython` fs=true)
- **system_admin**: System administration tools including system info, process list, command execution (17 tools, `ExecutePython` fs=true)
- **research**: Research & documentation tools including web search, web fetch, and file reading (9 tools, `ExecutePython` fs=false)
- **full_power**: All 20 tools enabled (`ExecutePython` fs=true)

Click any preset button in the sidebar to apply it. The currently active preset is displayed above the preset grid.

### Batch Actions

Use the **Batch Actions** buttons in the sidebar to quickly:
- **Enable All**: Enable all tools at once
- **Disable All**: Disable all tools at once

### Viewing Tool Statistics

Click on any tool card to see:
- Total call count
- Recent calls (last 15 minutes)
- Usage chart (last 2 hours, 5-minute intervals)
- Recent call timestamps
- Tool description and usage

### Tool Status Indicators

- **Idle**: Tool is available for use
- **Calling...**: Tool is currently being called (stays for 5 seconds after completion)
- **Disabled**: Tool is turned off
- **Dangerous**: Marked with warning icon (requires careful use)

## Tool Reference

### File Operations

#### Glob
List directory contents with tree structure or flat list.

**Parameters:**
- `path` (string): Directory path (required)
- `max_depth` (number, optional): Maximum recursion depth (default: 2, max: 10)
- `include_hidden` (boolean, optional): Include hidden files (default: false)
- `pattern` (string, optional): Glob pattern to filter entries, e.g. `"*.rs"`
- `brief` (boolean, optional): Brief mode — only return name, path, is_dir (default: true)
- `sort_by` (string, optional): Sort by `"name"` (default), `"type"`, `"size"`, `"modified"`
- `offset` (number, optional): Skip the first N matched entries after sorting (default: 0) — combine with `max_entries` to page through large listings; the text footer prints `[Next page: offset=N]` and warns when the listing changed
- `max_entries` (number, optional): Maximum entries returned (default: 500); the traversal cap follows `max_entries + offset`
- `flatten` (boolean, optional): Flat mode — one path per line (default: false; recommended with `output_format: "text"`)
- `output_format` (string, optional): `"text"` (default, plain text) or `"json"` (legacy JSON structure with entries/children and char_count/line_count stats, compat fallback)

**Output forms (text default):**
- `flatten: true`: one path per line (directories end with `/`), ending with `[Summary: N files, M dirs, truncated: true|false]`
- `flatten: false`: two-space indented tree text
- paging: when more entries are available the footer adds `[Next page: offset=N]`; if the listing changed between pages a drift hint is appended (the JSON form carries `offset`/`next_offset`)

**Example:**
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
Copy, move, delete, or rename one or more files concurrently (dangerous).

**Parameters:**
- `operations` (array): List of operations to perform
  - `action` (string): `"copy"`, `"move"`, `"delete"`, or `"rename"`
  - `source` (string): Source file path (required for all actions)
  - `target` (string, optional): Target path (for copy/move) or new name (for rename)
  - `overwrite` (boolean, optional): Overwrite if destination exists (default: false)
- `dry_run` (boolean, optional): Preview operations without executing (default: false)
- `conflict_resolution` (string, optional): `"skip"` (default), `"overwrite"`, or `"rename"`

**Example:**
```json
{
  "operations": [
    {"action": "copy", "source": "a.txt", "target": "b.txt", "overwrite": true}
  ],
  "dry_run": true
}
```

#### Read
Read text files or images with format auto-detection and a mode system.

**Mode System:**
- `auto` (default): Auto-detect text or image and choose the appropriate mode
- `text`: Read as plain text with line numbers, highlighting, character offsets
- `media`: Read image and return base64-encoded image content for vision models (llama.cpp etc.)

**Media mode — three gates:**
1. **Format normalization**: PNG/JPEG/GIF/WebP are returned as-is; BMP/TIFF/ICO are converted to PNG when decodable (the original format is reported in `meta.converted_from`); SVG does not produce an image block — instead an actionable guidance is returned (use `mode="text"` for the source, or convert to PNG first); AVIF/HEIC behave the same (convert to PNG/JPEG with e.g. ImageMagick and retry).
2. **Single-image size gate**: images larger than **8 MB** are rejected before reading/decoding, with a text guidance including the actual size and a suggestion (no image block that the client would certainly drop). Decoding is additionally bounded: images whose decoded buffer would exceed 256 MiB are rejected with actionable text guidance.
3. **meta fields**: the text block accompanying the image contains `delivered_format` (the mime actually delivered), `converted_from` (only when a conversion happened), and `hint` (if the model cannot display images, switch to a vision-capable model or request text output), plus the existing path/filename/mime_type/size_bytes/width/height.

> **Read is text/media only**: office documents (DOC/DOCX/PPT/PPTX/XLS/XLSX/PDF/IPYNB) are handled by the **Office** tool (`operation="read"`). Read returns a migration guidance for those extensions — the wording of the tool description and of this guide is aligned with that boundary.

**Parameters:**
- `path` (string): File path (auto mode)
- `mode` (string, optional): Reading mode (default: `"auto"`)
- `paths` (array, optional): Batch read mode - list of files to read
  - `path` (string): File path
  - `start_line` (number, optional): Start line, **1-based** (1 = first line, default: 1); **negative values read from the end of the file** (e.g. `-100` reads the last 100 lines, abs value capped at 500); negative values cannot be combined with `end_line`/`offset_chars`; `0` is invalid
  - `end_line` (number, optional): End line, **1-based and INCLUSIVE** (the end line is included in the output, default: 500); must be >= `start_line`
  - `offset_chars` (number, optional): Character offset to start reading (alternative to start_line)
  - `column_offset` (number, optional): Zero-based character offset within the first displayed line (forward reads only) — continue a long line that the truncation footer reports as cut; cannot be combined with a negative `start_line` or `offset_chars`
  - `max_chars` (number, optional): Maximum characters to return (default: 15000, **capped at 500000**; a higher request is clamped and the status line reports `[Requested max_chars=N was capped at the 500000-character limit]`)
  - `line_numbers` (boolean, optional): Prefix each line with its 1-based line number (default: true)
  - `highlight_line` (number, optional): Highlight a specific line (1-based, equals the displayed line number) with `>>>` marker
  - `output_format` (string, optional): Output format: `"text"` (default, plain text with footer hints) or `"json"` (legacy JSON structure, compat fallback); not applicable to media mode

> **Migration note**: `start_line`/`end_line` are now 1-based inclusive. Old calls with `start_line: 0` now get an explicit error (use 1 for the first line; negative values read from the end). The default line set of old `(start_line=0, end_line=500)` equals the new default `(start_line=1, end_line=500)`; `highlight_line` is 1-based too (old 4 == new 5); the `line_numbers` default changed from false to true, and passing `false` restores the old behavior.

**Features:**
- Auto-detection of text and image formats
- Mode-based reading with specialized handlers per format
- Image output returns base64-encoded image content for direct vision model consumption via MCP ImageContent
- Media mode: BMP/TIFF/ICO auto-converted to PNG when decodable, SVG/AVIF/HEIC return conversion guidance, single images over 8 MB rejected with guidance
- Batch mode: read multiple text files concurrently
- Text decoding chain: BOM sniffing (UTF-8/UTF-16 LE/BE) → BOM-less UTF-16 heuristic → UTF-8; UTF-16 input is transcoded for display and reported on an `[Encoding: …]` line (with a lossy-transcode warning when applicable), and other encodings (e.g. GBK) return an iconv conversion hint instead of mojibake. The BOM-less heuristic requires NUL padding in every other byte, so a BOM-less UTF-16 file whose bytes are mostly non-ASCII is **not** detected — it falls back to the UTF-8 bucket and is reported as binary/unsupported (never silently mangled)
- The text-mode status line is **always** printed (`[Read: lines A-B of N, max_chars=…, end of file]`); a single line over the budget no longer points back at itself — it prints an explicit `[Continue line N with column_offset=C]` hint, and an empty result caused by one oversized line lists the actual line length
- 15K character default per read (configurable via `max_chars`, hard cap 500000)
- Automatic truncation with precise continuation hints (`start_line`/`offset_chars`, or `column_offset` for a cut line)
- Returns total line/char count per file

**Example:**
```json
// Read an image (vision model)
{
  "path": "photo.bmp",
  "mode": "media"
}

// Batch read text files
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
Write text content to one or more files concurrently (dangerous).

**Parameters:**
- `files` (array): List of files to write
  - `path` (string): File path
  - `content` (string): Content to write
  - `mode` (string, optional): "new" | "append" | "overwrite" (default: "new")

**Features:**
- Plain text file creation with new/append/overwrite modes
- Working directory restriction enforced
- **Plain text only**: Write **refuses to write text to office extensions** (.docx/.pptx/.xlsx/.pdf/.ipynb) and returns a migration guidance pointing at the **Office** tool (`operation="create"`), which prevents silently writing plain text into an office file and corrupting it.
- Legacy parameters (`file_type`, `office_markdown`, `office_csv`, `docx_paragraphs`, `xlsx_sheets`, `pptx_slides`, `ipynb_cells`) have been removed; passing them also returns the migration guidance.

**Example:**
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
      "content": "Log entry\n",
      "mode": "append"
    }
  ]
}
```

#### Grep
Search for keywords in files or directories.

**Parameters:**
- `path` (string): File or directory path
- `pattern` (string): Search keyword or regex
- `glob` (string, optional): Glob pattern to filter files, e.g. `"*.rs"` (`file_pattern` is a deprecated alias; passing both with different values is an error)
- `file_pattern` (string, optional): Deprecated alias of `glob`
- `use_regex` (boolean, optional): Use regex matching (default: false)
- `offset` (number, optional): Pagination offset — matches to skip before applying max_results (default: 0)
- `max_results` (number, optional): Maximum match results to return (default: 20)
- `context_lines` (number, optional): Context lines around each match (default: 3)
- `output_mode` (string, optional): `"detailed"` (default), `"compact"`, `"location"`, `"brief"` (file headers only — a `=== file ===` list without line numbers), or `"count"` (per-file match counts plus a `[Total: N matches in M files]` line; the total covers the current page — use `offset` to page)
- `case_sensitive` (boolean, optional): Case-sensitive matching (default: **true**; set to `false` for case-insensitive)
- `output_format` (string, optional): Output format: `"text"` (default, plain text with summary/pagination hints) or `"json"` (legacy JSON structure, compat fallback)

**Features:**
- Recursive directory search (default depth: 5, max: 10)
- Returns matching content snippets with surrounding context
- Regex and literal keyword support
- Skips binary files and blacklisted directories
- Warns about deeper directories not searched
- Count mode returns `{path}: {n}` lines plus `[Total: N matches in M files]` for the current page
- Compact mode returns `=== file ===` headers with `file:line:matched_text` lines only (no context)
- Location mode returns `=== file ===` headers and a `file: [line1, line2, ...]` number list (minimal token usage)

**Example:**
```json
{
  "path": "/project/src",
  "pattern": "TODO",
  "file_pattern": "*.rs",
  "context_lines": 3,
  "max_results": 10,
  "output_mode": "compact"
}
```

#### Edit
Multi-mode text editing — string replacement, line-based operations, and unified Diff patch. Supports batch operations (applied in input order) and creating new files.

**Parameters:**
- `operations` (array): List of edit operations
  - `path` (string): File path to edit
  - `mode` (string, optional): Edit mode (see below)

**Text Edit Modes:**

`string_replace` mode:
- `old_string` (string): String to find (exact match, can span multiple lines; take it verbatim from the Read output view, LF line endings)
- `new_string` (string): Replacement string
- `occurrence` (number, optional): Which occurrence to replace — `1`=first (default), `2`=second, `0`=replace all

`line_replace` / `insert` / `delete` mode:
- `start_line` (number): Start line (1-based, inclusive; same as Read)
- `end_line` (number): End line (1-based, inclusive; same as Read). Not used for insert.
- `new_string` (string): Content for replacement or insertion

`patch` mode:
- `patch` (string): Unified Diff patch string

**Features:**
- Text modes: string_replace, line_replace, insert, delete, patch — create new files or edit existing
- All modes return operation summary with preview
- Multiple operations in one call run in input order; each operation sees the results of the previous ones
- **Text files only**: editing DOCX/PPTX/XLSX/PDF (insert/replace/delete/format/tables/images/cells/PDF operations) is handled by the **Office** tool; Edit returns a migration guidance (with the suggested operation and file_type) for office extensions. The legacy `office_*` / `pdf_*` modes and the `file_type` parameter have been removed. The batch form edits one or more files per call and applies the operations in input order.

**Examples:**
```json
// Single operation - text edit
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

// Batch operations (applied in input order)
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
      "new_string": "use std::collections::HashMap;"
    }
  ]
}

// Create new file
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

### System Tools

#### Bash
Execute shell commands with security checks (dangerous).

**Parameters:**
- `command` (string): Command to execute
- `cwd` (string, optional): Working directory (default: the server's working directory)
- `working_dir` (string, optional): Alias for the working directory (overrides `cwd` if both are provided)
- `timeout` (number, optional): Timeout in seconds (default: 30, max: 300)
- `env` (object, optional): Environment variables as key-value pairs
- `stdin` (string, optional): Content to pipe to the command's stdin
- `max_output_chars` (number, optional): Maximum characters in output before truncation (default: 50000)
- `async_mode` (boolean, optional): Execute asynchronously and return a `command_id` to poll with the **Monitor** tool (default: false)
- `description` (string, optional): Label for a background command; it is echoed in the async start response and at the top of every Monitor `wait`/`stream`/`signal` response
- `disable_timeout` (boolean, optional): `async_mode` only — apply no process timeout and exempt the state from idle cleanup (useful for persistent watchers)
- `shell` (string, optional): Shell interpreter — `"cmd"` (default Windows), `"powershell"`, `"pwsh"`, `"sh"` (default Unix), `"bash"`, `"zsh"`
- `shell_path` (string, optional): Custom shell executable path (e.g., `C:\Tools\pwh.exe`). Overrides `shell` when provided. Requires `--custom-shell-enabled` / `MCP_CUSTOM_SHELL_ENABLED` to be set.
- `shell_arg` (string, optional): Custom shell argument (e.g., `-Command`, `/C`). Inferred from shell type if not provided.

**Security:**
- Dangerous commands (blacklist hit) require two-step confirmation
- Script execution patterns (heuristic chain hit) require two-step confirmation
- Output is truncated per stream at `max_output_chars` (default: 50000 characters)
- **A synchronous command that hits its timeout is not killed**: it is converted into a background command tracked by Monitor (a `Command exceeded the …s timeout and was converted to a background command …` line is prepended, the output produced before the timeout is preserved, and `Monitor wait` reports the real exit code). `async_mode` commands keep the timeout-kill semantics, and `disable_timeout=true` applies no timeout at all. If the background registry is full the process is killed instead (never left untracked).

**Full output snapshots (sync and async alike):**
- When output exceeds `max_output_chars`, the full output (`STDOUT:` / `STDERR:` sections) is saved to a snapshot file and a `[Full output saved]` block is appended to the response:
  - `output_path`: path of the snapshot file
  - `output_size_bytes`: snapshot size
  - `next_step`: use Read with `start_line`/`end_line` to page through the full log
  - `cleanup`: snapshots live in the **system temp directory** (`%TEMP%\rust-mcp-server-output\`) and are auto-deleted after 30 minutes — **delete it yourself once you have read it**
- With `async_mode=true`, the snapshot is written after the command exits; the Monitor `wait`/`stream` responses carry the same block (nothing is attached while the snapshot does not exist yet)
- A failed save does not affect the command result (only a warning is logged)

**Example:**
```json
{
  "command": "ls -la",
  "cwd": "/home/user",
  "timeout": 30,
  "shell": "bash"
}
```

#### ExecutePython
Execute Python code or a `.py` script in an embedded RustPython interpreter (no CPython dependency).

**Parameters:**
- `code` (string): Python code to execute (max 10,000 characters). Mutually exclusive with `script_path` — providing both is an error, and one of them is required
- `script_path` (string): Path to a `.py` script executed as `__main__` (max 1 MiB, read-only; relative paths resolve against `working_dir`). The file is canonicalized and must be a regular `.py` file; its encoding is detected through BOM → PEP 263 declaration → strict UTF-8 → GB18030, with a structured error (including the first invalid byte offset) when none applies. The script's directory is prepended to `sys.path`
- `args` (array of strings, optional): Becomes `sys.argv[1:]`; `sys.argv[0]` is the script path (script mode) or `"-c"` (code mode)
- `stdin` (string, optional): Content fed to `sys.stdin`; when omitted `sys.stdin` is empty and `input()` raises `EOFError`
- `timeout` (number, optional): Execution timeout in **seconds** (default: 30, clamped to 1–300)
- `timeout_ms` (number, optional): **Deprecated** millisecond alias kept for one release; when both are given `timeout` wins (the alias is converted with `ceil(ms/1000)` and then clamped)
- `working_dir` (string, optional): Interpreter working directory (must stay inside the server working directory). Relative paths and the injected virtual cwd resolve against it; `os.chdir` outside it is rejected with `OSError` and the process cwd is never changed
- `env` (object, optional): Extra environment variables visible to this execution only
- `max_output_chars` (number, optional): Maximum characters kept for `stdout` and `stderr` **each** before truncation (default: 50000; `0` disables truncation)

**Returns:** `mode` (`code`/`script`), `script_path` (script mode only), `result`, `stdout`, `stderr`, `exit_code`, `execution_time_ms`. An uncaught exception is still reported as a tool error with its traceback.

**Runtime semantics:**
- Assign the return value to `__result`; in code mode a trailing expression is also auto-evaluated when `__result` is not set (script mode never auto-evaluates, so a trailing `main()` is not executed twice)
- `__name__ == "__main__"` and `sys.modules["__main__"]` behave like a real script; script mode additionally sets `__file__`
- `SystemExit` is converted into `exit_code` instead of an interpreter error
- `os.environ` is an **interpreter-local overlay** for the duration of the call (case-insensitive lookups on Windows): the server process environment is never modified, and changes do not leak into later calls
- Execution sandboxing and the filesystem boundary are described in the Security Guide (Section 9); in short: sandbox mode blocks the filesystem primitives and returns `False` from the metadata predicates, while filesystem access confines the wrapped entry points to the interpreter working directory

**Bundled libraries:**
- All Python standard library modules plus **48 frozen third-party pure-Python distribution packages** (yaml, bs4/soupsieve, requests/urllib3/httpx, markdown, qrcode, xlrd/xlwt, pyotp, jwt, croniter, arrow, prettytable, unidecode/text-unidecode, certifi, python-dateutil, …) are compiled into the binary — no `pip`, no network, no CPython needed
- In **sandbox** mode every bundled package works except `anyio`, `aiofiles`, `loguru` and `dotenv` (they need real filesystem/subprocess access); with filesystem access enabled all of them are available
- `click`/`typer` are deliberately **not** bundled (the RustPython VM cannot import them on Windows); data-file libraries work through an embedded data table, with the CA bundle materialized to a per-process temp path
- `MCP_PYTHON_NO_SHIM=1` disables the compatibility shim suite (diagnostics only)

**Example:**
```json
{"code": "x = 42\n__result = x * 2"}
{"script_path": "tools/report.py", "args": ["--today"], "stdin": "yes\n", "timeout": 60, "env": {"REPORT_FORMAT": "csv"}}
```

#### SystemInfo
Get comprehensive system information including processes via the `sections` parameter. The **core block (os/cpu/memory/swap/uptime) is always returned** (`system`/`cpu`/`memory` are accepted names for it and act as no-op filters); `sections` only filters the optional heavy blocks (`disks`/`network`/`temperature`/`processes`), so an empty `sections: []` means "core only". **Unknown section names are rejected explicitly with the valid list** (they used to be ignored silently). Omit `sections` to get all sections. Identical calls within a 5-second window are served from a TTL cache to reduce resource usage.

**Returns:**
- OS name, version, detailed version, distribution ID, kernel version, hostname
- CPU architecture, logical count, physical core count, brand, frequency (MHz), usage (%)
- Memory: total, used, free (MB), usage (%)
- Swap: total, used, free (MB), usage (%)
- System uptime (seconds), boot time (Unix timestamp)
- Load average (1min, 5min, 15min) — Unix only
- Disks: name, mount point, file system, type (HDD/SSD), total/available (GB), usage (%), removable, read-only
- Network interfaces: name, MAC address, IP addresses (CIDR), MTU, total received/transmitted (MB)
- Hardware temperature: component label, current/max/critical temperature (°C) where available

> **Platform Note**: On Windows versions older than Windows 10, the `disks`, `network_interfaces`, and `components` fields will be empty arrays to avoid compatibility issues. All other fields (CPU, memory, OS info) remain fully populated.

All floating-point values are rounded to 2 decimal places.

### Utility Tools

### Archive Tools

#### Archive
Create, extract, list, or append archives. All paths are restricted to the working directory.

**Supported formats:**
- **zip**: create/extract/list/append; create methods `deflate` (default)/`zstd`/`bzip2`/`none`; read side supports bzip2/lzma/ppmd/deflate64 methods; AES-256 encryption for create/extract (ZipCrypto decryption also supported)
- **7z**: `list`/`extract`/`create` (create is LZMA2 only, optional AES-256; **append is not supported**)
- **tar** and **tar.gz/tgz/tar.zst/tar.xz/tar.bz2**: create/extract/list/append
- **single-file streams gz/xz/bz2/zst**: create/extract/list (list returns single-stream metadata; the single entry is named after the extracted output — the archive name with its compression suffix stripped; append and encryption unsupported)
- **Not supported**: RAR, ISO, CAB, multi-volume archives, tar-family encryption

**Parameters:**
- `operation` (string): `"create"`, `"extract"`, `"list"`, or `"append"`
- `archive_path` (string): Path to the archive file
- `source_paths` (array, optional): Files/directories to include (for `create`/`append`)
- `destination` (string, optional): Extract destination (for `extract`, defaults to working directory)
- `compression_level` (number, optional): 1-9 (default: 6; for `create`/`append`, 7z: create only)
- `password` (string, optional): Password for encryption/decryption — zip: create/append encrypt new entries with AES-256, extract decrypts AES-256 or ZipCrypto; 7z: create encrypts with AES-256, extract/list decrypt header-encrypted archives
- `format` (string, optional): `auto` (default for extract/list/append), `zip`, `7z`, `tar`, `tar.gz`, `tgz`, `tar.zst`, `tar.xz`, `tar.bz2`, `gz`, `xz`, `bz2`, `zst`; create defaults to zip
- `include` (array, optional): For extract: only extract entries whose path or file name matches one of these glob patterns (empty = all entries)
- `exclude` (array, optional): For create: skip files/directories matching any of these glob patterns
- `max_uncompressed` (number, optional): Override maximum total uncompressed size in bytes (default: 1 GB); for create it is the size budget
- `max_entries` (number, optional): Override maximum entry count (default: 10000)
- `compression_method` (string, optional): zip create only: `deflate` (default)/`zstd`/`bzip2`/`none` (LZMA/Deflate64 are decoding-only in the zip crate; PPMd writing is supported upstream but not exposed by this tool)
- `list_limit` (number, optional): For list: maximum number of entries to return (default: 1000; 0 = unlimited; extra entries are omitted with a truncation notice)
- `overwrite` (boolean, optional): For extract: overwrite existing files (default: true); false skips existing files and reports the count
- `max_compression_ratio` (number, optional): For extract: override the zip compression-ratio gate (default: 100; `0` = no ratio limit). Raise it to extract legitimate archives whose entries exceed the default ratio; the entry-size and total-size gates stay in force
- `timeout_secs` (number, optional): Operation timeout in seconds (default: 600; 0 = no timeout); on timeout the operation is aborted and files may be incomplete

**Security and limitations:**
- Extraction enforces ZIP bomb protection (defaults: max total 1 GB, max entry 100 MB, max 10,000 entries, max compression ratio 100×), adjustable via `max_uncompressed`/`max_entries`/`max_compression_ratio`; all header-level gates run in a pre-flight pass, so a rejected archive leaves no partial output in the destination; symlink/hardlink entries are skipped with warnings
- Path traversal protection: `..`, absolute paths, drive letters, and backslash escapes are rejected; extract destinations are validated component by component
- **7z limitations (stated as-is)**: create is LZMA2 only; **append is not supported**; header encryption is best-effort — the library writes back a plaintext header when the encrypted+compressed header is not at least 20 bytes smaller than the original, so **small archives may keep a plaintext header** (entry names/sizes readable without a password; contents stay AES-256 encrypted); extraction uses per-entry temp files with an atomic rename on success, so a wrong password or corruption never truncates existing files
- **GBK / non-UTF-8 ZIP entry names**: decoded as strict UTF-8 first, then GBK, then falling back to CP437 — GBK names from Chinese Windows are listed and extracted correctly
- **append password consistency**: only the encryption bit is checked (plaintext archive + password / encrypted archive without password are rejected); **the password value is not verified against existing entries** — appending with a wrong password still succeeds and produces an archive whose entries use different passwords

**Example:**
```json
{"operation": "create", "archive_path": "backup.zip", "source_paths": ["src", "Cargo.toml"]}
{"operation": "create", "archive_path": "backup.tar.gz", "format": "tar.gz", "source_paths": ["src"]}
{"operation": "extract", "archive_path": "backup.7z", "destination": "./extracted", "password": "secret"}
{"operation": "list", "archive_path": "backup.zip", "list_limit": 100}
```

### Diff & Note Tools

#### Diff
Compare text, files, or directories with multiple output formats.

**Parameters:**
- `operation` (string): `"compare_text"`, `"compare_files"`, `"directory_diff"`, or `"git_diff_file"`
- `old_text` / `new_text` (string, optional): For `compare_text`
- `old_path` / `new_path` (string, optional): For `compare_files` / `directory_diff`
- `file_path` (string, optional): For `git_diff_file` (compares the working copy vs HEAD; the repository is discovered from the file's own directory, so it works when the working directory is not a repository and needs no system git)
- `output_format` (string, optional): `"unified"` (standard `@@` hunks, default), `"inline_unified"` (compact inline), `"side_by_side"`, `"summary"`, or `"inline"`
- `context_lines` (number, optional): 1-20 (default: 3)
- `ignore_whitespace` (boolean, optional): Ignore all whitespace differences — every whitespace run (leading, trailing and inner) is collapsed to a single space before lines are compared, so `a b` and `a  b` compare equal (default: false). The `summary` format reports mutually exclusive buckets (Added/Removed count pure additions/removals, Modified counts paired changes; the three sum to Total changes)
- `ignore_case` (boolean, optional): Default false
- `max_output_lines` (number, optional): Default 500
- `word_level` (boolean, optional): Enable word-level inline highlighting (default: true)

**Example:**
```json
{"operation": "compare_text", "old_text": "foo\nbar", "new_text": "foo\nbaz", "output_format": "unified"}
{"operation": "git_diff_file", "file_path": "src/main.rs"}
```

#### NoteStorage
AI short-term memory scratchpad with export/import. Notes are stored only in memory and auto-cleared after 30 minutes of inactivity.

**`import` semantics (clarified in 0.6.0)**: an import is a content restore (title/content/tags/category). The `id` and `created_at`/`updated_at` values of the exported JSON are **not** preserved - every imported note gets a fresh id and current timestamps.

**Limits:** Max 100 notes, 50,000 chars per note, 200 chars per title, 10 tags per note.

**Parameters:**
- `operation` (string): `"create"`, `"list"`, `"read"`, `"update"`, `"delete"`, `"search"`, `"append"`, `"export"`, or `"import"`
- `id` (number, optional): Note ID (for `read`/`update`/`delete`/`append`)
- `title` (string, optional): For `create`/`update`
- `content` (string, optional): For `create`/`update`
- `tags` (array, optional): For `create`/`update`
- `category` (string, optional): For `create`/`update`/`list`
- `query` (string, optional): For `search`
- `append_content` (string, optional): For `append`

**Example:**
```json
{"operation": "create", "title": "User prefers dark mode", "content": "...", "tags": ["preference"], "category": "user_prefs"}
{"operation": "search", "query": "preference"}
```

### Development Tools

#### FileStat (removed)

`FileStat` was **removed in 0.6.0** (the tool surface is now 20 tools). Its capabilities moved to existing tools — nothing it did is unavailable, but the call sites changed:

| Former `FileStat` use | Replacement |
|---|---|
| `mode="exist"` existence check (and the even older `path_exists`) | `Glob` (`max_depth: 1`, `max_entries: 1`) or `Read` (a failed read reports the missing path) |
| Single-file metadata (size, mtime, permissions, encoding, line/char counts) | `Read` — the text-mode status line reports line counts, `max_chars`, `end_of_file` and the detected encoding; the OS-level metadata (size/mtime/permissions) is available through `Bash` (e.g. `stat`/`ls -l`) or `Git` |
| `document_stats` for office files (pages/slides/sheets, images, text characters) | `Office` — `read_mode="info"` returns `{properties, stats{document_type, pages, words, characters, images, sheets}}` (unsupported fields are `null`); PDFs use `read_mode="info"` too (`format="pdf_info"`) |

#### Git
Run git commands with or without a system git install. The tool carries a built-in libgit2 engine, so the whole workflow — including the write and network actions below — works on a machine where git is not installed.

**Engine (`engine`, read actions):**
- `auto` (default): use system git when it is installed, otherwise the built-in engine. Read actions the CLI path does not implement (`tag`, `blame`, `remote`) always run on the built-in engine; the probe runs once per process and silently falls back on failure.
- `libgit2`: force the built-in engine (deterministic output on every machine).
- `system`: force the git CLI; an action it cannot run returns `Action '<x>' is not supported by the system engine…` instead of "Invalid git action".
- Write and network actions always run on the built-in engine (an explicit `engine="system"` with a write or network action returns a clear error — it never silently falls back); the `options` passthrough (extra git CLI arguments) requires `engine="system"` and is rejected with a migration message otherwise.
- **Same config view (0.6.0 fix):** both engines read the same config chain as the user's own `git` (system + global + repository gitconfig), so line-ending policy such as `core.autocrlf` is identical on both sides and in `git diff`; neither engine touches the process environment (the built-in engine used to inject a process-wide `GIT_CONFIG_NOSYSTEM=1` — inherited by `Bash`/Python child processes — and the system engine blanked `GIT_CONFIG_GLOBAL/SYSTEM` for its child, which made a CRLF worktree count raw line endings in `diff`).

**Actions (20):**
- Read: `status` (`format`: `default` or `porcelain` — the porcelain form prints `XY<space>PATH` lines and `## clean` for a clean repository on both engines, the default form adds branch/upstream ahead-behind plus staged/unstaged/untracked groups), `diff` (`rev` default HEAD↔worktree, `cached` for staged-vs-HEAD, `stat`, `context_lines` default 3 / max 20, `path`, `max_chars`), `log` (`rev`, `max_count` default 50 / max 1000, `format` oneline|medium, `path`; `max_chars` also caps its output), `show` (`rev`, `stat`, `max_chars`), `blame` (`file_path` required, `rev`, `start_line`/`end_line`), `branch` list (`all` default true includes remote-tracking branches), `tag` list, `remote` list.
- Write (opt-in): `init` (`initial_branch`), `add` (`paths` and/or `all`), `commit` (`message` required, `all`, `author_name`/`author_email`), `branch` create/delete (`name`, `create`, `delete`, `force`, `start_point`), `tag` create/delete (`name`, `delete`; a `message` makes an annotated tag), `config` (get/set; writable keys `user.name`/`user.email`, readable `core.autocrlf`; repository-level), `checkout` (`target`, `create`, `start_point`, `force`), `merge` (`rev`, `sub_action` start|continue|abort, `no_ff`), `reset` (`rev`, `mode` soft|mixed|hard), `stash` (`sub_action` list|push|pop|apply|show|drop, `message`, `index`).
- Network (opt-in): `clone` (`url`, `dest`, `branch`), `fetch` (`remote`), `pull` (`remote`, `branch`, `ff_only`), `push` (`remote`, `refspecs`, `force`), `remote` add (`name`, `url`).

**Opt-in gates (both default false):**
- Write actions: enable with `--git-allow-write`, `MCP_GIT_ALLOW_WRITE`, or `"git_allow_write": true` in `config.json`; while disabled they return an error naming those three switches. Read actions are unaffected.
- Network actions: enable with `--git-allow-network`, `MCP_GIT_ALLOW_NETWORK`, or `"git_allow_network": true`. `remote` counts as a network action when it adds a remote (`sub_action=add` or `url` given) and as a read action when it lists.

**Paths:**
- Read actions keep the read-tool rule: `repo_path` and `path` filters may point anywhere.
- Write actions: `repo_path`/`paths` — and the repository root discovered from them — must be inside the working directory.
- Network actions: `clone` sources may be any local path (read-only); the clone destination, `fetch`/`pull`/`push` local endpoints, and local-path `remote` add URLs must be inside the working directory. Cloning from an outside local path is allowed, but later `fetch`/`pull`/`push` against that `origin` are rejected with guidance.

**Remote rules:**
- `https://` is allowed; `http://`, `ssh://` and `git://` are rejected with an explanation.
- Every https URL passes the Web tools' SSRF check (scheme allow-list plus loopback/private/link-local rejection). It is a static pre-flight check — DNS resolution and redirects inside the transfer library cannot be intercepted.
- `git_allowed_hosts` (`--git-allowed-hosts`, `MCP_GIT_ALLOWED_HOSTS`, comma-separated): when set, the remote host must be on the list; unset = no extra host restriction. Check order: scheme → SSRF → allow-list.
- Credentials: `auth {username, password}` (password = token/PAT) for https remotes — never echoed, never persisted, and no credential helper is invoked. URL userinfo (`https://user:token@host/...`) is redacted to `scheme://[REDACTED]@host` in every result and error. Prefer a least-privilege PAT: MCP request bodies are logged by the client, which the server cannot control.

**Timeouts and the stuck-task guard:**
- Defaults: 30 s read / 60 s write / 300 s network; `timeout_secs` overrides (max 3600). A timeout only unblocks the caller — the underlying operation may still be finishing and can hold the repository lock.
- Write/network calls take a minimal stuck-task guard: at most 3 operations that outlived their timeout may still be running; further write/network calls wait up to 10 s for one to finish and are then refused with guidance.

**Behaviour differences vs the git CLI (stated as-is):**
- libgit2 does not execute client-side hooks, external diff/merge drivers, or LFS smudge/clean filters (a cloned LFS repository yields pointer files); the line-ending policy comes from the same config chain as the git CLI (system/global/repository gitconfig, including the system-level `core.autocrlf=true` common on Git for Windows), and line endings are committed/compared as-is when nothing is configured.
- Identity comes from repository/global config or the `author_*` parameters; on a machine without a system git, persist it with `config` (`user.name`/`user.email`).
- Neither engine touches the process environment or hides user/system git configuration: the built-in engine, the system engine and the user's own `git` read the same config chain (0.6.0 fix; previously the built-in engine injected a process-wide `GIT_CONFIG_NOSYSTEM=1` — inherited by `Bash`/Python child processes, taking the machine-level line-ending policy with it — and the system engine blanked `GIT_CONFIG_GLOBAL/SYSTEM` for its child, so `diff` disagreed with `git diff`).
- Empty repositories (engine difference, stated as-is): `diff cached=true` on a repository with no commits returns `Repository has no commits yet; create the first commit first.` on the built-in engine, while the system engine follows the CLI semantics and shows index vs an empty tree (no output when nothing is staged); `status` reports "no commits yet".
- `stash` always operates on `stash@{0}`; `index=true` is only valid for `pop`/`apply` (reinstate the index) and is rejected for `push`. A conflicted `pop` keeps the stash entry — resolve, stage, then `drop` it.
- `merge` conflicts keep MERGE_HEAD: finish with `commit` (its parents are HEAD and MERGE_HEAD) or `merge sub_action=continue`, or roll back with `sub_action=abort`; continue/abort with no merge in progress returns an explicit error. `pull` conflicts follow the same rules.

**Example:**
```json
{"action": "status", "engine": "libgit2"}
{"action": "log", "format": "oneline", "max_count": 10}
{"action": "commit", "message": "fix: typo"}
{"action": "clone", "url": "https://github.com/user/repo.git", "dest": "repo"}
```

### Task, Web & Interaction Tools

#### Task
Unified task management with CRUD operations via `operation` parameter.

**Parameters:**
- `operation` (string): `"create"`, `"list"`, `"get"`, `"update"`, or `"delete"`

**create operation:**
- `title` (string): Task title (max 200 characters)
- `description` (string, optional): Task description (max 5000 characters)
- `priority` (string, optional): `"low"`, `"medium"`, `"high"` (default: `"medium"`)
- `tags` (array of strings, optional): Tags for categorization (max 5, each max 50 characters; over-limit input is an explicit error)

**list operation:**
- `status` (string, optional): Filter by `"pending"`, `"in_progress"`, `"completed"`
- `priority_filter` (string, optional): Filter by `"low"`, `"medium"`, `"high"`
- `tag_filter` (string, optional): Filter by a single tag
- `limit` (number, optional): Maximum number of tasks to return

**get operation:**
- `id` (number): Task ID to retrieve

**update operation:**
- `id` (number): Task ID
- `new_title` (string, optional): New title (max 200 chars)
- `new_description` (string, optional): New description (max 5000 chars)
- `new_status` (string, optional): New status (`"pending"`, `"in_progress"`, `"completed"`)
- `new_priority` (string, optional): New priority (`"low"`, `"medium"`, `"high"`)
- `tags` (array of strings, optional): Full replacement tag list
- `add_tags` / `remove_tags` (array of strings, optional): Tags to add/remove (merged with the current tags when `tags` is not provided; **removals are applied before additions**). Tag limits are 5 tags per task and 50 characters per tag: over-limit input, an empty tag, and an `add_tags` overflow on a full task are **explicit errors** instead of silent drops

**delete operation:**
- `id` (number): Task ID to delete (one task per call)

**Examples:**
```json
{"operation": "create", "title": "Implement login page", "priority": "high", "tags": ["frontend", "auth"]}
{"operation": "list", "status": "pending", "priority_filter": "high", "limit": 10}
{"operation": "get", "id": 1}
{"operation": "update", "id": 1, "new_status": "completed", "add_tags": ["done"]}
{"operation": "delete", "id": 1}
```

#### WebSearch
Search the web through the configured backend: `duckduckgo` by default (no API key), or `moonshot` (remote API, enabled with `--web-search-provider`; **any failure falls back to DuckDuckGo automatically**). Returns JSON results (title/url/snippet, plus optional `date`/`site_name` when the backend provides them) with a **`provider` field naming the backend that actually served the results** (`duckduckgo` when a fallback occurred) — **snippets are short summaries, not full page content**; to read a full page, call WebFetch on the few URLs you actually need. When you rely on a result, cite it inline as a markdown link `[title](url)`. The `region` and `language` filters apply to the **DuckDuckGo backend only**. Transient failures (HTTP 5xx or 429) are attempted up to 3 times in total (2 retries) with exponential backoff (1 s, 2 s); errors carry a classification prefix (`Search timed out:` / `Search failed (network):` / `Search failed (authentication):` / `Search failed:`) while the original message is preserved.

**Parameters:**
- `query` (string): Search query (max 500 chars)
- `num_results` (number, optional): Number of results (1-20, default: 10)
- `region` (string, optional): Region code (e.g., `"us-en"`, `"cn-zh"`; DuckDuckGo backend only)
- `language` (string, optional): Language code (e.g., `"en"`, `"zh"`; DuckDuckGo backend only)

**Example:**
```json
{"query": "Rust MCP server tutorial", "num_results": 5}
```

> **Network access & proxy**: WebSearch connects to DuckDuckGo directly by default. Where that connection is blocked or challenged (timeouts, connection resets, anti-bot pages), results can come back empty — the `note` field now adds a warning when an empty page was not confirmed by the backend. The server process honors the standard proxy environment variables (`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`, with `NO_PROXY` exceptions) and the Windows system proxy setting; set them for the server process before starting it (proxy configuration is not part of `config.json` or the CLI). Alternatively, switch to the Moonshot backend (`--web-search-provider moonshot` with the endpoint and key options below).

#### WebFetch
Fetch content from a public http/https URL with `extract_mode` (text/html/markdown). In `text` mode (default), `text/plain` and `text/markdown` responses are returned **verbatim**; other pages are reduced to their main article text with readability (navigation, sidebars and footers removed), falling back to a whole-page plain-text rendition when no article is found. Redirects (301/302/303/307/308) are followed for up to 5 hops — **every hop is re-validated against the same public-address rules and re-pinned before the request is sent**, so a redirect may downgrade https to http but can **never** reach a private, loopback, or non-http(s) target. Only public http/https addresses are accepted (private/loopback rejected); pages behind a login or requiring JavaScript may return a login page or incomplete content (an empty extraction result reports that the page may require JavaScript); very large pages may be truncated (`max_chars`) or rejected (50 MB limit), and pages above 8 MB skip article extraction (the whole-page fallback then applies). The response reports the final URL as `final_url` when redirects lead to a different address.

**Parameters:**
- `url` (string): URL to fetch
- `max_chars` (number, optional): Maximum response characters (default: 50000, max: 100000)
- `extract_mode` (string, optional): `"text"`, `"html"`, or `"markdown"`

**Example:**
```json
{"url": "https://example.com/article", "max_chars": 5000}
```

#### AskUser
Prompt the user for input or confirmation via MCP elicitation. **Requires client elicitation support**: clients that do not declare the `elicitation.form` capability fail immediately (the error message distinguishes this case). **Disabled by default** (included in the default `--disable-tools` list and excluded from the minimal preset).

**Parameters:**
- `question` (string): Question to ask the user (max 1000 chars)
- `options` (array, optional): Optional list of choices (max 10)
- `timeout_sec` (number, optional): Timeout in seconds (default: 120, max: 600); legacy alias `timeout`
- `default_value` (string, optional): Default value returned when the user does not respond

**Example:**
```json
{"question": "Proceed with the installation?", "options": ["Yes", "No"], "default_value": "No"}
```

### Notebook & Monitoring Tools

#### NotebookEdit
Read, write, and edit Jupyter .ipynb notebook files. Both read and write operations are sandboxed to the working directory.

**Parameters:**
- `operation` (string): `"read"`, `"write"`, `"add_cell"`, `"edit_cell"`, or `"delete_cell"`
- `path` (string): Path to the .ipynb file
- `output_format` (string, optional): `"text"` (default) or `"json"`

**read operation:** Returns notebook cells and metadata.

**write operation:**
- `cells` (array): List of cell objects, each with `cell_type` (`"code"`/`"markdown"`/`"raw"`) and `source` (array of strings)

**add_cell operation:**
- `cell_content` (string): Cell source content
- `cell_type` (string, optional): `"code"` (default), `"markdown"`, or `"raw"`; the cell is appended at the end

**edit_cell operation:**
- `cell_index` (number): Cell index to edit (0-based)
- `cell_content` (string): New cell source content

**delete_cell operation:**
- `cell_index` (number): Cell index to delete (0-based)

**Example:**
```json
{"operation": "read", "path": "notebook.ipynb"}
```

#### Monitor
Monitor long-running Bash commands started with `async=true`. Operations: stream, wait, signal. On Windows a `signal` (`terminate`, `kill`, or `interrupt`) force-terminates the process tree with `taskkill /T /F` — console processes cannot be stopped gracefully, so all three signal names behave the same; the call fails with an error when no process id was recorded or the signal name is unknown, and signalling a command that has already completed reports its final state without sending a signal. Use `wait` to confirm the final state.

**Parameters:**
- `command_id` (string): Command ID returned by Bash when executed with `async=true` (required). Commands started through a converted synchronous timeout are tracked the same way
- When the command was started with a `description`, every `wait`/`stream`/`signal` response echoes `description: …` at the top
- `operation` (string, optional): `"stream"`, `"wait"` (default), or `"signal"`. **`stream` returns immediately for a finished command** (buffered output plus a `[completed] Command already completed with ...` terminal line) instead of blocking until the caller timeout; for a **running** command it follows new output until its `timeout` (30 s by default for stream) and then returns the buffered lines with a `[timeout] Monitor timed out after N lines` footer (follow semantics, not a defect).
- `timeout` (number, optional): Timeout in seconds (default: 60 for wait, 30 for stream)
- `signal` (string, optional): Signal to send for `signal`: `"terminate"` (default; SIGTERM), `"kill"` (SIGKILL), or `"interrupt"` (SIGINT). On Windows all three force-terminate the process tree (`taskkill /T /F`); unknown values return an error
- `max_lines` (number, optional): Maximum output lines to return in stream mode (default: 100)

**Example:**
```json
{"operation": "stream", "command_id": "cmd_abc123"}
```

> **Full output**: when an async command's output exceeds `max_output_chars`, the `wait`/`stream` responses carry a `[Full output saved]` block after the command exits (with `output_path`, `next_step`, and a `cleanup` reminder); nothing is attached while the snapshot does not exist yet.

> **Command-state retention**: a command's state is purged **300 s after its last activity** by a periodic background task (every 60 s) — `wait`/`stream`/`signal` work throughout that window; afterwards `wait` answers `Command '<id>' has been cleaned up` and `stream`/`signal` answer `Command not found: <id>`. Full-output snapshots have their own 30-minute TTL (above). Running commands (including those converted from a synchronous timeout) are never collected.

### Office Tools

#### Office
Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). **Disabled by default** (included in the default `--disable-tools` list alongside AskUser; not included in the minimal/research presets, included in coding/data_analysis/system_admin/full_power).

**Path policy:** `read` is not restricted to the working directory; `create`/`create_from_template` and all edit operations are restricted (each item of `template_path`, `image_path`, `merge_paths`, and image paths inside `blocks`/`elements` is restricted as well).

**Operations (27):**
- `read`: extract text, images, or structured information. `read_mode` is scoped per family — docx: `text` (default) | `with_images` | `images` | `outline` | `comments` | `info` | `paragraph` | `search`; pptx: `text` | `images` | `outline` | `info` | `layouts` | `search`; xlsx/ipynb: `text` | `info`; pdf: `text` | `images` | `info`; doc/ppt/xls keep the legacy `text`/`images`/`with_images` set. `sheet_name` selects an XLS/XLSX worksheet; `image_dpi` (default 150) and `image_format` (png/jpg) control PDF/PPTX page rendering; `password` unlocks encrypted PDFs, and `page_index` with `read_mode="text"` returns just that page (an out-of-range value fails loudly; any other read_mode or family rejects the parameter explicitly); **`read_mode="images"` has no single-page form** — a multi-page PDF is rendered page by page and **every** page is returned as an image block (that mode rejects `page_index`), so image tokens and bandwidth scale with the page count. Image delivery reports `delivered_format` and — for rendered PDF pages — `method` (`pdfium`/`poppler`/`embedded_images`), `fallback_reasons` and `image_dpi` in the meta; `converted_from` and `hint` are exclusive to Read media mode. The 8 MB gate applies to rendered pages (PDF/PPTX) and to images that go through the format-conversion path.
  - `outline` (DOCX) prints the heading tree (`#`/`##`… with paragraph indices `[pN]` and style names), the full paragraph list, table indices (`[tN]` with dimensions and first row), image count, paragraph total, and TOC-field detection; `[pN]`/`[tN]` are accepted by `format_options.target_ref.paragraph_index` and by `set_cell`'s `table_index`.
  - `outline` (PPTX) prints per slide: layout name, shape list (`shape[N]`, the same addressing order as `shape_index`), tables, and a notes summary; paragraph/heading/slide/per-page shape lists are capped at 200 entries with a truncation hint.
  - `comments` (DOCX) lists comment entries (`id`/`author`/`date`/anchor paragraph/range text, truncated at 512 characters) — an empty document returns `count: 0`, and comments whose anchor is not a top-level paragraph are reported with `paragraph_index: null` plus a note. Range pairing is best-effort: ranges are matched by nesting (a legal-OOXML assumption), and an unclosed range keeps accumulating the following paragraphs' text (bounded by the 512-character cap).
  - `info` (docx/pptx/xlsx/ipynb) returns `{properties{title, author, subject, keywords, comments, category, created, modified}, stats{document_type, pages, words, characters, images, sheets}}` — fields that do not apply are `null`, and PDFs are not covered (they use the PDF `info` mode, `format: "pdf_info"`). `sheet_name` is ignored under this mode (same convention as the other mode-independent read parameters).
  - `layouts` (PPTX) prints the master/layout/placeholder inventory and ends with the `add_slide.layout` name set (deck layout names plus the seven crate presets).
  - `paragraph` (DOCX) reads one paragraph by `paragraph_index` (same order as `outline`'s `[pN]`) and reports its text/style/heading facts.
  - `search` (DOCX/PPTX) matches `find_text` with `occurrence` (0 = all, default 1), `match_case` (default false) and `whole_word` (default false), reporting `position` (character offset) and a ±40-character `context` window; results over 200 matches are truncated with a note.
- `create`: build a new document. Content parameters by type — DOCX: `blocks` (structured content: paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code) or `markdown` (mutually exclusive; providing both is an error); XLSX: `sheets` or `csv` (mutually exclusive - passing both is an error; CSV supports `--- Sheet name ---` separators for multiple sheets; sheet names are pre-validated: non-empty, at most 31 characters, no `* ? : [ ] \ /`, no leading/trailing apostrophe, case-insensitive uniqueness - a rejected creation leaves no file behind); PPTX: `slides` (each slide may set `title`/`content`/`layout`: `centeredTitle`/`titleAndContent`/`twoColumn`/`sectionHeader`/`blank`/`titleOnly`/`titleAndBigContent`, default `titleAndContent`; `elements`: `text_box`/`table`/`chart`/`image`/`shape`/`connector`/`background`; and `notes`; given `elements` are appended on top of title/content); IPYNB: `cells`; PDF: `markdown` (built by a pure-Rust pipeline — no LibreOffice/Python required; the **default page size is US Letter 612x792 pt**, the `pdfrs` `PageLayout::portrait()` default, documented here because this round has no A4 requirement). `file_type` is required and must match the target extension. **Refuses to overwrite**: an existing target is an error. DOCX headings are written with real Heading 1..9 styles (Word navigation pane/TOC work; read-back shows `#` headings).
- `create_from_template`: copy a template DOCX to the target, then append `blocks` or `markdown` content (optionally positioned with `find_text`/`location`); the template path is restricted; a failed fill removes the half-written target.
- `replace_text`: text replacement (document-level for DOCX/PPTX with `occurrence`; whole-sheet rebuild for XLSX). PPTX rewrites the slide XML in place — images/charts/notes/layouts are preserved, `slide_index` takes effect (omitted = all slides, given = one slide), and `preview` reports per-slide replacement counts.
- `insert` / `replace` / `delete`: edit DOCX/PPTX with `find_text` + `location` (before/after/replace), content from `blocks` or `markdown`; `element_type` selects the element type for `delete` (paragraph/table/image/heading/any). DOCX additionally supports semantic blocks: `location=block_below` (the whole block below a heading) and `location=block_between` (between two anchors, with `end_text`) — the block (paragraphs and tables) is rewritten without touching the rest of the document.
- `insert` / `replace` / `delete` / `format` additionally accept `paragraph_index` (DOCX, the same index `outline` prints as `[pN]`; mutually exclusive with `find_text`; `insert` defaults to `location=after`), and `format` with `target=table` + `row_index`/`col_index` addresses a cell (DOCX resolves merged regions by grid column and reports the anchor in the preview; PPTX addresses `a:tc` in row-major order).
- `format` (**DOCX/PPTX only**): the `format_type` shortcut (DOCX: bold/italic/heading1..6/strikethrough; PPTX: bold/italic/underline/strikethrough/hyperlink) or `format_options` — DOCX targets `text`/`paragraph`/`table`/`document`, PPTX targets `text`/`paragraph`/`background`; `target_ref` addresses a `paragraph_index`/`table_index`/`char_range` (character ranges split runs and keep hyperlinks/images intact). The DOCX table target applies merge/shading/borders/column widths/padding; the document target sets page size/orientation/margins, header/footer (with `{page}`/`{numpages}` fields), and page-number start. PPTX writes whitelisted `rPr`/`pPr` attributes; `background` applies a solid colour or a gradient (explicit colours or one of the six built-in schemes). PPTX `format_type="hyperlink"` sets/removes/lists the page's hyperlinks.
- `insert_table`: markdown table into DOCX/PPTX; both accept `table_options` — DOCX: style/header/header_fill/alternating_rows/alternating_fill/border/layout/width/column_widths/align/cell_padding/cell_margins/merge/vertical_align/cell_fill, PPTX: the subset header/header_fill/column_widths/align/vertical_align (with explicit `column_widths` the table `ext@cx` is the sum of the column widths). PPTX also accepts `placement` geometry.
- `insert_image`: insert an image. DOCX uses `image_width` (inches) or `image_options{width, height, align, rotation, crop{x,y,width,height}, grayscale}` — the transform is applied **at insertion time** (crop → rotate → grayscale, re-encoded as PNG), the EMU geometry follows the transformed pixel size, and the source file is never modified. PPTX uses `placement{left, top, width, height}` (inches; omitted values keep the fixed defaults) and **rejects** `image_width`/`image_options` with guidance pointing at `placement`.
- `set_cell`: cell text replacement. DOCX uses `table_index`/`row_index`/`col_index`/`cell_text` (0-based, out-of-range reported level by level; the cell is rewritten as a single paragraph keeping the first paragraph's style); XLSX uses `sheet_name` (first sheet if omitted)/`row_index`/`col_index`/`cell_text`.
- `add_slide` / `move_slide` / `set_notes`: structure editing on an existing PPTX deck. `add_slide` appends or inserts a slide (`slide_index` = insert position, default append) — either generated from `title`/`content` (the same page content `create` takes) plus `elements`/`layout`, or copied from an existing slide (`source_slide_index`; images/charts are carried over with their parts); `move_slide` moves `slide_index` to `to_index`; `set_notes` writes or clears (`notes: ""`) speaker notes and **replaces the whole notes text** (there is no append form). `delete` with `shape_index`, or with `element_type` + `table_index`, **removes only the addressed shape (table/image/...) and never the slide**; use `delete_slide` to remove a page. All three are incremental package rewrites: every part they do not touch stays byte-identical (decks carrying notes/charts/custom Overrides included).
- `set_properties`: write document properties — DOCX/PPTX: `properties{title, author, subject, keywords, comments}` land in `core.xml` and `category` in `app.xml` (a zip-level single-part rewrite leaves every other part byte-identical; `author` also updates `lastModifiedBy`); **PDF**: `properties{title, author, subject, keywords, creator, producer, creation_date, modification_date}` are written into the PDF Info dictionary (`creation_date`/`modification_date` accept ISO-8601 or PDF `D:…` forms; encrypted inputs are decrypted first and the output is not encrypted).
- `merge_documents`: append the DOCX files in `merge_paths` to an existing target `path` (the target must already exist); `page_breaks` controls a page break before each source (default true). **Styles follow the first (target) document**; images are renumbered (`rIdImageMerge*`), source list numbering is rebased, and external hyperlinks are renumbered; a source containing field codes (TOC/PAGE etc.) is rejected; source bookmarks/comments/section properties are not migrated, and non-basic styles the target does not define fall back to Normal.
- `delete_slide`: delete a PPTX slide by `slide_index`; the slide part, its `.rels`, content-type Override, `p:sldId` entry, and (unshared) notes are removed in place **without renumbering the remaining slides**; the package is validated before writing — an inconsistent package errors out and nothing is written.
- `pdf_delete_page` / `pdf_insert_image` / `pdf_insert_text` / `pdf_replace_text` / `pdf_merge` / `pdf_rotate_page` / `pdf_insert_page` / `pdf_move_page` / `pdf_extract_pages`: PDF editing with `password` support. `page_index` is 0-based and addresses a single page; `pdf_delete_page`/`pdf_extract_pages`/`pdf_move_page` also accept `page_indices` (multi-page) and the two forms are mutually exclusive; `rotation` (degrees) drives `pdf_rotate_page`; `pdf_move_page` uses `to_index` together with `page_index` (one page) or `page_indices` (a block moved in the given order); `pdf_delete_page` refuses to delete the last page (at least one page must remain); `pdf_extract_pages` writes either one file (`output_path`) or a split directory (`output_dir`, `{stem}_page_{n}.pdf` per page) and never overwrites an existing file; **`pdf_merge` treats `path` as the base document** (it must exist) and **appends `merge_paths` after its pages** (page count = base pages + source pages; the pages of `path` are never dropped). `pdf_insert_text` takes `position_x`/`position_y` (default 72/700), `font_size` (default 12), `color` (`"RRGGBB"`) and `font_file` (restricted to the working directory; TrueType/glyf outlines only, max 64 MiB), embeds a CJK font subset automatically for non-Latin text, and fails loudly when a glyph is missing. `pdf_replace_text` rewrites the matching runs with a supplementary font when the page font cannot encode the replacement (the usual subset-font case): base-14 Helvetica for Latin text, an embedded system CJK subset otherwise; it aborts (leaving the file byte-for-byte unchanged) only when neither is possible, and the preview names the supplementary font. `pdf_insert_image` accepts integer/real/indirect `/MediaBox` entries (inherited boxes included). The rendered-page meta reports no duration; timing figures from acceptance runs are **warm** measurements (the PDFium DLL is installed once per process and the first call pays the load), so they are not an end-to-end performance promise.
- `set_chart_data` (PPTX): replace the data of an existing chart addressed by `slide_index` + `shape_index` with `chart_data{categories, series[{name, values, color?}]}`. The chart type and the series/point counts must match, `pie`/`doughnut`/`bubble` accept a single series, and each series name replaces that series' title/legend text (plus the workbook header) while an optional color writes the series fill; every validation runs before anything is written, so a rejected call leaves the file byte-identical.
- `insert` + `location="placeholder"` (PPTX): fill an existing `p:ph` placeholder selected by `element_type` (type name, `idx=<n>` or a bare index) instead of inserting a new text box; an unresolvable selector returns the list of available placeholders.

**Limitations (stated as-is):**
- Content limit: `markdown`/`csv` up to 100 MB per call;
- ZIP protection: DOCX/PPTX/XLSX (ZIP family) are checked for total uncompressed size (500 MB limit) before opening; the same applies to templates and edit paths;
- **XLSX `replace_text`/`set_cell` are rebuild-based (lossy)**: only cell values are preserved — formulas and formatting are not; workbooks containing formulas are rejected outright ("XLSX file contains formulas…"); the xlsx face has **no** `format`/`insert`/`replace`/`delete`/`insert_table`/`insert_image` implementation (the error names that and points to `set_cell`);
- Editing legacy `.doc`/`.ppt`/`.xls` is not supported (convert to .docx/.pptx/.xlsx first);
- **DOCX editing round-trip boundaries (pre-existing, stated as-is)**: every DOCX edit goes through the `docx-rs` read→write model, so parts the model does not represent (`word/theme/theme1.xml`, `people.xml`, …) are dropped from the edited document; styles written by the tool always use explicit fonts/colours and never theme resources. Existing image bytes are now preserved, with two remaining boundaries: (1) when two parts (e.g. a header and the body) reference *different* images under the same relationship id, the ambiguous id is not restored; (2) images inside footnotes, comments, and text boxes are outside the upstream media collector.
- **PPTX element limits**: generated title/content text is written as plain text boxes (`txBox`, no master placeholders), so outline view and placeholder inheritance are limited (use `insert` + `location="placeholder"` to fill a real placeholder); a slide holds at most one `table` element and one `background` element, and a `table` requires the `titleAndContent` layout and replaces the slide's bullet text; one `text_box` is formatted as a whole (no mixed runs); gradients are linear only;
- **PPTX charts (behaviour changes in 0.6.0)**: `legend` accepts `right`/`left`/`top`/`bottom`/`none`, `data_labels: true` enables value labels, `axis_titles{x,y}` writes axis titles (rejected for pie/doughnut, which have no axes) and `series[].color` writes the series fill; the embedded workbook now carries the real chart data (no static reference workbook), series references are grouped per family, and **pie/doughnut/bubble reject more than one series** instead of silently dropping the extras;
- **PDF text face**: `pdf_insert_text` and `pdf_replace_text` are WinAnsi/TrueType based — non-Latin text needs an embedded font subset (automatic for `pdf_insert_text`), `pdf_replace_text` refuses strings it cannot encode (listing the offending characters and leaving the file byte-identical), and CFF/OpenType-outline fonts (`.otf`) are rejected. `pdf_insert_text` applies a single font to the whole call, uses 1.2× line spacing for multi-line text, and the font file must live inside the working directory;
- **`replace` content semantics**: `replace` without block locations rewrites the paragraph content, so hyperlinks and inline images inside that paragraph are dropped (use `blocks`/`format` when they must survive); a `tattoo`-free replacement string that cannot be encoded is not a concern here (this is text-only). **Parameter scoping**: parameters are scoped to the operation that consumes them — passing one to an unrelated operation (for example `chart_data` to `read`, `image_options` to a PPTX path, or `match_case` outside `read_mode="search"`) now returns an explicit error instead of being silently ignored;
- Layout/visual output (layouts, theme, gradient direction, clickable hyperlinks) is not pixel-verified (no Office/LibreOffice on the build machine); on-device verification is left to the user.

**Example:**
```json
{"operation": "read", "file_type": "docx", "path": "report.docx", "read_mode": "outline"}
{"operation": "read", "file_type": "xlsx", "path": "data.xlsx", "sheet_name": "Sheet1"}
{"operation": "create", "file_type": "docx", "path": "out.docx", "blocks": [{"type": "heading", "level": 1, "text": "Title"}, {"type": "paragraph", "text": "Body"}]}
{"operation": "create_from_template", "file_type": "docx", "path": "out.docx", "template_path": "tpl.docx", "markdown": "## Appended"}
{"operation": "replace_text", "file_type": "docx", "path": "report.docx", "old_string": "old text", "new_string": "new text"}
{"operation": "format", "file_type": "pptx", "path": "deck.pptx", "shape_index": 1, "format_options": {"text": {"bold": true, "size": 20}}}
{"operation": "add_slide", "file_type": "pptx", "path": "deck.pptx", "layout": "titleAndContent", "elements": [{"type": "text_box", "text": "Highlights", "left": 0.5, "top": 1.5}]}
{"operation": "merge_documents", "file_type": "docx", "path": "main.docx", "merge_paths": ["part1.docx"], "page_breaks": true}
{"operation": "set_cell", "file_type": "docx", "path": "report.docx", "table_index": 0, "row_index": 1, "col_index": 2, "cell_text": "reviewed"}
{"operation": "pdf_merge", "file_type": "pdf", "path": "merged.pdf", "merge_paths": ["a.pdf", "b.pdf"]}
```

### PDF Capabilities and Limits

**Capabilities**
- Read (`read_mode="info"`, `format: "pdf_info"`) returns `page_count`, `pdf_version`, `encrypted`, the standard Info fields (title/author/subject/keywords/creator/producer/creation_date/modification_date) plus up to 50 custom keys (values truncated at 512 characters; the remainder is counted in `custom_skipped`).
- Text extraction, page-to-image rendering (PDFium → pdftoppm → embedded-image extraction, with `method`/`fallback_reasons`/`image_dpi` in the meta), page operations (rotate/insert/move/delete/extract), Info writing, text insertion with an embedded font subset, and markdown→PDF creation.
- **Encryption**: an encrypted input is reported in five states (password required / incorrect / unsupported security handler / unsupported PDF version / malformed encryption dictionary). Supplying the correct `password` decrypts in memory; the produced file is **never encrypted**, and `pdf_merge` rejects encrypted sources.
- Creation is pure Rust (pdfrs) — no LibreOffice/Python is required; a CJK font is probed from the system, and `PDFRS_UNICODE_FONT_PATH` (set once at startup) can point at a specific font file. If no usable font exists, a non-ASCII document fails loudly instead of producing missing glyphs.

**Limits (stated as-is)**
- Font subset embedding writes roughly 8.8 KB of structural overhead per call; a single call embeds one font, so mixing scripts may need separate calls.
- Only TrueType (`glyf`) outlines are supported; CFF/OpenType fonts (`.otf`, `SourceHanSans*` etc.) are rejected. Multi-face TTC files use face 0 only, an explicit `font_file` is capped at 64 MiB, and markdown images are capped at 8 MiB.
- Extracted pages materialize `MediaBox`/`CropBox`/`Resources`/`Rotate`; inherited `BleedBox`/`TrimBox`/`ArtBox`/`UserUnit` values are not materialized, so pages that rely on them may lose that semantics.
- Page extraction/splitting never overwrites an existing file; `output_path` and `output_dir` are mutually exclusive.
- Grep's office-text path returns empty text for encrypted PDFs (it does not prompt for a password) — use Office `read` for those files. `read_mode="images"` on an encrypted PDF does consume `password` (the same five-state reporting applies); `read_mode="text"` needs it too.
- On macOS the creation pipeline may prefer a system font over the configured font path (upstream lookup order); Windows targets are unaffected — this platform is best-effort.
- **Known upstream issue**: the auto-generated table caption may have its first character mis-encoded (`$able 1.` instead of `Table 1.`); treat generated captions conservatively.
- Encrypted-PDF editing with public-key (certificate) encryption is not supported; only the standard `password` (RC4/AES) path is implemented.
- Out of scope this round: form fields, annotations, bookmarks, signatures, OCG layers, PDF/A, and writing encrypted output.

## Behaviour Changes in 0.6.0

The 0.6.0 round only tightens behaviour where the previous release could silently do the wrong thing. The complete list (also recorded in `CHANGELOG.md`):

| Area | Before 0.6.0 | In 0.6.0 |
|---|---|---|
| PDF page operations | `pdf_insert_text` wrote the text to the wrong object (page number used as an object id) | content is written to the addressed page object; write pre-flight verifies the round-trip |
| `pdf_insert_text` / `pdf_replace_text` | Latin-only text, no font handling; unencodable characters were written as garbage | WinAnsi/TrueType font subset embedding, multi-line + colour + font file; unencodable replacement strings are refused with the offending characters listed |
| `set_properties` | DOCX/PPTX only | PDF Info supported (dates normalized, encrypted inputs decrypted, output not encrypted) |
| `read` (text) | footer printed only in some cases; an over-budget single line pointed back at itself; `max_chars` unbounded | status line is always printed; an over-budget line prints `[Continue line N with column_offset=C]`; a page that would come back empty because one line alone exceeds the budget reports that line's actual length instead; `max_chars` is capped at 500000 |
| `read` (encoding) | UTF-8 only | BOM/UTF-16 detection with an `[Encoding: …]` line; non-UTF-8 input returns an iconv hint instead of mojibake |
| Bash timeout | the process was killed on timeout | a synchronous timeout converts the command into a background command tracked by Monitor (output preserved, real exit code reported); new `description` and `disable_timeout` parameters |
| ExecutePython timeout | `timeout_ms` (milliseconds, default 5000) | `timeout` (seconds, default 30, max 300); `timeout_ms` remains as a deprecated alias and `timeout` wins |
| ExecutePython environment | `os.environ` writes leaked into the server process; `os.chdir` changed the process cwd | `os.environ` is a per-call overlay (case-insensitive on Windows) and `os.chdir` is confined to the interpreter working directory — neither touches the server process |
| ExecutePython filesystem predicates | `os.path.*`/`pathlib` predicates bypassed both the wrapper and the sandbox | sandbox mode returns `False` (no existence oracle) and fs mode resolves against the interpreter working directory with out-of-tree `False`; `os.open`/`pathlib.Path.open` remain an unwrapped, documented boundary |
| ExecutePython results | no `exit_code`, no `sys.argv`/`stdin`/`__main__` | real script semantics: `sys.argv`, `sys.stdin`, `__main__`/`__file__`, `SystemExit` → `exit_code` |
| Office PPTX charts | a static reference workbook was embedded; pie/doughnut silently dropped extra series; `legend`/`data_labels` were locked | the real data workbook is written, series references are per-family, multi-series pie/doughnut/bubble are rejected, and `legend`/`data_labels`/`axis_titles`/series colour work |
| Office PPTX `image_width` | silently ignored | explicit error pointing at `placement` |
| Office parameters | unknown/irrelevant parameters were silently ignored in several read/edit paths | parameters are scoped to their operation and return an explicit error otherwise |
| Office charts (data update) | no way to update chart data | `set_chart_data` (same type/counts, single-series families enforced, all validation before any write) |
| Tool surface | 21 tools including `FileStat` | 20 tools — `FileStat` removed (migration table above) |
| Grep pagination | `count` mode did not exist; `file_pattern` was the only filter name | `output_mode="count"` (page-scoped total) and `glob` (with `file_pattern` as a deprecated alias) |

## Configuration

### Command Line Options

```bash
./rust-mcp-server [OPTIONS]

Options:
      --webui-host <HOST>              WebUI listening address [default: 127.0.0.1]
      --webui-port <PORT>              WebUI listening port [default: 2233]
      --mcp-host <HOST>                MCP service listening address [default: 127.0.0.1]
      --mcp-port <PORT>                MCP service listening port [default: 3344]
      --max-concurrency <NUM>          Maximum concurrent tool calls [default: 10]
      --disable-tools <TOOLS>          Comma-separated list of tools to disable
      --working-dir <PATH>             Working directory for file operations [default: .]
      --log-level <LEVEL>              Log level: trace, debug, info, warn, error [default: info]
      --disable-webui                  Disable WebUI control panel
      --preset <PRESET>              Tool preset on startup: minimal/coding/data_analysis/system_admin/research/full_power/none [default: minimal]
      --system-prompt <PROMPT>       Custom system prompt passed to LLM via MCP instructions
      --allow-dangerous-commands <IDS> Allowed dangerous command IDs (1-22; 21/22 = PowerShell Remove-Item -Recurse/-Force and Format-Volume/Clear-Disk/diskpart)
      --allowed-hosts <HOSTS>          Custom allowed Host headers for DNS rebinding protection (comma-separated)
      --disable-allowed-hosts          Disable allowed_hosts check (NOT recommended for public deployments)
      --webui-token <TOKEN>            Bearer token for protecting mutating WebUI endpoints
      --custom-shell-enabled           Allow Bash tool to use custom shell_path / shell_arg
      --web-search-provider <PROVIDER> Web search backend: duckduckgo (default, no API key) or moonshot (remote API, falls back to DuckDuckGo on any failure) [default: duckduckgo]
      --moonshot-search-url <URL>      Full URL of a Moonshot-compatible search endpoint (POST {"text_query": ...} with Bearer auth)
      --moonshot-api-key <KEY>         Moonshot API key (sensitive: never written to config.json, never logged, never echoed)
  -h, --help                           Print help
  -V, --version                        Print version
```

> **Search-backend credential notes**: the three options map to the `MCP_WEB_SEARCH_PROVIDER`, `MCP_MOONSHOT_SEARCH_URL`, and `MCP_MOONSHOT_API_KEY` environment variables — **prefer the environment variables** (`--moonshot-api-key` appears in the process list). `--moonshot-search-url` is persisted to `config.json`, so **do not embed credentials in the URL query string**. `--moonshot-api-key` is never written to `config.json` (a hand-written value is read at startup but removed on the next persistence write, matching `--webui-token`) and never appears in logs or tool output.

### Environment Variables

All CLI options can be set via environment variables:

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

### Configuration File

The server uses a `config.json` file in the executable directory for persistence. Configuration is loaded from multiple sources with the following priority (highest to lowest):

1. **CLI arguments** — explicitly provided flags always take precedence
2. **`config.json`** — loaded if present, but only fields explicitly present in the file override lower-priority sources
3. **Environment variables** — used when neither CLI nor config.json provides a value
4. **Built-in defaults** — lowest priority

- **Runtime changes**: Tool enable/disable, preset application, and config updates via the WebUI or API are persisted to `config.json` immediately.

You can also create a `.env` file in the project root for local development:

```
MCP_WEBUI_PORT=8080
MCP_MAX_CONCURRENCY=20
MCP_WORKING_DIR=/safe/path
MCP_DISABLE_TOOLS=Write,Bash
```

### Bearer Token Authentication

To protect runtime configuration changes, start the server with `--webui-token`:

```bash
./rust-mcp-server --webui-token my-secret-token
```

When configured, **most** WebUI endpoints require:

```
Authorization: Bearer my-secret-token
```

The following endpoints remain open without authentication:
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

All other endpoints—including sensitive `GET` endpoints such as `/api/v1/config`, `/api/v1/system-metrics`, `/api/v1/version`, and all mutating endpoints—require a valid token. This prevents unauthorized users from enabling dangerous tools or changing server configuration.

## Security Features

### MCP Endpoint CORS

The `/mcp` endpoint allows the loopback origins of the WebUI/MCP ports plus the literal `null` origin that browsers send for **opaque origins** (`file://` pages, sandboxed iframes, `data:` URLs), so a single-file page can call the server directly. `--allowed-origins` / `MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"` (comma-separated, no WebUI field) appends further **loopback** origins — `http(s)://localhost`, `http(s)://127.0.0.1`, `http(s)://[::1]` with any port — which is what a page served from another local port needs (for example a llama.cpp WebUI on port 8080); non-loopback entries are ignored with a startup warning and the wildcard `*` is never emitted. Preflight responses list the allowed request headers explicitly (`accept`, `authorization`, `content-type`, `mcp-protocol-version`, `mcp-session-id`) because `*` does not cover `Authorization`.

Configuration precedence is CLI > `config.json` > environment variable > defaults, and a key stored as `null` counts as *not set* — so `MCP_ALLOWED_ORIGINS` takes effect while the stored value is `null`. The server writes the effective value back to `config.json` on startup, after which the stored list takes precedence; to change it afterwards, pass `--allowed-origins` or edit the value in `config.json`.

### Working Directory Restriction

Read-only file tools (`Glob`, `Read`, `Grep`) and the `Git` tool's read actions, together with the **Office `read` operation**, are **not** restricted to the working directory.

Write operations (`Write`, `Edit`, `FileOps`, **Office `create`/`create_from_template` and edit operations**, **`Git` write/network actions** — off by default and gated by `git_allow_write`/`git_allow_network`) and execution tools (`Bash`, `ExecutePython`) are restricted to the configured working directory:

```bash
./rust-mcp-server --working-dir /var/mcp-safe
```

Path traversal attempts (`../`) are blocked for restricted tools.

### Dangerous Command Blacklist

The `Bash` tool blocks 22 dangerous command patterns by default:

| ID | Command | Description |
|----|---------|-------------|
| 1 | rm | Delete files (Linux) |
| 2 | del | Delete files (Windows) |
| 3 | format | Format disk |
| 4 | mkfs | Create filesystem |
| 5 | dd | Disk copy |
| 6 | :(){:|:&};: | Fork bomb |
| 7 | eval | Code execution |
| 8 | exec | Process replacement |
| 9 | system | System call |
| 10 | shred | Secure delete |
| 11 | rd /s | Delete directory tree (Windows) |
| 12 | format | Format disk (Windows) |
| 13 | diskpart | Disk partition (Windows) |
| 14 | reg | Registry operations (Windows) |
| 15 | net | Network/account management (Windows) |
| 16 | sc | Service control (Windows) |
| 17 | schtasks | Scheduled tasks (Windows) |
| 18 | powercfg | Power configuration (Windows) |
| 19 | bcdedit | Boot configuration (Windows) |
| 20 | wevtutil | Event logs (Windows) |
| 21 | Remove-Item | PowerShell recursive/forced delete (`-Recurse`/`-Force`, equivalent to `rm -rf`) |
| 22 | Format-Volume / Clear-Disk / Initialize-Disk / diskpart | PowerShell volume/disk erasure |

**Allow Specific Commands:**
```bash
./rust-mcp-server --allow-dangerous-commands 1,3
```

### Two-Step Confirmation

When a dangerous command (blacklist hit) or script execution pattern (heuristic chain hit) is detected:

1. First call returns a security warning
2. Command is stored in pending list (5-minute timeout)
3. Second identical call executes the command
4. User must explicitly confirm with AI assistant

### Command Review Model

Bash command review relies on two heuristic defense lines — the **dangerous command blacklist (22 patterns)** and the **script execution heuristic chain** — each backed by two-step confirmation when hit. Following a user-approved decision, the command injection pattern detection chain has been removed: shell operators (`|`, `&&`, `||`, `;`), command substitution (`$()` in general position, backticks not at command start), and redirection (`<`, `>`) no longer trigger confirmation, and commands containing them generally execute directly (e.g. `cat a | grep b`, `echo a && echo b`, `echo $(whoami)`).

**Still require two-step confirmation:** ① Dangerous command blacklist (22 patterns) — command starts with a blacklist prefix (e.g. `rm -rf /`, `eval $(whoami)`), and the check is **aware of the shell the call actually uses**: with `shell="powershell"`/`"pwsh"` (or a `shell_path` pointing at PowerShell, or `shell_arg=-Command`) profiles 21/22 also catch a **bare cmdlet** (`Remove-Item -Recurse -Force <dir>`, `Format-Volume`), while the same text under cmd/sh keeps the pure text-based matching; ② Script execution heuristic chain — interpreter/script-file wrappers (`sh evil.sh`, `cmd /C evil.bat`, `source file`, `. file`, commands starting with backticks) and evasion forms (bare tabs, wide Unicode whitespace, `$IFS`).

**Known boundary (stated as-is):** The blacklist is mostly anchored by matching the command's **leading prefix** (a few pure-substring patterns, such as the fork bomb, are not position-limited). A dangerous primitive appearing **not in first position** in a command string — e.g. `echo ok; rm -rf /`, `cat a | rm -rf /`, `echo $(rm -rf /)` — is not caught by the blacklist, and the injection-confirmation fallback has been removed along with the detection chain; this exposure is an accepted design trade-off approved by the user. Mitigations remain: every command is recorded in the [AUDIT] audit log; Bash is disabled by default (not enabled by the minimal preset, and included in the default `--disable-tools`); tools can be toggled from the WebUI at any time; enabling `--allow-dangerous-commands` is an explicit administrator action.

## Troubleshooting

### Server Won't Start

**Check port availability:**
```bash
# Linux/macOS
lsof -i :2233
lsof -i :3344

# Windows
netstat -ano | findstr :2233
netstat -ano | findstr :3344
```

**Change ports:**
```bash
./rust-mcp-server --webui-port 8080 --mcp-port 9000
```

### Tools Not Working

**Check if tool is enabled:**
- Open WebUI and verify tool toggle is ON
- Or check via API: `GET http://127.0.0.1:2233/api/tools`

**Check working directory:**
```bash
./rust-mcp-server --working-dir /correct/path
```

### MCP Client Can't Connect

**Transport:** streamable HTTP is the only transport (stateless + JSON responses, single endpoint `/mcp`) — there is no transport-mode setting to check.

**Test MCP endpoint:**
```bash
# Streamable HTTP (the only transport)
curl -X POST http://127.0.0.1:3344/mcp \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

**403 Forbidden: Host header is not allowed**

This error occurs when the MCP server rejects the request due to DNS rebinding protection (rmcp v1.5.0+).

**If using `--mcp-host 0.0.0.0`:** The server auto-detects local network interface IPs. If auto-detection fails, use one of the following:

```bash
# Option 1: Explicitly specify allowed hosts
./rust-mcp-server --mcp-host 0.0.0.0 --allowed-hosts 192.168.1.100

# Option 2: Disable the check (NOT recommended for public deployments)
./rust-mcp-server --mcp-host 0.0.0.0 --disable-allowed-hosts
```

### Performance Issues

**Increase concurrency:**
```bash
./rust-mcp-server --max-concurrency 50
```

**Monitor resource usage:**
```bash
# Via WebUI HUD
Open http://127.0.0.1:2233 and check the header system metrics

# Via API
curl http://127.0.0.1:2233/api/system-metrics

# Linux/macOS
top -p $(pgrep rust-mcp-server)

# Windows
tasklist | findstr rust-mcp-server
```

## Getting Help

- [GitHub Issues](https://github.com/yuunnn-w/Rust-MCP-Server/issues)
- [GitHub Discussions](https://github.com/yuunnn-w/Rust-MCP-Server/discussions)

---

中文版本请查看 [user-guide-zh.md](user-guide-zh.md)
