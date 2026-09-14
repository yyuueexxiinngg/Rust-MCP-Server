# Security Guide

## Overview

Rust MCP Server implements multiple layers of security to protect against malicious use while providing powerful capabilities for AI assistants.

## Security Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                    Security Layers                          │
├─────────────────────────────────────────────────────────────┤
│  Layer 1: Working Directory Restriction                     │
│  └── All file ops restricted to configured directory        │
├─────────────────────────────────────────────────────────────┤
│  Layer 2: Dangerous Command Blacklist (22 patterns)         │
│  └── Blocks rm, format, dd, fork bomb, etc.                 │
├─────────────────────────────────────────────────────────────┤
│  Layer 3: Script Execution Heuristic Detection              │
│  └── Detects interpreter/script-file wrappers               │
├─────────────────────────────────────────────────────────────┤
│  Layer 4: Two-Step Confirmation                             │
│  └── User must confirm dangerous operations                 │
├─────────────────────────────────────────────────────────────┤
│  Layer 5: Audit Logging                                     │
│  └── All commands logged with context                       │
├─────────────────────────────────────────────────────────────┤
│  Layer 6: Resource Limits                                   │
│  └── Concurrency limits, timeouts, output/file size limits  │
├─────────────────────────────────────────────────────────────┤
│  Layer 7: Python Sandbox                                    │
│  └── Filesystem function interception, blocked open(), path restriction │
├─────────────────────────────────────────────────────────────┤
│  Layer 8: HTTP SSRF Protection                              │
│  └── Private IP blocking, per-hop redirect checks, limits   │
├─────────────────────────────────────────────────────────────┤
│  Layer 9: Bearer Token Authentication                       │
│  └── Optional `Authorization: Bearer <token>` on mutating   │
│      WebUI endpoints                                        │
├─────────────────────────────────────────────────────────────┤
│  Layer 10: CORS Restriction                                 │
│  └── Origins limited to localhost / 127.0.0.1 / ::1 + null  │
└─────────────────────────────────────────────────────────────┘
```

## Security Features

### 1. Working Directory Restriction

Write operations (Write, Edit, Office create/edit, FileOps, Bash, ExecutePython, Archive, Diff, NotebookEdit, and the `Git` tool's write/network actions) are restricted to a configurable working directory to prevent unauthorized modification of sensitive system files. Read-only tools (Glob, Read, Office read, Grep, NoteStorage) and the `Git` tool's read actions can access any path on the filesystem. PDF edits decrypt an encrypted input in memory; the produced file is never encrypted (Section 15).

**Note on `Git`**: Read actions are not restricted to the working directory (same as the other read-only tools). Write and network actions are **off by default** and gated by `git_allow_write` / `git_allow_network`; when enabled, write paths (`repo_path`, `paths`, and the repository root discovered from them) must stay inside the working directory, and checkout/merge/reset-hard refuse to write through a pre-existing directory symlink or junction that resolves outside the working tree. Network remotes are https or local paths only, checked with the Web tools' SSRF rules plus the optional `git_allowed_hosts` allow-list, and credentials are never echoed or persisted. Details in Section 14.

**Note on `Archive`**: The archive tool validates all source paths, destination paths, and archive paths against the working directory. Extracted files cannot escape the working directory: entry names go through `safe_extract_path` normalization (backslashes to `/`, leading `/` stripped, drive letters and `..` components rejected), and every existing path component is canonicalized to block symlink escapes. Extraction enforces ZIP bomb protection (max total 1 GB, max entry 100 MB, max 10,000 entries, max compression ratio 100× — the ratio gate applies to zip only; `max_uncompressed`/`max_entries` are configurable), shared by zip, the tar family, single-stream formats, and 7z. Symlinks in archive entries are skipped during both creation and extraction with warning logs. Non-UTF-8 ZIP entry names are decoded with a three-tier strategy (strict UTF-8 → GBK → CP437 fallback) to avoid mojibake for Chinese names. Three 7z design limits are stated as-is: header encryption is best-effort (small archives may keep a plaintext header, so entry names/sizes are readable without a password while contents stay AES-256 encrypted), creation is LZMA2-only, and append is unsupported; 7z extraction writes per-entry temporary files and atomically renames them on success, so a wrong password, corruption, or a limit breach never truncates existing files in the destination.

**Note on `Office`**: Read paths are not restricted to the working directory (same as Read); create and edit paths (including `template_path`, `image_path`, and `merge_paths`) are validated against the working directory. Creation refuses to overwrite an existing file; the `create_from_template` template is subject to a 100 MB file-size gate and a 500 MB uncompressed-content gate. Office files (ZIP containers) are checked for a total uncompressed size of at most 500 MB before reading/editing, which guards against ZIP bombs. XLSX editing is rebuild-based (a lossy boundary): formulas and formatting are not preserved, and files containing formulas are rejected outright instead of being silently damaged.

**Note on `NoteStorage`**: Notes are stored purely in memory and automatically cleared after 30 minutes of inactivity. They are not persisted to disk and cannot survive server restarts. This is designed as a short-term scratchpad for AI reasoning, not long-term storage.

**How it works:**
1. All paths for write operations are canonicalized to absolute form
2. Symbolic links are resolved
3. Path traversal patterns (`../`) are detected and blocked
4. Paths outside working directory are rejected for write operations
5. Relative path arguments of tools (write and read faces) are always resolved against `working_dir`; the process working directory is never consulted

**Configuration:**
```bash
# Restrict to specific directory
./rust-mcp-server --working-dir /var/mcp-safe

