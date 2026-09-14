# API Documentation

## Authentication

When the server is started with `--webui-token` (or `MCP_WEBUI_TOKEN`), **most** endpoints require an `Authorization` header. The Bearer prefix is case-insensitive:

```
Authorization: Bearer <token>
```

The following endpoints remain **open** without authentication:
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

All other endpoints—including most `GET` endpoints and all mutating endpoints—require a valid token. If `--webui-token` is not configured, all endpoints are open.

## REST API Endpoints

Base URL: `http://127.0.0.1:2233`

> **Versioning**: The preferred API prefix is `/api/v1/`. The legacy `/api/` prefix is retained as a backward-compatibility layer and routes to the same handlers.

### Tool Management

#### GET /api/tools
Get all tools with their current status.

**Response:**
```json
{
  "tools": [
    {
      "name": "Read",
      "description": "Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory.",
      "enabled": true,
      "call_count": 42,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "Bash",
      "description": "Execute shell commands (cmd/powershell/pwsh on Windows; sh/bash/zsh on Unix). Disabled by default (enabled by the coding, system_admin and full_power presets). Prefer dedicated tools first: cat/head/tail -> Read, sed -> Edit, echo > file -> Write, find -> Glob, grep -> Grep. Synchronous runs obey timeout (default 30, max 300); when that timeout elapses the command is not killed - it is converted into a background command tracked by Monitor. In async_mode the timeout is a watchdog: it kills the process tree, but output produced before the timeout is preserved and the final state reads \"timed out (killed by the timeout watchdog)\"; disable_timeout=true applies no process timeout (async_mode only) and exempts the state from idle cleanup; description labels a background task in Monitor responses. Unknown shell names are rejected (supported values are listed in the error). max_output_chars (default 50000) caps output. Supports stdin, env vars, custom shell path, and working_dir/cwd.",
      "enabled": false,
      "call_count": 5,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Archive",
      "description": "Create, extract, list, or append archives. Formats: zip (deflate/zstd/bzip2/none compression + AES-256 create/extract), 7z (LZMA2 create + AES-256; extract/list; no append), tar, tar.gz/tgz, tar.zst, tar.xz, tar.bz2, and single-file gz/xz/bz2/zst streams (append works for zip and the tar family; single-file streams are rejected). Extract supports include filtering and overwrite=false; list supports list_limit; create supports exclude patterns and a size budget; operations time out after 600s (timeout_secs, 0 = no timeout). 7z header encryption is best-effort: small archives may keep a plaintext header (entry names/sizes readable without a password; contents stay AES-256 encrypted). Not supported: RAR, ISO, CAB, multi-volume archives, tar-family encryption. Restricted to working directory.",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Office",
      "description": "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). operation=read extracts text/images/structure (read_mode (family-scoped): text|outline|images|with_images|comments|info|layouts|paragraph|search; outline lists DOCX paragraph/table indices or PPTX page/shape/notes indices; comments lists DOCX comments with author/date/anchor; info reports document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts lists the PPTX master/layout inventory; paragraph reads one DOCX paragraph by paragraph_index with its style/heading facts; search reports find_text matches with match_case/whole_word as paragraph_index or slide_index+shape_index plus position/context; sheet_name, image_dpi, image_format, password for encrypted PDFs, page_index to read a single page of a PDF); operation=create builds a new document (markdown/blocks/paragraphs/sheets/csv/slides/cells; slides take title/content/layout/elements/notes) - fails if the file exists; operation=create_from_template fills a template DOCX with markdown or blocks content; operation=insert/replace/delete/format/insert_table/insert_image edit DOCX/PPTX content and set_cell edits DOCX/XLSX cell values (blocks, format_options, table_options, image_options with the insertion-time rotation/crop/grayscale transform, end_text, shape_index; replace also needs find_text (shape_index only narrows the search); insert with location=\"placeholder\" fills a p:ph placeholder named by element_type); operation=replace_text rewrites text (docx/pptx/xlsx); operation=add_slide/move_slide/set_notes/delete_slide manage PPTX slide structure (add_slide takes title/content like create, plus layout/elements/source_slide_index/notes; delete removes the shape addressed by shape_index or element_type+table_index, never the slide itself; set_notes replaces the whole notes text; chart_data replaces the data of an existing chart through operation=set_chart_data with slide_index+shape_index; the chart type and the series/point counts must match, and pie/doughnut/bubble accept a single series only; each series name becomes that series' title/legend text and the workbook header, and an optional series color writes its fill); operation=set_properties writes DOCX/PPTX document properties or PDF Info (creator/producer/creation_date/modification_date for PDF); operation=merge_documents merges DOCX files (merge_paths, page_breaks) and pdf_merge keeps the pages of 'path' and appends merge_paths after them; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages edit PDFs (password decrypts an encrypted input and the output is not encrypted; rotation, page_indices, output_path/output_dir, to_index with page_index or page_indices for pdf_move_page, pdf_insert_text position_x/position_y/font_size/color/font_file). All create/edit paths restricted to working directory; read paths unrestricted (same as Read). Parameters are scoped to their operation: passing one to an operation that does not consume it returns an explicit error. For cell-level ipynb editing use NotebookEdit.",
      "enabled": false,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": true
    },
    {
      "name": "Diff",
      "description": "Compare text, files, or directories. Output formats: unified (standard @@ hunks, default), inline_unified (compact inline), side_by_side, summary, inline (word-level). Supports git_diff_file, ignore_blank_lines, and configurable context_lines. Compares against HEAD.",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    },
    {
      "name": "NoteStorage",
      "description": "The AI assistant's short-term memory scratchpad. Creates, lists, reads, updates, deletes, searches, and appends notes. Supports export to JSON and import from JSON (import restores title/content/tags/category only: exported ids and timestamps are not preserved - each imported note gets a fresh id and current timestamps). Notes are stored only in memory and auto-expire after 30 minutes of inactivity.",
      "enabled": true,
      "call_count": 0,
      "is_calling": false,
      "is_busy": false,
      "is_dangerous": false
    }
  ]
}
```

