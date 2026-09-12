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

**Important:** The server starts with the `minimal` preset by default, which enables 8 safe tools including `ExecutePython` (sandboxed, no filesystem access). You can switch presets via the WebUI sidebar or the `--preset` CLI option. Individual tools can still be toggled independently. **`Office` and `AskUser` are disabled by default** (included in the default `--disable-tools` list); enable them in the WebUI or use a preset that includes them.

1. Open WebUI at `http://127.0.0.1:2233`
2. Find the tool card in the grid
3. Toggle the switch on the tool card
4. Changes take effect immediately (no restart needed)

### Tool Presets

The sidebar provides **Tool Presets** for one-click configuration:
- **minimal**: Safe read-only tools + sandboxed Python (8 tools, `ExecutePython` fs=false)
- **coding**: Development-focused tools including file editing, task management, and command execution (19 tools, `ExecutePython` fs=true)
- **data_analysis**: Data analysis tools including Python, Diff, Archive, and web tools (15 tools, `ExecutePython` fs=true)
- **system_admin**: System administration tools including system info, process list, command execution (18 tools, `ExecutePython` fs=true)
- **research**: Research & documentation tools including web search, web fetch, and file reading (10 tools, `ExecutePython` fs=false)
- **full_power**: All 21 tools enabled (`ExecutePython` fs=true)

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
- `flatten` (boolean, optional): Flat mode — one path per line (default: false; recommended with `output_format: "text"`)
- `output_format` (string, optional): `"text"` (default, plain text) or `"json"` (legacy JSON structure with entries/children and char_count/line_count stats, compat fallback)

**Output forms (text default):**
- `flatten: true`: one path per line (directories end with `/`), ending with `[Summary: N files, M dirs, truncated: true|false]`
- `flatten: false`: two-space indented tree text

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

> **Office documents moved out of Read**: DOC/DOCX/PPT/PPTX/XLS/XLSX/PDF/IPYNB are handled by the **Office** tool (`operation="read"`, `read_mode`: `text` | `images` | `with_images`). Read returns a migration guidance for these extensions.

**Parameters:**
- `path` (string): File path (auto mode)
- `mode` (string, optional): Reading mode (default: `"auto"`)
- `paths` (array, optional): Batch read mode - list of files to read
  - `path` (string): File path
  - `start_line` (number, optional): Start line, **1-based** (1 = first line, default: 1); **negative values read from the end of the file** (e.g. `-100` reads the last 100 lines, abs value capped at 500); negative values cannot be combined with `end_line`/`offset_chars`; `0` is invalid
  - `end_line` (number, optional): End line, **1-based and INCLUSIVE** (the end line is included in the output, default: 500); must be >= `start_line`
  - `offset_chars` (number, optional): Character offset to start reading (alternative to start_line)
  - `max_chars` (number, optional): Maximum characters to return (default: 15000)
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
- 15KB character limit per read (configurable via `max_chars`)
- Automatic truncation with precise continuation hints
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
- **Office document creation moved out**: creating DOCX/PPTX/XLSX/PDF/IPYNB is handled by the **Office** tool (`operation="create"`). Write now **refuses to write text to office extensions** (.docx/.pptx/.xlsx/.pdf/.ipynb) and returns a migration guidance pointing at Office (this prevents silently writing plain text into an office file and corrupting it).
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
- `file_pattern` (string, optional): Glob pattern to filter files, e.g. `"*.rs"`
- `use_regex` (boolean, optional): Use regex matching (default: false)
- `offset` (number, optional): Pagination offset — matches to skip before applying max_results (default: 0)
- `max_results` (number, optional): Maximum match results to return (default: 20)
- `context_lines` (number, optional): Context lines around each match (default: 3)
- `output_mode` (string, optional): `"detailed"` (default), `"compact"`, `"location"`, or `"brief"` (file headers only — a `=== file ===` list without line numbers)
- `case_sensitive` (boolean, optional): Case-sensitive matching (default: **true**; set to `false` for case-insensitive)
- `output_format` (string, optional): Output format: `"text"` (default, plain text with summary/pagination hints) or `"json"` (legacy JSON structure, compat fallback)