# Using environment variable
export MCP_WORKING_DIR=/var/mcp-safe
./rust-mcp-server
```

**Security Check (write operations only):**
```rust
// Pseudo-code
fn validate_path(path: &Path, working_dir: &Path) -> bool {
    let normalized = normalize_path(path); // normalize before canonical check
    let canonical = working_dir.canonicalize()?;
    canonical.starts_with(normalized)
}
```

### 2. Dangerous Command Blacklist

The `Bash` tool blocks 22 dangerous command patterns by default.

**Blocked Commands:**

| ID | Command | Pattern | Platform | Risk |
|----|---------|---------|----------|------|
| 1 | rm | `rm -rf /`, `rm -rf /*` | Linux | Data destruction |
| 2 | del | `del /`, `del C:\`, `del *.* /s/q` | Windows | Data destruction |
| 3 | format | `format /`, `format C:` | Both | Disk erasure |
| 4 | mkfs | `mkfs.`, `mkfs /dev/` | Linux | Filesystem destruction |
| 5 | dd | `dd if=/dev/zero of=/` | Linux | Disk overwrite |
| 6 | fork bomb | `:(){:|:&};:` | Linux | DoS attack |
| 7 | eval | `eval $(`, ``eval ``` | Linux | Code injection |
| 8 | exec | `exec `, `exec(` | Linux | Process replacement |
| 9 | system | `system(`, `system (` | Both | System calls |
| 10 | shred | `shred -`, `shred /` | Linux | Secure delete |
| 11 | rd | `rd /s /q`, `rmdir /s /q` | Windows | Directory deletion |
| 12 | format | `format` | Windows | Disk erasure |
| 13 | diskpart | `diskpart` | Windows | Disk manipulation |
| 14 | reg | `reg delete`, `reg add` | Windows | Registry changes |
| 15 | net | `net user`, `net stop` | Windows | Network/accounts |
| 16 | sc | `sc delete`, `sc config` | Windows | Service control |
| 17 | schtasks | `schtasks /create` | Windows | Scheduled tasks |
| 18 | powercfg | `powercfg /` | Windows | Power settings |
| 19 | bcdedit | `bcdedit /` | Windows | Boot config |
| 20 | wevtutil | `wevtutil cl` | Windows | Event log clearing |
| 21 | PowerShell Remove-Item | `powershell … Remove-Item` + `-Recurse`/`-Force` (including a bare cmdlet under `shell="powershell"`) | Windows | Recursive/forced delete (equivalent to `rm -rf`) |
| 22 | PowerShell disk destruction | `powershell … Format-Volume`/`Clear-Disk`/`Initialize-Disk`/`diskpart` (including bare cmdlets) | Windows | Volume/disk erasure |

**Allow Specific Commands:**
```bash
# Allow rm (ID 1) and format (ID 3)
./rust-mcp-server --allow-dangerous-commands 1,3
```

### 3. Command Review Model (Blacklist + Script Heuristics)

The Bash command review relies on two heuristic defense lines — the **dangerous command blacklist (22 patterns)** and the **script execution heuristic chain** — each backed by the **two-step confirmation** mechanism (see Section 4) when hit. Following a user-approved decision (aligned with a weakening of the command-injection defense line), the command injection pattern detection chain has been removed: shell operators, command substitution, and redirection metacharacters no longer trigger confirmation, and commands containing them generally execute directly.

**Executed directly (no confirmation):**

- Pipes and chains: `|`, `&&`, `||`
- Command separators: `;`
- Command substitution: `$()` (in general position), backticks (not at command start)
- Redirection: `<`, `>`

```bash
# These commands execute directly without confirmation:
cat a | grep b
echo a && echo b
echo $(whoami)
```

**Still require two-step confirmation:**

1. Dangerous command blacklist (22 patterns): command starts with a blacklist prefix (e.g. `rm -rf /`, `eval $(whoami)`) or matches a pure-substring pattern (e.g. fork bomb). The check is **aware of the shell the call actually uses**: with `shell="powershell"`/`"pwsh"` (or a `shell_path` pointing at PowerShell, or `shell_arg=-Command`) profiles 21/22 match both a **bare cmdlet** (`Remove-Item -Recurse -Force <dir>`) and the wrapped form (`powershell -Command "…"`); a non-PowerShell shell (cmd/sh/bash) keeps the pure text-based matching and is unaffected
2. Script execution heuristic chain: interpreter/script-file wrappers (`sh evil.sh`, `cmd /C evil.bat`, `source file`, `. file`, commands starting with backticks) and evasion forms (bare tabs, wide Unicode whitespace, `$IFS`)

**Known boundary (stated as-is):** The blacklist is mostly anchored by matching the command's **leading prefix** (a few pure-substring patterns, such as the fork bomb, are not position-limited). A dangerous primitive appearing **not in first position** in a command string — e.g. `echo ok; rm -rf /`, `cat a | rm -rf /`, `echo $(rm -rf /)` — is not caught by the blacklist, and the injection-confirmation fallback has been removed along with the detection chain; this exposure is an accepted design trade-off approved by the user. Mitigations remain: every command is recorded in the [AUDIT] audit log; Bash is disabled by default (not enabled by the minimal preset, and included in the default `--disable-tools`); tools can be toggled from the WebUI at any time; enabling `--allow-dangerous-commands` is an explicit administrator action.

**User self-protection advice:** Keep the minimal preset or enable Bash only in trusted environments; be wary of commands containing operators that did not trigger confirmation; review the [AUDIT] audit log regularly.

### 4. Two-Step Confirmation

Dangerous commands (hits on the 20 blacklist patterns) and script-execution modes (hits on the script heuristic chain) require explicit user confirmation through the AI assistant.

**Process:**
```
1. First Call
   └── Returns security warning
   └── Command stored in pending list
   └── 5-minute timeout starts
   
2. User Confirmation
   └── User reviews warning with AI assistant
   └── User explicitly approves execution
   
3. Second Call (within 5 minutes)
   └── Command matches pending entry
   └── Command removed from pending
   └── Command executes
```

**Note:** The pending command hash includes `shell_path` and `shell_arg` parameters to prevent confirmation bypass via shell substitution.

**Confirmation Response:**
```
Security Warning: Dangerous command 'rm (delete files)' detected.

Command: rm -rf /home/user/temp

This command may cause damage to the system or data. 
Please confirm with the user whether to execute this command.

If the user agrees, please call the Bash tool 
again with the same parameters to confirm execution.
```

### 5. Audit Logging

All command execution attempts are logged for review.

**Log Format:**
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

**Enable Debug Logging:**
```bash
RUST_LOG=debug ./rust-mcp-server
```

### 6. Concurrency Limits

Prevents resource exhaustion through configurable concurrency limits.

- **Default:** 10 concurrent calls
- **Maximum:** Configurable via `--max-concurrency`
- **Per-tool:** All tools share the same concurrency pool

### 7. Timeout Protection

Prevents long-running commands from hanging.

- **Default:** 30 seconds
- **Maximum:** 300 seconds (5 minutes)
- **Configuration:** Per-command timeout parameter
- **Behavior:** A **synchronous** command that hits its timeout is not killed: it is converted into a background command tracked by `Monitor` (output produced before the timeout is preserved, and the process keeps its identity so `Monitor wait` reports the real exit code). `async_mode=true` applies the timeout to the background command, and `disable_timeout=true` (async only) applies no process timeout while exempting the state from idle cleanup

### 8. Output & Content Size Limits

Prevents memory exhaustion from large outputs or files.

- **Command output:** truncated per stream by `max_output_chars` (default 50,000 characters), UTF-8 safe truncation; when over the limit the full output is snapshotted to the system temp directory (`%TEMP%/rust-mcp-server-output/`) and the response carries a `[Full output saved]` block plus a delete-after-reading reminder; snapshots auto-expire after 30 minutes
- **File write:** 100MB maximum content size
- **Media images:** 8MB per-image limit (oversized images return actionable guidance instead of an image part the client would drop); general file read limit 100MB
- **Web fetch:** 50MB per-response limit (WebFetch); larger responses are rejected
- **Web article extraction:** text-mode article extraction for HTML bodies has an 8 MB input gate; above it extraction is skipped and the page falls back to whole-page plain-text stripping (a failed extraction falls back the same way)
- **Read text:** `max_chars` defaults to 15,000 and is capped at 500,000 characters (requests above the cap are clamped and reported in the status line)
- **Python code:** 10,000 characters maximum; `script_path` files are capped at 1 MiB and must be `.py`
- **PDF fonts/images:** an explicit `font_file` is capped at 64 MiB and markdown images referenced by PDF creation are capped at 8 MiB (both are read only after a metadata size check)
- **Shell command:** 10,000 characters maximum
- **Markdown inline parser:** Maximum recursion depth of 50 to prevent stack overflow DoS

### 9. Python Sandbox

The `ExecutePython` tool runs user code in a RustPython interpreter with sandboxing. Filesystem access is toggled per server via the WebUI/API.

**sandbox mode (filesystem access disabled, the default):**
- `builtins.open`, `_io.open`/`io.open`, `_io.FileIO` and the `os`/`nt`/`posix` filesystem functions (`listdir`, `mkdir`, `remove`, `rename`, `stat`, `walk`, …) raise `OSError`
- `subprocess` and `ctypes` are blocked as a security baseline
- the metadata predicates `os.path.{exists,isfile,isdir,lexists,islink,isjunction}` and `pathlib.Path.{exists,is_dir,is_file}` **return `False`** — the same answer as "not accessible", so they cannot be used as an existence oracle (the read/write primitives above still raise)

**filesystem access enabled:**
- the wrapped entry points are limited to the working directory; symlinks are resolved via `os.path.realpath` before the prefix check
- relative paths resolve against the interpreter working directory (`working_dir`, itself required to stay inside the server working directory); out-of-tree metadata predicates return `False` (no information leak)
- `os.chdir` rejects targets outside the tree and never changes the process working directory
- `lexists`/`islink` additionally require the parent directory to resolve inside the tree (dangling-link semantics preserved)

**Pre-existing boundary (unchanged by 0.6.0):** with filesystem access enabled, `os.open` and `pathlib.Path.open` are **not** wrapped, so absolute paths handed to them can still reach outside the working directory. The predicates were tightened in 0.6.0 (they previously bypassed both the wrapper and the sandbox); the write primitives above remain a known, documented limitation.

**Subprocesses are not reviewed:** with filesystem access enabled, `subprocess`/`os.system` can start arbitrary processes that are **not** covered by the Bash dangerous-command review and whose working directory and writes are not restricted by this server. `env`/`os.environ` are a per-call overlay: the server process environment is never modified, and `os.environ` is visible only to that execution.

**Other runtime facts:** `script_path` is read-only, canonicalized, must be a `.py` file of at most 1 MiB, and its directory is prepended to `sys.path` (so it can import sibling modules); tracebacks may echo source lines from that file. The compatibility shim suite (`MCP_PYTHON_NO_SHIM=1` disables it) only bridges VM gaps and does not widen the interception surface. Frozen third-party libraries do not change what is intercepted; their non-`.py` data files are served from an in-binary table (the CA bundle is additionally materialized to a per-process temp path that only the Rust-side TLS stack reads).

**Execution timeout** is enforced by a Rust watchdog: after the timeout the call returns an error, the execution thread is not force-terminated, and repeated timeouts can accumulate threads (new executions are refused once 3 stuck threads are counted).

**Important: Network access is NOT restricted in sandbox mode**
- Sandbox mode (`allow_fs_access = false`) only restricts filesystem access, not network access. Standard library modules such as `socket`, `urllib`, `http.client`, `ftplib`, and `ssl` remain fully available.
- ⚠️ **Warning**: When executing Python code in untrusted environments, attackers may still download and execute remote code via `urllib.request.urlopen` even with filesystem access disabled.

**Known limitation: Timeout does not terminate the execution thread**
- The `ExecutePython` tool returns an error response after timeout but does not forcefully terminate the underlying RustPython execution thread. Repeatedly executing timeout-prone code may lead to thread and memory resource accumulation. It is recommended to limit the use frequency of this tool in untrusted environments.

### 10. HTTP SSRF Protection

The `WebFetch` tool includes server-side request forgery protections.

**Protections:**
- Blocks private IP ranges: `127.0.0.0/8`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `::1`, `::`, `fc00::/7`, `fe80::/10`
- Blocks IPv4-mapped IPv6 addresses (`::ffff:127.0.0.1`)
- Blocks IPv4-compatible IPv6 addresses (`::x.x.x.x`)
- DNS resolution check: domain hosts are resolved to detect private IP resolution attempts
- Pinned resolution: every resolved address is explicitly bound to the connection, preventing DNS rebinding
- Blocks `localhost` and `.localhost` domains
- Redirects are followed manually, one hop at a time: only 301/302/303/307/308, up to 5 hops, with a 120-second budget for the whole chain; every hop is fully re-validated (scheme allowlist plus localhost/private-IP/full-DNS checks) and the request is re-pinned to that hop's resolved addresses before it is sent; a 3xx whose `Location` is missing is not followed and fails as a non-2xx status, while one whose `Location` cannot be resolved fails with a resolution error
- An https→http downgrade is permitted (matching browser behavior), but the downgraded target must still pass the same validation chain
- Connection timeout: 10 seconds; request timeout: 30 seconds
- No per-host idle-connection cap is set; connection reuse follows reqwest's default connection pooling

### 11. Search Backend Credentials (Moonshot API Key)

`WebSearch` uses a configurable backend: `duckduckgo` by default (no credential required, the previous behavior), or `moonshot`, which calls a remote API (`POST {"text_query": …}` with `Authorization: Bearer <key>`) and falls back to DuckDuckGo on any failure — the fallback is disclosed in the output `note`, the `provider` field names the backend that actually served the results, and every fallback logs one warn line. The key and endpoint are handled as follows:

- **Never persisted:** `moonshot_api_key` carries `#[serde(skip_serializing)]` and is explicitly removed before the config is written; a value hand-written into `config.json` is read at startup, but the next persistence write-back strips the key (same behavior as `webui_token`)
- **Never logged:** the startup log shows `Some([REDACTED])`; a remote failure logs only the backend name, the error category and the HTTP status code (e.g. `unavailable (status; HTTP 500), falling back to 'duckduckgo'`) — **no part of the response body, no request headers, no key**
- **Never echoed:** the field is not part of the WebUI config read/update sets (`GET`/`PUT /api/v1/config` do not include it) and there is no WebUI input for it
- **Never in tool output:** remote-failure details stay in the log — a successful fallback returns the DuckDuckGo results with the fallback notice, and only when the fallback also fails does the tool return the DuckDuckGo error classification; no response contains the key
- **Endpoint validation:** `moonshot_search_url` must be http/https and must not embed credentials (`http://user:pass@host/` is rejected); an invalid provider, or a missing endpoint or key, fails startup (fail-fast, no silent downgrade)
- **Bounded response:** the remote body is read as a stream and aborted once the accumulated size exceeds 1 MiB, which then triggers the fallback (an endpoint without `Content-Length` is bounded the same way)
- **Management plane only:** none of the three fields is accepted by `PUT /api/v1/config`; configure them via the CLI, environment variables or `config.json`

Prefer the `MCP_MOONSHOT_API_KEY` environment variable (`--moonshot-api-key` appears in the process command line); `moonshot_search_url` is written to `config.json`, so do not smuggle credentials into its query string.

### 12. Bearer Token Authentication

When `--webui-token` is configured, **most** WebUI endpoints require an `Authorization: Bearer <token>` header (case-insensitive prefix). This protects runtime configuration changes (enabling dangerous tools, applying presets, updating config) from unauthorized access.

The following endpoints remain unauthenticated:
- `GET /api/v1/tools`
- `GET /api/v1/status`
- `GET /api/v1/tool-presets`
- `GET /api/v1/python-fs-access`
- `GET /api/v1/events`

All other endpoints—including sensitive `GET` endpoints such as `/api/v1/config`, `/api/v1/system-metrics`, `/api/v1/tool/{name}/stats`, and `/api/v1/version`—require a valid token.

### 13. CORS Restriction

The WebUI CORS layer is restricted to `localhost`, `127.0.0.1`, and `::1` origins (both `http` and `https`). The fallback to `AllowOrigin::any()` was removed entirely to prevent cross-origin attacks from untrusted domains.

The MCP endpoint (`/mcp`) uses the same explicit-list approach and never emits `*`: the WebUI port, the MCP port and the loopback aliases in both schemes, plus the literal `null` origin that browsers send for **opaque origins** (`file://` pages, sandboxed iframes, `data:` URLs). `--allowed-origins` / `MCP_ALLOWED_ORIGINS` / `config.json "allowed_origins"` can extend the list, but only with loopback origins (`http(s)://localhost|127.0.0.1|[::1]`, any port) — any other entry is ignored with a warning. The preflight response lists the allowed request headers explicitly (`accept`, `authorization`, `content-type`, `mcp-protocol-version`, `mcp-session-id`) because `*` does not cover `Authorization`.

### 14. Git Write/Network Actions

`Git` read actions keep the read-tool rule (no working-directory restriction). Write and network actions are **opt-in**: both are disabled by default, and until the matching gate is on every call returns guidance naming the three switches (`--git-allow-write` / `MCP_GIT_ALLOW_WRITE` / `config.json "git_allow_write"`, and the `--git-allow-network` / `MCP_GIT_ALLOW_NETWORK` / `"git_allow_network"` equivalents). Writes and network transfers always run on the built-in libgit2 engine.

**Paths:** write `repo_path`/`paths` (and the repository root discovered from them) must stay inside the working directory; so must `fetch`/`pull`/`push` local endpoints and the clone destination. Clone sources may be any local path (read-only); a clone from outside the working directory is allowed, but later operations against that `origin` are rejected with guidance. Checkout/merge/reset-hard refuse to write through a pre-existing directory symlink or junction that resolves outside the working tree (Windows reparse points included), which covers write-through-tree attacks from repository content.

**Remotes:** only `https://` or local paths are accepted (`http://`, `ssh://` and `git://` are rejected). Every https URL is checked with the same SSRF rules as the Web tools (scheme allow-list plus loopback/private/link-local rejection) and, when `git_allowed_hosts` is configured, must match that host allow-list — check order: scheme → SSRF → allow-list. The SSRF check is a static pre-flight: DNS resolution and redirects performed inside the transfer library cannot be intercepted (unlike WebFetch, which re-validates every hop).

**Credentials:** `auth {username, password}` (password = token/PAT) is used for https remotes only — it is never echoed in results or errors, never persisted to `config.json`, and no credential helper is invoked. URL userinfo is redacted to `scheme://[REDACTED]@host` in every result and error, including automatically generated merge-commit messages. Prefer a least-privilege PAT: the MCP request body is logged by the client, which the server cannot control.

**Behaviour differences:** libgit2 does not execute client-side hooks, external diff/merge drivers, or LFS smudge/clean filters, so no repository-configured command is run by the engine (a clipped LFS repository yields pointer files). **Config view (0.6.0 fix):** the built-in engine, the system engine and the user's own `git` read the same config chain (system + global + repository gitconfig, including `core.autocrlf`) — previously the built-in engine injected a process-wide `GIT_CONFIG_NOSYSTEM=1` and the system engine blanked `GIT_CONFIG_GLOBAL/SYSTEM` for its child, which silently dropped the machine-level line-ending policy (`diff` counted raw CRLF and disagreed with the user's `git diff`, F6-P2-1); neither engine touches the process environment or hides user/system configuration any more. `merge`/`pull` conflicts keep `MERGE_HEAD` until `commit` or `merge sub_action=continue` (or `sub_action=abort`); a conflicted `stash pop` keeps the stash entry.

### 15. PDF Processing

- **Encrypted input:** `password` may be supplied for `read` (PDF) and for every `pdf_*` operation plus `set_properties` on a PDF. Missing/wrong passwords and unsupported encryption produce an explicit state (required / incorrect / unsupported security handler / unsupported version / malformed encryption dictionary) instead of silently empty output. The password is never echoed in results, previews, or logs, and is not persisted to `config.json`.
- **Output is never encrypted:** editing a password-protected PDF decrypts it in memory and rebuilds the file, so the produced PDF carries no `/Encrypt` dictionary; the operation preview states this explicitly.
- **Write pre-flight:** every PDF edit validates the non-empty result, re-reads the serialized bytes in memory, and only then writes atomically — a failed validation leaves the original file byte-identical (page operations additionally keep the page tree (`/Count`, `/Parent`) consistent).
- **Fonts and images:** `pdf_insert_text` embeds a font subset (TrueType/glyf outlines only — CFF/OpenType-outline fonts are rejected with guidance) and fails loudly when a requested glyph is missing rather than emitting `.notdef`. An explicit `font_file` must stay inside the working directory and is capped at 64 MiB; markdown images referenced by PDF creation are capped at 8 MiB.
- **Process-wide side effect:** at startup the server sets `PDFRS_UNICODE_FONT_PATH` once (unless the operator already set it) so the PDF creation pipeline can locate a CJK font. The variable is inherited by child processes started later (Bash/Python/Git); it holds a font path, not a secret.
- **Failure surfaces:** encrypted PDFs are reported per operation (Grep's office-text path discloses nothing and returns empty text for them, which is a documented boundary); PDF page-index/parameter misuse is rejected before any write.

## Tool Classification

### Safe Tools
These tools are generally safe (read-only or non-destructive). The `minimal` preset enables 7 of them by default. Read-only file tools are not restricted to the working directory:
- `Glob` - Directory listing (no working directory restriction)
- `Read` - File reading (no working directory restriction; media mode includes the 8MB single-image gate and format normalization)
- `Grep` - File content search (no working directory restriction)
- `WebFetch` - URL content fetching (with SSRF protection; redirects are followed manually with per-hop re-validation and re-pinning)
- `Git` - Git repository operations: read actions are unrestricted (same as the other read-only tools); write and network actions are opt-in (`git_allow_write`/`git_allow_network`, both default false), restricted to the working directory, and see Section 14
- `SystemInfo` - Comprehensive system information (OS, CPU, memory, disks, network interfaces, temperature); on legacy Windows versions prior to Windows 10, disk, network, and temperature data are omitted
- `ExecutePython` - Python code execution in an embedded RustPython interpreter (no CPython dependency); standard library plus 48 frozen third-party pure-Python distributions. Filesystem access is toggleable via WebUI/API; sandbox mode blocks the filesystem primitives and returns `False` from the metadata predicates (Section 9). Network access is not restricted in either mode.
- `Diff` - Compare text, files, or directories (read-only, file/dir modes restricted to working directory)
- `NoteStorage` - In-memory temporary scratchpad for AI short-term memory (auto-clears after 30min)
- `Task` - Create, list, update, and delete tasks with title, description, priority, and tags
- `WebSearch` - Search the web through a configurable backend (DuckDuckGo by default, or a Moonshot-compatible remote API that falls back to DuckDuckGo on any failure; credential handling is described in Section 11; uses external network, results may vary)
- `AskUser` - Prompt the user for input or confirmation; **disabled by default** and requires client MCP elicitation support (clients that do not declare `elicitation.form` fail immediately)
- `Monitor` - Poll async Bash command status (wait/stream/signal); no filesystem access

### Dangerous Tools (8)
These tools require caution. All but `Git` are disabled by default; `Git` keeps its read actions enabled and keeps its write and network actions opt-in (`git_allow_write` / `git_allow_network`):
- `Write` - File writing (can overwrite data, restricted to working directory, 100MB limit)
- `FileOps` - Copy, move, delete, or rename files and directories (restricted to working directory)
- `Edit` - Multi-mode file editing (can modify files, restricted to working directory)
- `Office` - Create/read/edit Office documents (read paths are unrestricted; create/edit paths are restricted; creation refuses to overwrite; 500MB uncompressed gate; XLSX editing is rebuild-based and does not preserve formulas or formatting)
- `Git` - Git repository operations (read actions unrestricted; write and network actions off by default and gated, write paths restricted to the working directory, https remotes pass the SSRF check plus the optional `git_allowed_hosts` allow-list, credentials never echoed — see Section 14)
- `Bash` - Shell command execution (with dangerous command blacklist, script-execution heuristic checks, two-step confirmation, and custom shell path support)
- `Archive` - Archive creation/extraction/listing/append (restricted to working directory; see the Archive security note above for the format matrix and protections)
- `NotebookEdit` - Read, write, and edit Jupyter .ipynb notebook files (restricted to working directory)

## Best Practices

### For Administrators

1. **Set Restrictive Working Directory**
   ```bash
   ./rust-mcp-server --working-dir /var/mcp-safe
   ```
   - Create dedicated directory for MCP operations
   - Set appropriate filesystem permissions
   - Regularly audit directory contents

2. **Default Tool Policy**
   ```bash
   # Start with minimal preset (default)
   ./rust-mcp-server --preset minimal
   
   # Use a more restrictive preset or none
   ./rust-mcp-server --preset none
   ```
    - The `minimal` preset enables only safe, read-only tools (7 tools)
    - Only switch to higher presets (`coding`, `data_analysis`, `system_admin`, `research`, `full_power`) as needed
   - Enable `Bash` only in trusted environments

3. **Review Audit Logs Regularly**
   ```bash
   # Filter audit logs
   grep "\[AUDIT\]" /var/log/mcp-server.log
   
   # Monitor in real-time
   tail -f /var/log/mcp-server.log | grep "\[AUDIT\]"
   ```

4. **Network Security**
   - Bind to localhost only (default: 127.0.0.1)
   - Use firewall rules if exposing externally
   - Consider VPN for remote access

5. **Update Regularly**
   - Keep server updated with latest security patches
   - Review changelog for security updates

### For Users

1. **Verify Before Confirming**
   - Always review the full command before confirming
   - Understand what each flag and parameter does
   - Don't confirm if unsure

2. **Use Specific Paths**
   - Avoid wildcards when possible
   - Use absolute paths within working directory
   - Double-check target paths for destructive operations

3. **Check Working Directory**
   - Verify you're operating in the correct directory
   - Use `pwd` or `Glob` to confirm location

4. **Report Suspicious Activity**
   - Monitor for unexpected tool calls
   - Report any suspicious AI behavior

## Security Checklist

Before deploying to production:

- [ ] Working directory is properly configured and restricted
- [ ] Only necessary tools are enabled
- [ ] Dangerous commands are properly configured
- [ ] Audit logging is enabled and logs are monitored
- [ ] Server is bound to localhost or secure network
- [ ] Concurrency limits are appropriate for your hardware
- [ ] Regular log review process is established
- [ ] Backup strategy is in place
- [ ] Server is running latest version

## Incident Response

### If Suspicious Activity Detected

1. **Immediate Actions**
   ```bash
   # Stop MCP service via WebUI or API
  curl -X POST http://127.0.0.1:2233/api/mcp/stop
   ```

2. **Review Logs**
   ```bash
   # Check recent audit logs
   grep "\[AUDIT\]" /var/log/mcp-server.log | tail -100
   ```

3. **Check File System**
   - Review files in working directory
   - Check for unauthorized changes
   - Verify system integrity

## Reporting Security Issues

Please report security vulnerabilities privately before public disclosure:

1. Create a private security advisory on GitHub
2. Include detailed reproduction steps
3. Provide impact assessment
4. Allow reasonable time for fix before disclosure

## Third-Party Components and Licenses

This repository includes content derived from third-party projects. The copyright and license notices are recorded in `THIRD_PARTY_NOTICES.md` at the repository root:

- **Kimi Code 0.41.0** (MIT License, Copyright (c) 2026 Moonshot AI) — source `packages/agent-core/src/tools/builtin/web/`; covers the search error-classification prefixes in `src/mcp/tools/web_search.rs` (verbatim identical to the upstream `classifySearchError`), the passthrough design idea in `src/mcp/tools/web_fetch.rs`, and the adapted wording of the web tool descriptions.
- `THIRD_PARTY_NOTICES.md` retains the copyright notice and the full MIT license text with all copies and substantial portions of the software, as the MIT license requires.

## References

- [OWASP Command Injection](https://owasp.org/www-community/attacks/Command_Injection)
- [OWASP Path Traversal](https://owasp.org/www-community/attacks/Path_Traversal)
- [MCP Security Model](https://modelcontextprotocol.io/)

---

中文版本请查看 [security-zh.md](security-zh.md)