**Fields:**
- `name`: Tool identifier
- `description`: Human-readable description
- `enabled`: Whether the tool is currently enabled
- `call_count`: Total number of calls
- `is_calling`: Whether tool is currently being called
- `is_busy`: Whether concurrency limit is reached
- `is_dangerous`: Whether tool performs dangerous operations

#### GET /api/tool/{name}/stats
Get detailed statistics for a specific tool.

**Response:**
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

**Fields:**
- `name`: Tool name
- `total_calls`: Total number of calls since startup
- `recent_calls_15min`: Calls in last 15 minutes
- `stats_history`: Array of call counts per 5-minute interval (last 2 hours)
- `recent_call_times`: Timestamps of recent calls

#### GET /api/tool/{name}/detail
Get detailed information about a tool.

**Response:**
```json
{
  "name": "Read",
  "description": "Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory.",
  "usage": "Usage: Provide a 'path' parameter with optional 'start_line' and 'end_line'...",
  "enabled": true,
  "is_dangerous": false
}
```

#### POST /api/tool/{name}/enable
Enable or disable a tool.

**Request:**
```json
{
  "enabled": false
}
```

**Response:**
```json
{
  "success": true,
  "tool": "Read",
  "enabled": false
}
```

**Persistence:** The change is written to `config.json` immediately. If persistence fails, the endpoint returns `500 Internal Server Error`.

#### POST /api/tools/batch-enable
Enable or disable multiple tools at once.

**Request:**
```json
{
  "tools": ["Read", "Write", "Bash"],
  "enabled": true
}
```

**Response:**
```json
{
  "success": true,
  "enabled": true,
  "changed": ["Read", "Write", "Bash"],
  "failed": []
}
```

**Persistence:** After processing, `config.disable_tools` is updated and saved to `config.json`. If persistence fails, the endpoint returns `500 Internal Server Error`.

### Tool Presets

#### GET /api/tool-presets
Get all available tool presets.

**Response:**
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
Get the currently active preset name.

**Response:**
```json
{
  "success": true,
  "preset": "coding"
}
```

#### POST /api/tool-presets/apply/{name}
Apply a tool preset. This atomically enables/disables tools according to the preset configuration.

**Response:**
```json
{
  "success": true,
  "preset": "coding"
}
```

**Persistence:** The preset name and resulting `disable_tools` list are saved to `config.json`. If persistence fails, the endpoint returns `500 Internal Server Error`.

**Available presets:**
- `minimal`: Safe read-only tools + sandboxed Python (7 tools, `ExecutePython` fs=false)
- `coding`: Development-focused tools including file editing, task management, and command execution (18 tools, `ExecutePython` fs=true)
- `data_analysis`: Data analysis tools including Python, Diff, Archive, and web tools (14 tools, `ExecutePython` fs=true)
- `system_admin`: System administration tools including system info, processes, commands, and file operations (17 tools, `ExecutePython` fs=true)
- `research`: Research & documentation tools including web search, web fetch, and file reading (9 tools, `ExecutePython` fs=false)
- `full_power`: All 20 tools enabled (`ExecutePython` fs=true)

### Server Status

#### GET /api/v1/status
Alias for `/api/v1/tools`. Returns all tools with status.

> **Deprecated**: Use `GET /api/v1/tools` instead. This endpoint is kept for backward compatibility.

#### GET /api/server-status
Get server runtime status.

**Response:**
```json
{
  "current_calls": 2,
  "max_concurrency": 10,
  "mcp_running": true
}
```

**Fields:**
- `current_calls`: Number of currently executing tool calls
- `max_concurrency`: Maximum allowed concurrent calls
- `mcp_running`: Whether MCP service is running

### Configuration

#### GET /api/config
Get current server configuration.

**Response:**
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
Update configuration (limited options).

**Request:**
```json
{
  "max_concurrency": 20
}
```

**Response:**
```json
{
  "success": true,
  "message": "Configuration updated.",
  "changes": ["max_concurrency: 20"],
  "restart_required": false
}
```

**Updatable fields:**
- `webui_host`
- `webui_port`
- `mcp_host`
- `mcp_port`
- `max_concurrency` (range: 1-1000)
- `working_dir`
- `log_level` (`"trace"`, `"debug"`, `"info"`, `"warn"`, `"error"`)
- `system_prompt`

**Note:** Changes to `mcp_host`, `mcp_port`, `webui_host`, `webui_port`, `log_level`, or `working_dir` require a server restart to take full effect. The response will include `restart_required: true` when this is the case.

**Persistence:** This endpoint updates `AppConfig` and writes the changes to `config.json` in the executable directory immediately. On the next startup, the server will load from this file if it exists.

### System Metrics

#### GET /api/system-metrics
Get real-time system resource usage.

**Response:**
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

**Fields:**
- `cpu_percent`: Global CPU usage percentage (0-100)
- `memory_total`: Total physical memory in bytes
- `memory_used`: Used physical memory in bytes
- `memory_percent`: Memory usage percentage (0-100)
- `cpu_cores`: Number of logical CPU cores
- `uptime_seconds`: System uptime in seconds
- `load_average`: 1min, 5min, 15min average load (may be zero on Windows)
- `process_count`: Total number of running processes

### MCP Service Control