**Features:**
- Recursive directory search (default depth: 5, max: 10)
- Returns matching content snippets with surrounding context
- Regex and literal keyword support
- Skips binary files and blacklisted directories
- Warns about deeper directories not searched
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
- **Office document editing moved out**: editing DOCX/PPTX/XLSX/PDF (insert/replace/delete/format/tables/images/cells/PDF operations) is handled by the **Office** tool; Edit returns a migration guidance (with the suggested operation and file_type) for office extensions. The legacy `office_*` / `pdf_*` modes and the `file_type` parameter have been removed.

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
- `shell` (string, optional): Shell interpreter — `"cmd"` (default Windows), `"powershell"`, `"pwsh"`, `"sh"` (default Unix), `"bash"`, `"zsh"`
- `shell_path` (string, optional): Custom shell executable path (e.g., `C:\Tools\pwh.exe`). Overrides `shell` when provided. Requires `--custom-shell-enabled` / `MCP_CUSTOM_SHELL_ENABLED` to be set.
- `shell_arg` (string, optional): Custom shell argument (e.g., `-Command`, `/C`). Inferred from shell type if not provided.

**Security:**
- Dangerous commands (blacklist hit) require two-step confirmation
- Script execution patterns (heuristic chain hit) require two-step confirmation
- Output is truncated per stream at `max_output_chars` (default: 50000 characters)
- On timeout, the entire process group is terminated (Unix: `kill -pgid`; Windows: `taskkill /T`)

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
Execute Python code for calculations, data processing, and logic evaluation. **All Python standard library modules are available.**

**Sandbox Mode (Default):**
- Filesystem operations are disabled (`builtins.open`, `_io.open`, `_io.FileIO`, and `os` filesystem functions are blocked)
- Network modules (`socket`, `urllib`, `http`, `ssl`) and data processing modules remain fully functional
- If a filesystem operation is attempted, the error message will indicate that the execution is in sandbox mode
- `subprocess` and `ctypes` are blocked as a security baseline
- Assign return value to `__result`; last non-comment line auto-evaluates if `__result` is not set (only if the line is a valid expression)
- Execution timeout is enforced by a Rust watchdog thread that sends `KeyboardInterrupt` after the timeout expires

**Filesystem Mode:**
- Enable via WebUI "Filesystem" toggle on the `ExecutePython` card
- When enabled, `__working_dir` is injected into globals
- `open()` and `os` filesystem functions are wrapped to restrict paths to the configured working directory
- All Python standard library modules including network and filesystem modules are available

**Parameters:**
- `code` (string): Python code to execute (max 10,000 characters)
- `timeout_ms` (number, optional): Timeout in milliseconds (default: 5000, max: 30000)

**Returns:**
- `result`: Value of `__result` variable (or auto-evaluated last line expression)
- `stdout`: Captured standard output
- `stderr`: Captured standard error / hints
- `execution_time_ms`: Execution duration in milliseconds

**Notes:**
- Assign the desired return value to `__result`
- If `__result` is not set, the last non-comment line is automatically evaluated as an expression
- The global variable `__working_dir` contains the server working directory when filesystem access is enabled
- All Python standard library modules are available regardless of mode

**Example:**
```json
{
  "code": "import math\n__result = math.pi * 2",
  "timeout_ms": 5000
}
```

#### SystemInfo
Get comprehensive system information including processes via `sections` parameter. Empty `sections: []` returns basic info only (no sections). Omit `sections` to get all sections. Identical calls within a 5-second window are served from a TTL cache to reduce resource usage.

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
- **single-file streams gz/xz/bz2/zst**: create/extract/list (list returns single-stream metadata; append and encryption unsupported)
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
- `timeout_secs` (number, optional): Operation timeout in seconds (default: 600; 0 = no timeout); on timeout the operation is aborted and files may be incomplete

**Security and limitations:**
- Extraction enforces ZIP bomb protection (defaults: max total 1 GB, max entry 100 MB, max 10,000 entries, max compression ratio 100×), adjustable via `max_uncompressed`/`max_entries`; symlink/hardlink entries are skipped with warnings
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
- `ignore_whitespace` (boolean, optional): Default false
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

#### FileStat
Get metadata for files/directories. Use `mode="exist"` for lightweight existence check (replaces `path_exists`).

**Parameters:**
- `paths` (array): List of file or directory paths
- `mode` (string, optional): `"full"` (default) or `"exist"` (lightweight check)

**Returns (full mode):**
- `name`, `path`, `exists`
- `file_type`: `"file"`, `"directory"`, `"symlink"`, or `"unknown"`
- `size`: Size in bytes
- `size_human`: Human-readable size string
- `is_text`: Whether the file is a valid UTF-8 text file
- `char_count`: Number of characters (for text files)
- `line_count`: Number of lines (for text files)
- `encoding`: Detected encoding (e.g., "utf-8")
- `readable`, `writable`, `executable`: Permission booleans
- `modified`, `created`, `accessed`: Timestamp strings
- `is_symlink`: Whether the path is a symbolic link
- `document_stats` (office files only): Document metadata including:
  - `document_type`: `"docx"`, `"pptx"`, `"pdf"`, or `"xlsx"`
  - `slide_count` / `page_count` / `sheet_count`: number of slides/pages/sheets
  - `image_count`: number of embedded images
  - `text_char_count`: total text character count

**Returns (exist mode):**
- `exists` (boolean)
- `path_type`: `"file"`, `"dir"`, `"symlink"`, or `"none"`

**Example:**
```json
{"paths": ["src/main.rs"]}
```

#### Git
Run git commands with or without a system git install. The tool carries a built-in libgit2 engine, so the whole workflow — including the write and network actions below — works on a machine where git is not installed.

**Engine (`engine`, read actions):**
- `auto` (default): use system git when it is installed, otherwise the built-in engine. Read actions the CLI path does not implement (`tag`, `blame`, `remote`) always run on the built-in engine; the probe runs once per process and silently falls back on failure.
- `libgit2`: force the built-in engine (deterministic output on every machine).
- `system`: force the git CLI; an action it cannot run returns `Action '<x>' is not supported by the system engine…` instead of "Invalid git action".
- Write and network actions always run on the built-in engine (an explicit `engine="system"` with a write or network action returns a clear error — it never silently falls back); the `options` passthrough (extra git CLI arguments) requires `engine="system"` and is rejected with a migration message otherwise.