#### POST /api/mcp/start
Toggle the `mcp_running` state flag to `true`. This does not actually start a new MCP process; a full restart requires an external process manager.

**Response:**
```json
{
  "success": true,
  "message": "MCP service status set to running. Note: full restart requires process manager."
}
```

#### POST /api/mcp/stop
Toggle the `mcp_running` state flag to `false`. This does not actually stop the underlying MCP process; a full restart requires an external process manager.

**Response:**
```json
{
  "success": true,
  "message": "MCP service status set to stopped. Note: full shutdown requires process manager."
}
```

#### POST /api/mcp/restart
Returns an error because in-process MCP restart is not supported. Use an external process manager to restart the server.

**Response:**
```json
{
  "success": false,
  "error": "In-process MCP restart is not supported. Please restart the server process using your process manager."
}
```

### Python Filesystem Access Toggle

#### GET /api/python-fs-access
Get the current filesystem access status for the `ExecutePython` tool.

**Response:**
```json
{
  "success": true,
  "enabled": false
}
```

#### POST /api/python-fs-access
Enable or disable filesystem access for the `ExecutePython` tool.

**Request:**
```json
{
  "enabled": true
}
```

**Response:**
```json
{
  "success": true,
  "enabled": true
}
```

**Note:** With filesystem access disabled (default), `ExecutePython` runs in sandbox mode where the filesystem primitives (`builtins.open`, `_io.open`, `io.open`, `os`/`nt`/`posix` entry points) raise `OSError`, and the metadata predicates `os.path.{exists,isfile,isdir,lexists,islink,isjunction}` plus `pathlib.Path.{exists,is_dir,is_file}` **return `False`** (no existence oracle; reads and writes stay blocked). With filesystem access enabled, the wrapped entry points are limited to the configured working directory, relative paths resolve against the interpreter working directory, out-of-tree metadata predicates return `False`, and `os.chdir` rejects targets outside the tree without touching the process cwd. Pre-existing boundary: with filesystem access enabled, `os.open` / `pathlib.Path.open` are not wrapped, so absolute paths may still reach outside the working directory. Python subprocesses are not covered by the Bash dangerous-command review, and `os.environ` is a per-call overlay that never modifies the server process.

### Search

#### GET /api/search?q={query}
Search tools by name or description.

**Response:**
```json
["Read","Grep","Glob"]
```

### Version Information

#### GET /api/version
Get server version and metadata.

**Response:**
```json
{
  "name": "rust-mcp-server",
  "version": "0.6.0",
  "description": "A high-performance MCP server with WebUI control panel"
}
```

### Real-time Updates (SSE)

#### GET /api/v1/events
Server-Sent Events endpoint for real-time updates.

**Event Types:**

##### ToolCallCount
Triggered when a tool's call count changes.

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
Triggered when a tool is enabled or disabled.

```json
{
  "type": "ToolEnabled",
  "tool": "Read",
  "enabled": true
}
```

##### McpServiceStatus
Triggered when MCP service status changes.

```json
{
  "type": "McpServiceStatus",
  "running": true
}
```

##### ConcurrentCalls
Triggered when concurrent call count changes.

```json
{
  "type": "ConcurrentCalls",
  "current": 2,
  "max": 10
}
```

##### Log
Triggered for every log record emitted by the `rust_mcp_server` crate at `INFO` level or above (feeds the WebUI terminal panel); records with a blank message are skipped.

```json
{
  "type": "Log",
  "level": "info",
  "message": "Tool 'Read' call started"
}
```

`level` is the record's severity (`info`, `warn`, or `error`); `message` is truncated to 512 characters.

## MCP Protocol

The MCP service uses JSON-RPC 2.0 over streamable HTTP (stateless + JSON responses, no `Mcp-Session-Id`). The server does not declare the `tools.listChanged` capability and does not push `notifications/tools/list_changed`; clients should re-list tools on demand.

Base URL: `http://127.0.0.1:3344/mcp`

### Initialize

Request:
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

### List Tools

Request:
```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "method": "tools/list"
}
```