**Actions (20):**
- Read: `status` (`format`: `default` or `porcelain` — the porcelain form prints `XY<space>PATH` lines and `## clean` for a clean repository, the default form adds branch/upstream ahead-behind plus staged/unstaged/untracked groups), `diff` (`rev` default HEAD↔worktree, `cached` for staged-vs-HEAD, `stat`, `context_lines` default 3 / max 20, `path`, `max_chars`), `log` (`rev`, `max_count` default 50 / max 1000, `format` oneline|medium, `path`; `max_chars` also caps its output), `show` (`rev`, `stat`, `max_chars`), `blame` (`file_path` required, `rev`, `start_line`/`end_line`), `branch` list (`all` default true includes remote-tracking branches), `tag` list, `remote` list.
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
- libgit2 does not execute client-side hooks, external diff/merge drivers, or LFS smudge/clean filters (a cloned LFS repository yields pointer files); there is no Git-for-Windows `core.autocrlf` default, so line endings are committed as-is unless configured.
- Identity comes from repository/global config or the `author_*` parameters; on a machine without a system git, persist it with `config` (`user.name`/`user.email`).
- The built-in engine sets `GIT_CONFIG_NOSYSTEM=1`, so system-level git config is not read. The variable is process-wide: child processes started afterwards through the `Bash` tool inherit it and also lose system-level git config visibility.
- Empty repositories: `diff cached=true` on a repository with no commits returns `Repository has no commits yet; create the first commit first.` (the CLI would show index vs an empty tree); `status` reports "no commits yet".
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
- `tags` (array of strings, optional): Tags for categorization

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
- `add_tags` / `remove_tags` (array of strings, optional): Tags to add/remove (merged with the current tags when `tags` is not provided)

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
- `command_id` (string): Command ID returned by Bash when executed with `async=true` (required)
- `operation` (string, optional): `"stream"`, `"wait"` (default), or `"signal"`
- `timeout` (number, optional): Timeout in seconds (default: 60 for wait, 30 for stream)
- `signal` (string, optional): Signal to send for `signal`: `"terminate"` (default; SIGTERM), `"kill"` (SIGKILL), or `"interrupt"` (SIGINT). On Windows all three force-terminate the process tree (`taskkill /T /F`); unknown values return an error
- `max_lines` (number, optional): Maximum output lines to return in stream mode (default: 100)

**Example:**
```json
{"operation": "stream", "command_id": "cmd_abc123"}
```

> **Full output**: when an async command's output exceeds `max_output_chars`, the `wait`/`stream` responses carry a `[Full output saved]` block after the command exits (with `output_path`, `next_step`, and a `cleanup` reminder); nothing is attached while the snapshot does not exist yet.

### Office Tools

#### Office
Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). **Disabled by default** (included in the default `--disable-tools` list alongside AskUser; not included in the minimal/research presets, included in coding/data_analysis/system_admin/full_power).

**Path policy:** `read` is not restricted to the working directory; `create`/`create_from_template` and all edit operations are restricted (each item of `template_path`, `image_path`, `merge_paths`, and image paths inside `blocks`/`elements` is restricted as well).

**Operations (22):**
- `read`: extract text, images, or a structure listing. `read_mode`: `text` (default) | `outline` (DOCX/PPTX only, structure listing) | `images` (DOCX/PPTX/PDF) | `with_images` (DOCX only, images embedded inline at their original positions); `sheet_name` selects an XLS/XLSX worksheet; `image_dpi` (default 150) and `image_format` (png/jpg) control PDF/PPTX page rendering. Image delivery reports `delivered_format` in the meta; `converted_from` and `hint` are exclusive to Read media mode. The 8 MB gate applies to rendered pages (PDF/PPTX) and to images that go through the format-conversion path.
  - `outline` (DOCX) prints the heading tree (`#`/`##`… with paragraph indices `[pN]` and style names), the full paragraph list, table indices (`[tN]` with dimensions and first row), image count, paragraph total, and TOC-field detection; `[pN]`/`[tN]` are accepted by `format_options.target_ref.paragraph_index` and by `set_cell`'s `table_index`.
  - `outline` (PPTX) prints per slide: layout name, shape list (`shape[N]`, the same addressing order as `shape_index`), tables, and a notes summary; paragraph/heading/slide/per-page shape lists are capped at 200 entries with a truncation hint.
- `create`: build a new document. Content parameters by type — DOCX: `blocks` (structured content: paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code) or `markdown` (mutually exclusive; providing both is an error); XLSX: `sheets` or `csv` (CSV supports `--- Sheet name ---` separators for multiple sheets); PPTX: `slides` (each slide may set `title`/`content`/`layout`: `centeredTitle`/`titleAndContent`/`twoColumn`/`sectionHeader`/`blank`/`titleOnly`/`titleAndBigContent`, default `titleAndContent`; `elements`: `text_box`/`table`/`chart`/`image`/`shape`/`connector`/`background`; and `notes`; given `elements` are appended on top of title/content); IPYNB: `cells`; PDF: `markdown` (via LibreOffice). `file_type` is required and must match the target extension. **Refuses to overwrite**: an existing target is an error. DOCX headings are written with real Heading 1..9 styles (Word navigation pane/TOC work; read-back shows `#` headings).
- `create_from_template`: copy a template DOCX to the target, then append `blocks` or `markdown` content (optionally positioned with `find_text`/`location`); the template path is restricted; a failed fill removes the half-written target.
- `replace_text`: text replacement (document-level for DOCX/PPTX with `occurrence`; whole-sheet rebuild for XLSX). PPTX rewrites the slide XML in place — images/charts/notes/layouts are preserved, `slide_index` takes effect (omitted = all slides, given = one slide), and `preview` reports per-slide replacement counts.
- `insert` / `replace` / `delete`: edit DOCX/PPTX with `find_text` + `location` (before/after/replace), content from `blocks` or `markdown`; `element_type` selects the element type for `delete` (paragraph/table/image/heading/any). DOCX additionally supports semantic blocks: `location=block_below` (the whole block below a heading) and `location=block_between` (between two anchors, with `end_text`) — the block (paragraphs and tables) is rewritten without touching the rest of the document.
- `format`: the `format_type` shortcut (DOCX: bold/italic/heading1..6/strikethrough; PPTX: bold/italic/underline/strikethrough/hyperlink) or `format_options` — DOCX targets `text`/`paragraph`/`table`/`document`, PPTX targets `text`/`paragraph`/`background`; `target_ref` addresses a `paragraph_index`/`table_index`/`char_range` (character ranges split runs and keep hyperlinks/images intact). The DOCX table target applies merge/shading/borders/column widths/padding; the document target sets page size/orientation/margins, header/footer (with `{page}`/`{numpages}` fields), and page-number start. PPTX writes whitelisted `rPr`/`pPr` attributes; `background` applies a solid colour or a gradient (explicit colours or one of the six built-in schemes). PPTX `format_type="hyperlink"` sets/removes/lists the page's hyperlinks.
- `insert_table`: markdown table into DOCX/PPTX; DOCX also accepts `table_options` (style/header/header_fill/border/column_widths/align/cell_padding/merge/vertical_align).
- `insert_image`: insert an image. DOCX uses `image_width` (inches) or `image_options{width,height,align}` (a single side keeps the original aspect ratio); PPTX uses fixed geometry and ignores `image_width`.
- `set_cell`: cell text replacement. DOCX uses `table_index`/`row_index`/`col_index`/`cell_text` (0-based, out-of-range reported level by level; the cell is rewritten as a single paragraph keeping the first paragraph's style); XLSX uses `sheet_name` (first sheet if omitted)/`row_index`/`col_index`/`cell_text`.
- `add_slide` / `move_slide` / `set_notes`: structure editing on an existing PPTX deck. `add_slide` appends or inserts a slide (`slide_index` = insert position, default append) — either generated from `elements`/`layout` or copied from an existing slide (`source_slide_index`; images/charts are carried over with their parts); `move_slide` moves `slide_index` to `to_index`; `set_notes` writes or clears (`notes: ""`) speaker notes. All three are incremental package rewrites: every part they do not touch stays byte-identical (decks carrying notes/charts/custom Overrides included).
- `set_properties`: write core document properties (`properties`: title/author/subject/keywords/comments land in `core.xml`; `category` lands in `app.xml`) for DOCX/PPTX only; a zip-level single-part rewrite leaves every other part byte-identical; `author` also updates `lastModifiedBy`.
- `merge_documents`: append the DOCX files in `merge_paths` to an existing target `path` (the target must already exist); `page_breaks` controls a page break before each source (default true). **Styles follow the first (target) document**; images are renumbered (`rIdImageMerge*`), source list numbering is rebased, and external hyperlinks are renumbered; a source containing field codes (TOC/PAGE etc.) is rejected; source bookmarks/comments/section properties are not migrated, and non-basic styles the target does not define fall back to Normal.
- `delete_slide`: delete a PPTX slide by `slide_index`; the slide part, its `.rels`, content-type Override, `p:sldId` entry, and (unshared) notes are removed in place **without renumbering the remaining slides**; the package is validated before writing — an inconsistent package errors out and nothing is written.
- `pdf_delete_page` / `pdf_insert_image` / `pdf_insert_text` / `pdf_replace_text` / `pdf_merge`: PDF editing; `page_index` is 0-based; `pdf_merge` merges `merge_paths` in order.

**Limitations (stated as-is):**
- Content limit: `markdown`/`csv` up to 100 MB per call;
- ZIP protection: DOCX/PPTX/XLSX (ZIP family) are checked for total uncompressed size (500 MB limit) before opening; the same applies to templates and edit paths;
- **XLSX `replace_text`/`set_cell` are rebuild-based (lossy)**: only cell values are preserved — formulas and formatting are not; workbooks containing formulas are rejected outright ("XLSX file contains formulas…");
- Editing legacy `.doc`/`.ppt`/`.xls` is not supported (convert to .docx/.pptx/.xlsx first);
- **DOCX editing round-trip boundaries (pre-existing, stated as-is)**: every DOCX edit goes through the `docx-rs` read→write model, so parts the model does not represent (`word/theme/theme1.xml`, `people.xml`, …) are dropped from the edited document; styles written by the tool always use explicit fonts/colours and never theme resources. Existing image bytes are now preserved, with two remaining boundaries: (1) when two parts (e.g. a header and the body) reference *different* images under the same relationship id, the ambiguous id is not restored; (2) images inside footnotes, comments, and text boxes are outside the upstream media collector.
- **PPTX element limits**: generated title/content text is written as plain text boxes (`txBox`, no master placeholders), so outline view and placeholder inheritance are limited; a slide holds at most one `table` element and one `background` element, and a `table` requires the `titleAndContent` layout and replaces the slide's bullet text; charts are creation-time only (21 types; legend fixed right, data labels cannot be enabled); one `text_box` is formatted as a whole (no mixed runs); gradients are linear only;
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
      --allow-dangerous-commands <IDS> Allowed dangerous command IDs (1-20)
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

### Working Directory Restriction

Read-only file tools (`Glob`, `Read`, `Grep`, `FileStat`) and the `Git` tool's read actions, together with the **Office `read` operation**, are **not** restricted to the working directory.

Write operations (`Write`, `Edit`, `FileOps`, **Office `create`/`create_from_template` and edit operations**, **`Git` write/network actions** — off by default and gated by `git_allow_write`/`git_allow_network`) and execution tools (`Bash`, `ExecutePython`) are restricted to the configured working directory:

```bash
./rust-mcp-server --working-dir /var/mcp-safe
```

Path traversal attempts (`../`) are blocked for restricted tools.

### Dangerous Command Blacklist

The `Bash` tool blocks 20 dangerous command patterns by default:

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

Bash command review relies on two heuristic defense lines — the **dangerous command blacklist (20 patterns)** and the **script execution heuristic chain** — each backed by two-step confirmation when hit. Following a user-approved decision, the command injection pattern detection chain has been removed: shell operators (`|`, `&&`, `||`, `;`), command substitution (`$()` in general position, backticks not at command start), and redirection (`<`, `>`) no longer trigger confirmation, and commands containing them generally execute directly (e.g. `cat a | grep b`, `echo a && echo b`, `echo $(whoami)`).

**Still require two-step confirmation:** ① Dangerous command blacklist (20 patterns) — command starts with a blacklist prefix (e.g. `rm -rf /`, `eval $(whoami)`); ② Script execution heuristic chain — interpreter/script-file wrappers (`sh evil.sh`, `cmd /C evil.bat`, `source file`, `. file`, commands starting with backticks) and evasion forms (bare tabs, wide Unicode whitespace, `$IFS`).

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