Response:
```json
{
  "jsonrpc": "2.0",
  "id": 2,
  "result": {
    "tools": [
      {
        "name": "Read",
        "description": "Read a text file or image with format auto-detection. mode: auto (default), text, or media. Text mode: start_line is 1-based (default 1; negative reads from the end, e.g. -100, abs value cap 500), end_line is inclusive (default 500), line_numbers default true, highlight_line spotlights one displayed line, offset_chars is an alternative to start_line, and column_offset continues a line that the truncation footer reports as cut; max_chars defaults to 15000 and is capped at 500000; page through large files by adjusting start_line/end_line; output_format=\"json\" restores the legacy JSON structure. Media mode: base64 image for vision models (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return conversion guidance instead of an image; single images over 8 MB are rejected with guidance). Batch mode via 'paths'. Not restricted to working directory.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "path": {"type": "string", "description": "File path (auto mode)"},
            "mode": {"type": "string", "enum": ["auto", "text", "media"], "description": "Reading mode (default: auto): auto detects text/image; text forces plain text; media returns an image block (BMP/TIFF/ICO auto-converted to PNG when decodable; SVG/AVIF/HEIC return guidance; single images over 8 MB rejected)"},
            "start_line": {"type": "integer", "description": "Starting line number, 1-based (1 = first line, default: 1); negative values read from the end of the file (abs capped at 500), cannot be combined with end_line/offset_chars; 0 is invalid"},
            "end_line": {"type": "integer", "description": "Ending line number, 1-based and INCLUSIVE (default: 500); must be >= start_line"},
            "offset_chars": {"type": "integer", "description": "Character offset to start reading (alternative to start_line)"},
            "max_chars": {"type": "integer", "description": "Maximum characters to return (default: 15000, capped at 500000)"},
            "column_offset": {"type": "integer", "description": "Zero-based character offset within the first displayed line (forward reads only); continues a line that the truncation footer reports as cut; cannot be combined with a negative start_line or offset_chars"},
            "line_numbers": {"type": "boolean", "description": "Prefix each line with its 1-based line number (default: true)"},
            "highlight_line": {"type": "integer", "description": "Line number to highlight (1-based, equals the displayed line number)"},
            "output_format": {"type": "string", "description": "Output format: \"text\" (default, plain text with footer hints) or \"json\" (legacy JSON structure, compat fallback); not applicable to media mode"},
            "paths": {
              "type": "array",
              "items": {
                "type": "object",
                "properties": {
                  "path": {"type": "string"},
                  "mode": {"type": "string", "description": "Reading mode (same options as ReadParams.mode)"},
                  "start_line": {"type": "integer", "description": "Starting line number, 1-based (1 = first line, default: 1); negative values read from the end of the file (abs capped at 500), cannot be combined with end_line/offset_chars; 0 is invalid"},
                  "end_line": {"type": "integer", "description": "Ending line number, 1-based and INCLUSIVE (default: 500); must be >= start_line"},
                  "offset_chars": {"type": "integer"},
                  "max_chars": {"type": "integer"},
                  "line_numbers": {"type": "boolean", "description": "Prefix each line with its 1-based line number (default: true)"},
                  "highlight_line": {"type": "integer", "description": "Line number to highlight (1-based, equals the displayed line number)"},
                  "output_format": {"type": "string", "description": "Output format: \"text\" (default, plain text with footer hints) or \"json\" (legacy JSON structure, compat fallback); not applicable to media mode"}
                },
                "required": ["path"]
              }
            }
          }
        }
      },
      {
        "name": "Edit",
        "description": "Edit one or more text files in a single batch. Text modes: string_replace (default), line_replace, insert, delete, patch. In string_replace the old_string is taken verbatim from the Read output view (LF line endings, even for CRLF files); occurrence: 1=first (default), 2=second, 0=all. line_replace/insert/delete use 1-based line numbers. Restricted to working directory; can create new files.",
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
                  "start_line": {"type": "integer", "description": "Start line (1-based, inclusive)"},
                  "end_line": {"type": "integer", "description": "End line (1-based, inclusive)"},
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
        "description": "Create, read, and edit Office documents (DOCX/PPTX/XLSX/PDF/IPYNB). operation=read extracts text/images/structure (read_mode (family-scoped): text|outline|images|with_images|comments|info|layouts|paragraph|search; outline lists DOCX paragraph/table indices or PPTX page/shape/notes indices; comments lists DOCX comments with author/date/anchor; info reports document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata; layouts lists the PPTX master/layout inventory; paragraph reads one DOCX paragraph by paragraph_index with its style/heading facts; search reports find_text matches with match_case/whole_word as paragraph_index or slide_index+shape_index plus position/context; sheet_name, image_dpi, image_format, password for encrypted PDFs, page_index to read a single page of a PDF); operation=create builds a new document (markdown/blocks/paragraphs/sheets/csv/slides/cells; slides take title/content/layout/elements/notes) - fails if the file exists; operation=create_from_template fills a template DOCX with markdown or blocks content; operation=insert/replace/delete/format/insert_table/insert_image edit DOCX/PPTX content and set_cell edits DOCX/XLSX cell values (blocks, format_options, table_options, image_options with the insertion-time rotation/crop/grayscale transform, end_text, shape_index; replace also needs find_text (shape_index only narrows the search); insert with location=\"placeholder\" fills a p:ph placeholder named by element_type); operation=replace_text rewrites text (docx/pptx/xlsx); operation=add_slide/move_slide/set_notes/delete_slide manage PPTX slide structure (add_slide takes title/content like create, plus layout/elements/source_slide_index/notes; delete removes the shape addressed by shape_index or element_type+table_index, never the slide itself; set_notes replaces the whole notes text; chart_data replaces the data of an existing chart through operation=set_chart_data with slide_index+shape_index; the chart type and the series/point counts must match, and pie/doughnut/bubble accept a single series only; each series name becomes that series' title/legend text and the workbook header, and an optional series color writes its fill); operation=set_properties writes DOCX/PPTX document properties or PDF Info (creator/producer/creation_date/modification_date for PDF); operation=merge_documents merges DOCX files (merge_paths, page_breaks) and pdf_merge keeps the pages of 'path' and appends merge_paths after them; operation=pdf_delete_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_merge/pdf_rotate_page/pdf_insert_page/pdf_move_page/pdf_extract_pages edit PDFs (password decrypts an encrypted input and the output is not encrypted; rotation, page_indices, output_path/output_dir, to_index with page_index or page_indices for pdf_move_page, pdf_insert_text position_x/position_y/font_size/color/font_file). All create/edit paths restricted to working directory; read paths unrestricted (same as Read). Parameters are scoped to their operation: passing one to an operation that does not consume it returns an explicit error. For cell-level ipynb editing use NotebookEdit.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "operation": {"type": "string", "enum": ["read", "create", "create_from_template", "insert", "replace", "delete", "format", "insert_table", "insert_image", "add_slide", "move_slide", "set_notes", "set_chart_data", "delete_slide", "set_cell", "set_properties", "replace_text", "merge_documents", "pdf_delete_page", "pdf_insert_image", "pdf_insert_text", "pdf_replace_text", "pdf_merge", "pdf_rotate_page", "pdf_insert_page", "pdf_move_page", "pdf_extract_pages"], "description": "27 operations."},
            "file_type": {"type": "string", "enum": ["docx", "pptx", "xlsx", "pdf", "ipynb"], "description": "File type; required for read and create/create_from_template (docx covers .doc, pptx covers .ppt, xlsx covers .xls)"},
            "path": {"type": "string", "description": "Target file path. read paths are not restricted to the working directory; create/edit paths are restricted."},
            "read_mode": {"type": "string", "enum": ["text", "outline", "images", "with_images", "comments", "info", "layouts", "paragraph", "search"], "description": "read mode (family-scoped): docx = text|with_images|images|outline|comments|info|paragraph|search; pptx = text|images|outline|info|layouts|search; xlsx/ipynb = text|info; pdf = text|images|info; doc = text|with_images|images; ppt = text|images; xls = text. outline: structure listing with paragraph/table/shape indices and notes; comments: DOCX comment entries (author/date/anchor paragraph); info: document properties and stats (docx/pptx/xlsx/ipynb) or PDF metadata (format pdf_info); layouts: PPTX master/layout/placeholder inventory; paragraph: one DOCX paragraph by paragraph_index (style/heading facts); search: find_text matches with match_case/whole_word reported as paragraph_index or slide_index+shape_index"},
            "sheet_name": {"type": "string", "description": "XLS/XLSX: specific sheet name to read"},
            "image_dpi": {"type": "integer", "description": "DPI for PDF/PPTX page image rendering, default 150"},
            "image_format": {"type": "string", "enum": ["png", "jpg"], "description": "Image output format for PDF/PPTX rendering (default: png)"},
            "markdown": {"type": "string", "description": "Markdown content for creating DOCX/PDF (also the content source for insert/replace/insert_table); mutually exclusive with blocks"},
            "blocks": {"type": "array", "items": {"type": "object"}, "description": "DOCX structured content blocks (paragraph/heading/list/table/image/page_break/toc/hyperlink/quote/code) for create/insert/replace; mutually exclusive with markdown"},
            "paragraphs": {"type": "array", "items": {"type": "string"}, "description": "DOCX: array of paragraph texts"},
            "sheets": {"type": "array", "items": {"type": "object"}, "description": "XLSX: array of sheet data"},
            "csv": {"type": "string", "description": "XLSX: CSV content to build sheets"},
            "slides": {"type": "array", "items": {"type": "object"}, "description": "PPTX: array of slide data (per slide: title/content/layout/elements/notes)"},
            "cells": {"type": "array", "items": {"type": "object"}, "description": "IPYNB: array of cells"},
            "template_path": {"type": "string", "description": "Template DOCX path for create_from_template (restricted to working directory)"},
            "old_string": {"type": "string", "description": "replace_text: text to replace (document-level for docx/pptx, whole-sheet rebuild for xlsx)"},
            "new_string": {"type": "string", "description": "replace_text: replacement text"},
            "occurrence": {"type": "integer", "description": "replace_text: 1=first (default), 0=all occurrences; read_mode=search: 0=all, n=the n-th match"},
            "find_text": {"type": "string", "description": "Anchor text for insert/replace/delete, or the search term of read_mode=\"search\"; read_mode=\"paragraph\" does not accept it (that mode addresses one paragraph by paragraph_index, and passing find_text fails loudly)"},
            "location": {"type": "string", "description": "Placement relative to find_text: before | after | replace | block_below | block_between (block_below/block_between are DOCX replace/delete block semantics; block_between also takes end_text). location=\"placeholder\" (PPTX insert) fills the p:ph placeholder selected by element_type instead"},
            "element_type": {"type": "string", "description": "delete (find_text path): paragraph | table | image | heading | any; insert + location=\"placeholder\" (PPTX): the placeholder type name (title/body/ctrTitle/subTitle/obj..., optional \"type=\" prefix), idx=<n>, or a bare number"},
            "format_type": {"type": "string", "description": "Format shortcut: bold | italic | heading1..6 | strikethrough (DOCX); bold | italic | underline | strikethrough | hyperlink (PPTX)"},
            "format_options": {"type": "object", "description": "Structured formatting for operation=format (DOCX targets auto/text/paragraph/table/document; PPTX targets text/paragraph/background; target_ref selects paragraph_index/table_index/char_range)"},
            "table_options": {"type": "object", "description": "insert_table: DOCX accepts style | header | header_fill | alternating_rows | alternating_fill | border | layout | width | column_widths | align | cell_padding | cell_margins | merge | vertical_align | cell_fill; PPTX accepts the subset header | header_fill | column_widths | align | vertical_align. With explicit column_widths the PPTX table ext@cx is the sum of the column widths"},
            "image_path": {"type": "string", "description": "Image file path for insert_image (restricted to working directory)"},
            "image_width": {"type": "number", "description": "Image width in inches for insert_image (DOCX only; PPTX rejects it - use placement instead)"},
            "slide_index": {"type": "integer", "description": "PPTX: slide index (0-based); add_slide: insert position (default append); move_slide: source slide; set_notes/delete_slide/set_chart_data: target slide"},
            "shape_index": {"type": "integer", "description": "PPTX: address a shape by its index in p:spTree (the same order read_mode=outline reports): format/delete address that shape directly; replace still requires find_text to select the text and uses shape_index only to narrow the search to that shape (use replace_text to rewrite a shape's whole text)"},
            "page_index": {"type": "integer", "description": "PDF: page index (0-based); read_mode=text reads just that page, and it targets/anchors pdf_rotate_page/pdf_insert_page/pdf_insert_image/pdf_insert_text/pdf_replace_text/pdf_delete_page/pdf_move_page"},
            "table_index": {"type": "integer", "description": "Table index (0-based) for set_cell/delete"},
            "row_index": {"type": "integer", "description": "set_cell / format target=table (DOCX): row index (0-based; DOCX resolves merged regions by grid column). set_cell addresses the raw cell order"}, 
            "col_index": {"type": "integer", "description": "set_cell / format target=table (DOCX): column index (0-based, counted over grid columns)"},
            "cell_text": {"type": "string", "description": "set_cell: new cell text"},
            "merge_paths": {"type": "array", "items": {"type": "string"}, "description": "Source file paths: PDF files for pdf_merge (kept in the page order of path, appended after its pages), DOCX files for merge_documents (each restricted to working directory)"},
            "page_breaks": {"type": "boolean", "description": "merge_documents: insert a page break before each appended source document (default: true)"},
            "end_text": {"type": "string", "description": "replace/delete with location=block_between: text of the terminating anchor"},
            "properties": {"type": "object", "description": "set_properties: DOCX/PPTX document properties (title/author/subject/keywords/comments in core.xml, category in app.xml); PDF writes Info (title/author/subject/keywords/creator/producer/creation_date/modification_date); create also reads properties.author for the creator"},
            "image_options": {"type": "object", "description": "insert_image (DOCX): size/alignment override ({height, width, align}) plus the insertion-time transform {rotation (multiple of 90), crop {x, y, width, height} in source-image pixels, grayscale}. The source file is never modified; PPTX rejects image_options - use placement instead"},
            "elements": {"type": "array", "items": {"type": "object"}, "description": "add_slide (PPTX): slide elements (text_box/table/chart/image/shape/connector/background); images and charts carry their parts over"},
            "layout": {"type": "string", "description": "add_slide (PPTX): layout of the new slide (crate preset names or the deck's own layout names)"},
            "source_slide_index": {"type": "integer", "description": "add_slide (PPTX): copy this existing slide instead of building a new one; mutually exclusive with elements/layout"},
            "title": {"type": "string", "description": "add_slide (PPTX): title of the new slide (written into the layout title placeholder, addressable later through insert location=\"placeholder\"; mutually exclusive with source_slide_index)"},
            "content": {"type": "array", "items": {"type": "string"}, "description": "add_slide (PPTX): bullet points of the new slide, written into the layout body placeholder (mutually exclusive with source_slide_index)"},
            "to_index": {"type": "integer", "description": "move_slide (PPTX): target position (0-based)"},
            "notes": {"type": "string", "description": "add_slide/set_notes (PPTX): speaker notes; an empty string clears them (set_notes), which replaces the whole notes text of the slide (no append form)"},
            "paragraph_index": {"type": "integer", "description": "DOCX paragraph index (0-based, same order as read_mode=outline [pN]); insert/replace/delete/format, and read_mode=paragraph. Mutually exclusive with find_text"}, 
            "placement": {"type": "object", "description": "PPTX insert_image/insert_table geometry {left, top, width, height} in inches; omitted values keep the fixed defaults"}, 
            "chart_data": {"type": "object", "description": "set_chart_data (PPTX): {categories, series: [{name, values, color?}]} replaces the data of the chart addressed by slide_index+shape_index. Same chart type and series/point counts required; pie/doughnut/bubble accept a single series; each series name replaces that series’ title/legend text and the workbook header, an optional color writes the series fill. Nothing is written when validation fails"}, 
            "match_case": {"type": "boolean", "description": "read_mode=search: case-sensitive matching (default: false)"}, 
            "whole_word": {"type": "boolean", "description": "read_mode=search: only match whole words (default: false)"}, 
            "password": {"type": "string", "description": "Encrypted PDF input (read/pdf_* operations and set_properties on a PDF). Never echoed back in responses, previews or logs"}, 
            "rotation": {"type": "integer", "description": "pdf_rotate_page: rotation in degrees"}, 
            "page_indices": {"type": "array", "items": {"type": "integer"}, "description": "pdf_delete_page/pdf_extract_pages/pdf_move_page: 0-based page indices (multi-page); pdf_move_page moves them as one block in the given order, starting at to_index"}, 
            "output_path": {"type": "string", "description": "pdf_extract_pages: single-file output path (mutually exclusive with output_dir)"}, 
            "output_dir": {"type": "string", "description": "pdf_extract_pages: split output directory ({stem}_page_{n}.pdf per page, never overwrites)"}, 
            "position_x": {"type": "number", "description": "pdf_insert_text: x position in PDF points (default 72)"}, 
            "position_y": {"type": "number", "description": "pdf_insert_text: y position in PDF points (default 700)"}, 
            "font_size": {"type": "number", "description": "pdf_insert_text: font size (default 12)"}, 
            "color": {"type": "string", "description": "pdf_insert_text: text color as RRGGBB"}, 
            "font_file": {"type": "string", "description": "pdf_insert_text: font file (restricted to the working directory; TrueType/glyf outlines only, max 64 MiB)"}
          },
          "required": ["operation", "path"]
        }
      },
      {
        "name": "Git",
        "description": "Run git commands (status, diff, log, show, branch, tag, blame, init, add, commit, config, checkout, merge, reset, stash, remote, clone, fetch, pull, push) with or without a system git install: engine=auto (default) uses system git when available and falls back to the built-in libgit2 engine; engine=libgit2 or engine=system forces one engine. Reads use rev/path filters, max_count, format/stat/cached and blame line ranges; the system engine maps the same structured parameters (rev, cached, format, stat, context_lines, max_chars, all), and an unresolvable rev or path is an explicit error. Writes are opt-in (--git-allow-write / MCP_GIT_ALLOW_WRITE / config.json \"git_allow_write\") and always run on the built-in engine: init, add (paths/all), commit (message, all, author_name/author_email; completes an in-progress merge with both parents), branch and tag create/delete (name/create/delete/force/start_point), config (get/set repository-level user.name and user.email; core.autocrlf readable), checkout (target, create, start_point, force), merge (rev; sub_action start|continue|abort; a conflict keeps MERGE_HEAD and is finished by commit or merge continue), reset (rev, mode soft|mixed|hard), stash (sub_action list|push|pop|apply|show|drop; a conflicted pop keeps the stash entry for a later drop). Network actions are opt-in too (--git-allow-network / MCP_GIT_ALLOW_NETWORK / \"git_allow_network\") and accept only https remotes or local paths (fetch/pull/push local endpoints must be inside the working directory; clone sources may be any local path): clone (url/dest/branch), fetch, pull (remote/branch/ff_only), push (remote/refspecs/force), remote (add; listing remotes is a read action and stays enabled). Every https URL passes the SSRF check and, when git_allowed_hosts is set, the host allow-list; auth{username,password} credentials are never echoed. Read paths are unrestricted; write paths must stay inside the working directory.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "action": {"type": "string", "description": "status, diff, log, show, branch, tag, blame (read; remote listing is read too) | init, add, commit, config, checkout, merge, reset, stash (write) | remote add, clone, fetch, pull, push (network)"},
            "engine": {"type": "string", "description": "Engine for read actions: auto (default), libgit2, or system; writes and network actions always use the built-in libgit2 engine"},
            "repo_path": {"type": "string", "description": "Repository path (default: the working directory)"},
            "path": {"type": "string", "description": "Path filter (diff/log/show)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Extra git CLI arguments; requires engine=\"system\" (the built-in engine rejects it with migration guidance)"},
            "timeout_secs": {"type": "integer", "description": "Operation timeout in seconds (default: 30 read / 60 write / 300 network; max: 3600)"},
            "rev": {"type": "string", "description": "Revision for diff/log/show/blame (default: HEAD), the merge target, or the reset target"},
            "format": {"type": "string", "description": "status: default | porcelain; log: oneline | medium"},
            "stat": {"type": "boolean", "description": "Diffstat summary instead of the full patch (diff, show)"},
            "cached": {"type": "boolean", "description": "Diff the staged changes against HEAD (diff)"},
            "context_lines": {"type": "integer", "description": "Context lines for diff (default: 3, max: 20)"},
            "max_chars": {"type": "integer", "description": "Maximum characters returned by diff, show and log"},
            "max_count": {"type": "integer", "description": "Maximum number of commits for log (default: 50, max: 1000)"},
            "all": {"type": "boolean", "description": "branch list: include remote-tracking branches (default: true); add: stage all changes; commit: stage tracked changes first"},
            "file_path": {"type": "string", "description": "File path for blame (required)"},
            "start_line": {"type": "integer", "description": "First line for blame (1-based)"},
            "end_line": {"type": "integer", "description": "Last line for blame (1-based)"},
            "name": {"type": "string", "description": "Branch or tag name (branch/tag create·delete)"},
            "create": {"type": "boolean", "description": "Create the branch (branch; omit for the list)"},
            "delete": {"type": "boolean", "description": "Delete a branch or tag"},
            "force": {"type": "boolean", "description": "Force a branch move, tag replace, checkout, or push"},
            "start_point": {"type": "string", "description": "Start point revision for branch creation/checkout (default: HEAD)"},
            "initial_branch": {"type": "string", "description": "Initial branch name for init (default: the engine's default branch)"},
            "paths": {"type": "array", "items": {"type": "string"}, "description": "Paths to stage (add), repository-relative or absolute inside the repository"},
            "message": {"type": "string", "description": "Commit message, tag message (annotated tag), merge/stash message"},
            "author_name": {"type": "string", "description": "Author and committer name override (commit, annotated tag)"},
            "author_email": {"type": "string", "description": "Author and committer email override (commit, annotated tag)"},
            "sub_action": {"type": "string", "description": "merge: start | continue | abort; stash: list | push | pop | apply | show | drop; config: get | set; remote: list | add"},
            "key": {"type": "string", "description": "Config key (config; writable: user.name, user.email; readable: core.autocrlf)"},
            "value": {"type": "string", "description": "Config value (config set; control characters are rejected)"},
            "target": {"type": "string", "description": "Checkout target: branch name or revision"},
            "mode": {"type": "string", "description": "Reset mode: soft | mixed (default) | hard"},
            "index": {"type": "boolean", "description": "Reinstate the index for stash pop/apply (rejected for stash push)"},
            "no_ff": {"type": "boolean", "description": "Always create a merge commit even when a fast-forward is possible (merge)"},
            "abort": {"type": "boolean", "description": "Deprecated alias for merge sub_action=\"abort\""},
            "url": {"type": "string", "description": "Clone source (https:// or a local path; clone sources may be any local path)"},
            "dest": {"type": "string", "description": "Clone destination directory (must be inside the working directory)"},
            "remote": {"type": "string", "description": "Remote name (default: origin) or a remote URL/local path (fetch/pull/push; remote add uses url + name)"},
            "branch": {"type": "string", "description": "Branch name (clone --branch; pull remote branch)"},
            "refspecs": {"type": "array", "items": {"type": "string"}, "description": "Explicit push refspecs, e.g. [\"refs/heads/main:refs/heads/main\"]"},
            "ff_only": {"type": "boolean", "description": "Only allow fast-forward on pull"},
            "auth": {"type": "object", "description": "Credentials for https remotes {\"username\", \"password\"} (password = token/PAT; never echoed, never persisted)"}
          },
          "required": ["action"]
        }
      },
      {
      "name": "ExecutePython",
      "description": "Execute Python code or a .py script in an embedded RustPython interpreter (no CPython dependency). Provide exactly one of code (max 10000 characters) or script_path (a .py file, max 1 MiB, executed as __main__); args become sys.argv[1:] (sys.argv[0] is the script path or \"-c\"); stdin feeds sys.stdin (empty by default, so input() raises EOFError). timeout is in seconds (default 30, clamped to 1-300); the deprecated timeout_ms alias is still accepted and timeout wins. working_dir must stay inside the server working directory and becomes the interpreter working directory (relative paths and os.chdir are confined to it); env adds per-call variables and os.environ is an interpreter-local overlay that never modifies the server process. Assign __result to return a value (code mode also evaluates a trailing expression); returns mode/result/stdout/stderr/exit_code, with stdout and stderr each truncated at max_output_chars (default 50000). All Python standard library modules plus 48 bundled third-party pure-Python distribution packages are frozen into the binary; requests works out of the box (the interpreter's own materialized CA bundle is readable as a read-only asset, while writes stay confined to the working directory); in sandbox mode (no filesystem access) every bundled package works except anyio, aiofiles, loguru and dotenv, which need filesystem access enabled. The process working directory and environment are never modified.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "code": {"type": "string", "description": "Python code to execute (max 10000 characters). Assign __result for the return value; code mode also evaluates a trailing expression. Mutually exclusive with script_path"},
            "script_path": {"type": "string", "description": "Path to a .py script executed as __main__ (max 1 MiB, read-only; relative paths resolve against working_dir). Mutually exclusive with code"},
            "args": {"type": "array", "items": {"type": "string"}, "description": "sys.argv[1:]; sys.argv[0] is the script path (script mode) or \"-c\" (code mode)"},
            "stdin": {"type": "string", "description": "Content fed to sys.stdin; when omitted, sys.stdin is empty and input() raises EOFError"},
            "timeout": {"type": "integer", "minimum": 1, "maximum": 300, "default": 30, "description": "Execution timeout in seconds (default: 30, max: 300)"},
            "timeout_ms": {"type": "integer", "description": "Deprecated millisecond alias; timeout takes precedence when both are given"},
            "working_dir": {"type": "string", "description": "Interpreter working directory (must stay inside the server working directory; relative paths and os.chdir are confined to it)"},
            "env": {"type": "object", "description": "Extra environment variables for this execution only; os.environ is an interpreter-local overlay and the server process environment is never modified"},
            "max_output_chars": {"type": "integer", "default": 50000, "description": "Maximum characters kept for stdout and stderr each before truncation (default: 50000)"}
          },
          "required": []
        }
      },
      {
        "name": "AskUser",
        "description": "Ask the user a question with optional timeout and default_value. Supports multi-choice options via MCP elicitation. Requires client elicitation support: clients that do not declare the elicitation.form capability fail immediately.",
        "inputSchema": {
          "type": "object",
          "properties": {
            "question": {"type": "string", "description": "Question to ask the user (required, max 1000 chars)"},
            "options": {"type": "array", "items": {"type": "string"}, "description": "Optional list of choices (max 10)"},
            "timeout_sec": {"type": "integer", "description": "Timeout in seconds (default: 120, max: 600); legacy alias timeout"},
            "default_value": {"type": "string", "description": "Default value returned when the user does not respond"}
          },
          "required": ["question"]
        }
      }
    ]
  }
}
```

### Call Tool

Request:
```json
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

Success Response (text tool):
```json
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

Error Response:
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

> **Office tool error forms (intentional convention)**: user-actionable problems (invalid `operation`/parameters, unsupported combinations) are returned inside a normal `tools/call` result — a `success: false` JSON body with guidance, or plain guidance text; the read face returns path-resolution and I/O failures as protocol-level JSON-RPC errors, while the create/edit faces report all failures — including path checks and system errors — as `success: false` JSON results.

## Error Codes

### JSON-RPC Error Codes

| Code | Meaning | Description |
|------|---------|-------------|
| -32700 | Parse error | Invalid JSON |
| -32600 | Invalid Request | Invalid JSON-RPC request |
| -32601 | Method Not Found | Unknown method |
| -32602 | Invalid Params | Invalid method parameters |
| -32603 | Internal Error | Internal server error |
| -32000 | Server Error | Generic server error |
| -32001 | Tool Disabled | Tool is currently disabled |
| -32002 | Security Error | Security check failed |

### HTTP Status Codes

| Status | Endpoint | Meaning |
|--------|----------|---------|
| 200 | All | Success |
| 400 | `/api/config`, `/api/tool/{name}/enable` | Invalid parameters (e.g., out-of-range concurrency, invalid log_level) |
| 401 | Mutating endpoints (`POST`, `PUT`, `DELETE`) when `--webui-token` is set | Missing or invalid Bearer token |
| 404 | `/api/tool/{name}/*`, `/api/search`, unknown `/api/*` routes | Tool not found or endpoint does not exist |
| 500 | All | Internal server error |

**Error Response Body (REST API):**
```json
{
  "success": false,
  "error": "Tool 'unknown_tool' not found"
}
```

## Examples

### Enable a Tool

```bash
curl -X POST http://127.0.0.1:2233/api/v1/tool/Bash/enable \
  -H "Content-Type: application/json" \
  -H "Authorization: Bearer <token>" \
  -d '{"enabled": true}'
```

### Get Tool Statistics

```bash
curl http://127.0.0.1:2233/api/v1/tool/Read/stats \
  -H "Authorization: Bearer <token>"
```

### Call MCP Tool via HTTP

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

### Listen to SSE Events

```bash
curl http://127.0.0.1:2233/api/v1/events
```

---

中文版本请查看 [api-zh.md](api-zh.md)
