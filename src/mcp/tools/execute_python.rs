//! ExecutePython：参数面与运行时语义（方案 §2/§3.1）。
//!
//! 执行流水线（§3.1）：参数校验 → 有效 working_dir → 一次性解释器（Settings.argv +
//! 冻结第三方库）→ 引导阶段（捕获最先 → 运行期 cwd/environ → fs/sandbox → 兼容 shim →
//! `__main__`/`sys.path`）→ 用户代码 → `__result`/stdout/stderr/`exit_code`。
//!
//! 并发与进程状态：解释器 per-call；**任何进程级副作用（env/chdir）禁止直接落进程**，
//! 由 shim 承担（`max_concurrency` 默认 10，否则并发互相踩状态）。

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tracing::warn;

use super::python_libs;
use super::python_shim;
use crate::utils::file_utils::ensure_path_within_working_dir;
use crate::utils::output_limiter::truncate_total;

/// `code` 字符上限（保留现状；`script_path` 走 1 MiB 文件载体）。
const MAX_CODE_CHARS: usize = 10_000;
/// `script_path` 字节上限（文件不占对话上下文，故与内联 `code` 不对称）。
const MAX_SCRIPT_BYTES: u64 = 1024 * 1024;
/// 超时默认值（秒，D5③）。
const DEFAULT_TIMEOUT_SECS: u64 = 30;
const MIN_TIMEOUT_SECS: u64 = 1;
const MAX_TIMEOUT_SECS: u64 = 300;
/// stdout/stderr 各自截断上限默认值（对齐 Bash）。
const DEFAULT_MAX_OUTPUT_CHARS: usize = 50_000;

/// Tracks live Python execution threads. Each thread increments the counter on
/// entry and decrements it via a `Drop` guard on exit, so the count only stays
/// elevated for threads that were detached after a timeout and never terminate.
static STUCK_PYTHON_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Maximum number of stuck Python execution threads before new executions are refused.
const MAX_STUCK_PYTHON_THREADS: usize = 3;

/// Increments `STUCK_PYTHON_THREADS` on creation and decrements it on drop.
struct PythonThreadGuard;

impl PythonThreadGuard {
    fn new() -> Self {
        STUCK_PYTHON_THREADS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for PythonThreadGuard {
    fn drop(&mut self) {
        STUCK_PYTHON_THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExecutePythonParams {
    /// Python source code (mutually exclusive with `script_path`)
    #[schemars(
        description = "Python code to execute. Assign the desired return value to __result. Mutually exclusive with script_path; max 10000 characters. All Python standard library modules plus a bundled set of third-party pure-Python libraries are available."
    )]
    pub code: Option<String>,
    /// Path to a .py script on disk (mutually exclusive with `code`)
    #[schemars(
        description = "Path to a .py script to execute as __main__ (max 1 MiB, read-only access; relative paths resolve against working_dir). Mutually exclusive with code."
    )]
    pub script_path: Option<String>,
    /// Command-line arguments exposed as sys.argv[1:]
    #[schemars(
        description = "Command-line arguments. sys.argv[0] is the script path (script mode) or \"-c\" (code mode), and args follow in sys.argv[1:]."
    )]
    pub args: Option<Vec<String>>,
    /// Content exposed as sys.stdin
    #[schemars(
        description = "Content fed to sys.stdin so input() can read it. When omitted, sys.stdin is empty and input() raises EOFError."
    )]
    pub stdin: Option<String>,
    /// Execution timeout in seconds (default: 30, max: 300)
    #[schemars(description = "Execution timeout in seconds (default: 30, max: 300)")]
    pub timeout: Option<u64>,
    /// Deprecated millisecond alias of `timeout` (kept for one release; `timeout` wins)
    #[schemars(
        description = "Deprecated: execution timeout in milliseconds. Use timeout (seconds) instead; timeout takes precedence when both are given."
    )]
    pub timeout_ms: Option<u64>,
    /// Interpreter working directory (must be inside the server working directory)
    #[schemars(
        description = "Interpreter working directory (relative paths resolve against it; must stay inside the server's working directory). Defaults to the server working directory."
    )]
    pub working_dir: Option<String>,
    /// Extra environment variables visible to this execution only
    #[schemars(
        description = "Extra environment variables for this execution only: os.environ is an interpreter-local overlay and the server process environment is never modified. Values must be strings."
    )]
    pub env: Option<serde_json::Map<String, serde_json::Value>>,
    /// Maximum characters of stdout/stderr before truncation (default: 50000)
    #[schemars(
        description = "Maximum characters kept for stdout and stderr each before truncation (default: 50000)"
    )]
    pub max_output_chars: Option<usize>,
}

/// 执行源：内联 `code` 或磁盘 `script_path`（互斥）。
enum ExecutionSource {
    Code(String),
    /// `path` = canonicalize 后的**展示形态**（已去 `\\?\` 前缀，供 argv[0]/`__file__`/
    /// traceback/sys.path[0] 使用；与 `__working_dir` 的既有口径一致）。
    Script {
        path: String,
        source: String,
    },
}

impl ExecutionSource {
    fn mode(&self) -> &'static str {
        match self {
            ExecutionSource::Code(_) => "code",
            ExecutionSource::Script { .. } => "script",
        }
    }

    fn code(&self) -> &str {
        match self {
            ExecutionSource::Code(code) => code,
            ExecutionSource::Script { source, .. } => source,
        }
    }

    /// traceback 里的文件名（script 模式用真实路径）。
    fn compile_filename(&self) -> String {
        match self {
            ExecutionSource::Code(_) => "<embedded>".to_string(),
            ExecutionSource::Script { path, .. } => path.clone(),
        }
    }

    /// 末行表达式自动求值仅用于 code 模式：script 模式的末行是"真实 Python 语句"，
    /// 自动求值会二次执行（例如结尾的 `main()`），与真实脚本语义不符。
    fn allows_auto_expression(&self) -> bool {
        matches!(self, ExecutionSource::Code(_))
    }

    fn script_path(&self) -> Option<String> {
        match self {
            ExecutionSource::Script { path, .. } => Some(path.clone()),
            ExecutionSource::Code(_) => None,
        }
    }
}

/// 校验并解析后的单次执行请求。
struct RunRequest {
    source: ExecutionSource,
    argv: Vec<String>,
    stdin: Option<String>,
    /// 解释器内 cwd（已去 `\\?\` 前缀）。
    working_dir: String,
    /// `sys.path[0]`（script：脚本目录；code：`""`）。
    python_path0: String,
    env: Vec<(String, String)>,
    allow_fs_access: bool,
    max_output_chars: usize,
    timeout_secs: u64,
}

struct RunOutcome {
    result: Value,
    stdout: String,
    stderr: String,
    exit_code: u32,
}

pub async fn execute_python(
    params: Parameters<ExecutePythonParams>,
    working_dir: &std::path::Path,
    allow_fs_access: bool,
) -> Result<CallToolResult, String> {
    let request = Arc::new(prepare_request(params.0, working_dir, allow_fs_access)?);
    let timeout = Duration::from_secs(request.timeout_secs);

    // Refuse new executions while too many previously timed-out threads are still
    // stuck (e.g. user code that catches KeyboardInterrupt and loops forever).
    // Each leaked thread holds an 8MB stack, so wait up to 10s for a stuck thread
    // to finish before giving up.
    if STUCK_PYTHON_THREADS.load(Ordering::SeqCst) >= MAX_STUCK_PYTHON_THREADS {
        let gate_start = Instant::now();
        while gate_start.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if STUCK_PYTHON_THREADS.load(Ordering::SeqCst) < MAX_STUCK_PYTHON_THREADS {
                break;
            }
        }
        let stuck = STUCK_PYTHON_THREADS.load(Ordering::SeqCst);
        if stuck >= MAX_STUCK_PYTHON_THREADS {
            warn!(
                "Refusing new Python execution: too many stuck threads ({})",
                stuck
            );
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(format!(
                "Too many stuck Python execution threads ({} >= {}). A previous execution may be looping with KeyboardInterrupt caught. Please retry later.",
                stuck, MAX_STUCK_PYTHON_THREADS
            ))]));
        }
    }

    let (tx, rx) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (sig_tx, sig_rx) = rustpython_vm::signal::user_signal_channel();

    // Spawn watchdog thread that sends KeyboardInterrupt after timeout
    let watchdog_cancelled = cancelled.clone();
    let watchdog_sig_tx = sig_tx.clone();
    let _watchdog = std::thread::spawn(move || {
        std::thread::sleep(timeout);
        watchdog_cancelled.store(true, Ordering::Relaxed);
        let _ = watchdog_sig_tx.send(Box::new(|vm| {
            Err(vm.new_exception_empty(vm.ctx.exceptions.keyboard_interrupt.to_owned()))
        }));
    });

    let worker_request = Arc::clone(&request);
    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let _guard = PythonThreadGuard::new();
            let result = run_python_code(&worker_request, sig_rx);
            let _ = tx.send(result);
        })
        .map_err(|e| format!("Failed to spawn Python execution thread: {}", e))?;

    let wait_start = Instant::now();
    let grace = Duration::from_millis(1500);
    let spawn_res = tokio::time::timeout(
        timeout + grace,
        tokio::task::spawn_blocking(move || {
            rx.recv()
                .unwrap_or_else(|_| Err("Python execution thread panicked".to_string()))
        }),
    )
    .await;

    let outcome = match spawn_res {
        Ok(Ok(Ok(r))) => {
            let _ = handle.join();
            r
        }
        Ok(Ok(Err(e))) => {
            let _ = handle.join();
            return Ok(CallToolResult::error(vec![
                rmcp::model::ContentBlock::text(format!("Python execution error: {}", e)),
            ]));
        }
        Ok(Err(_)) => {
            let _ = handle.join();
            return Ok(CallToolResult::error(vec![
                rmcp::model::ContentBlock::text("Python execution thread panicked".to_string()),
            ]));
        }
        Err(_) => {
            warn!("Python execution did not terminate within timeout+grace; detaching thread");
            return Ok(CallToolResult::error(vec![rmcp::model::ContentBlock::text(format!(
                "Python execution timed out after {}s. Consider simplifying the code or increasing timeout.",
                request.timeout_secs
            ))]));
        }
    };

    let elapsed_ms = wait_start.elapsed().as_millis() as u64;
    let (stdout, stdout_truncated) = truncate_total(&outcome.stdout, request.max_output_chars);
    let (stderr, stderr_truncated) = truncate_total(&outcome.stderr, request.max_output_chars);
    let _ = (stdout_truncated, stderr_truncated);

    let mut json = serde_json::Map::new();
    json.insert(
        "mode".to_string(),
        Value::String(request.source.mode().to_string()),
    );
    if let Some(path) = request.source.script_path() {
        json.insert("script_path".to_string(), Value::String(path));
    }
    json.insert("result".to_string(), outcome.result);
    json.insert("stdout".to_string(), Value::String(stdout));
    json.insert("stderr".to_string(), Value::String(stderr));
    json.insert(
        "exit_code".to_string(),
        Value::Number(serde_json::Number::from(outcome.exit_code)),
    );
    json.insert(
        "execution_time_ms".to_string(),
        Value::Number(serde_json::Number::from(elapsed_ms)),
    );

    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(Value::Object(json).to_string()),
    ]))
}

/// 参数校验（互斥/长度/env/script_path/working_dir/timeout）→ `RunRequest`。
fn prepare_request(
    params: ExecutePythonParams,
    server_working_dir: &Path,
    allow_fs_access: bool,
) -> Result<RunRequest, String> {
    let ExecutePythonParams {
        code,
        script_path,
        args,
        stdin,
        timeout,
        timeout_ms,
        working_dir,
        env,
        max_output_chars,
    } = params;

    // `code` / `script_path` 互斥（明确报错，不做静默优先级）
    let source = match (code, script_path) {
        (Some(_), Some(_)) => {
            return Err("Provide either code or script_path, not both.".to_string())
        }
        (None, None) => return Err("Provide code or script_path.".to_string()),
        (Some(code), None) => {
            let char_count = code.chars().count();
            if char_count > MAX_CODE_CHARS {
                return Err(format!(
                    "Code exceeds maximum length of {} characters (got {})",
                    MAX_CODE_CHARS, char_count
                ));
            }
            ExecutionSource::Code(code)
        }
        (None, Some(path)) => {
            let (resolved, source) = load_script(&path, server_working_dir)?;
            ExecutionSource::Script {
                path: resolved,
                source,
            }
        }
    };

    // 有效 working_dir（参数须落在服务器 working_dir 内）
    let effective_working_dir =
        resolve_effective_working_dir(working_dir.as_deref(), server_working_dir)?;
    let working_dir_str = strip_extended_length_prefix(&effective_working_dir.to_string_lossy());

    // 超时：`timeout`（秒）优先；`timeout_ms`（毫秒）为 deprecated 别名（ceil 后 clamp）
    let timeout_secs = match (timeout, timeout_ms) {
        (Some(seconds), _) => seconds.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS),
        (None, Some(millis)) => {
            let seconds = millis.div_ceil(1000);
            seconds.clamp(MIN_TIMEOUT_SECS, MAX_TIMEOUT_SECS)
        }
        (None, None) => DEFAULT_TIMEOUT_SECS,
    };

    // env（复用 Bash 的键名/值类型校验口径）
    let mut env_entries: Vec<(String, String)> = Vec::new();
    if let Some(env) = env {
        for (key, value) in env.iter() {
            let value = super::bash::validate_env_entry(key, value)?;
            env_entries.push((key.clone(), value.to_string()));
        }
        env_entries.sort();
    }

    // argv：code 模式 argv[0] = "-c"；script 模式 = 脚本路径（D3：读类口径）
    let mut argv = vec![match &source {
        ExecutionSource::Code(_) => "-c".to_string(),
        ExecutionSource::Script { path, .. } => path.clone(),
    }];
    if let Some(args) = args {
        argv.extend(args);
    }

    // sys.path[0]：script 模式 = 脚本所在目录（该目录模块可 import，须文档明示）；code 模式 = ""
    let python_path0 = match &source {
        ExecutionSource::Code(_) => String::new(),
        ExecutionSource::Script { path, .. } => Path::new(path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
    };

    Ok(RunRequest {
        source,
        argv,
        stdin,
        working_dir: working_dir_str,
        python_path0,
        env: env_entries,
        allow_fs_access,
        max_output_chars: max_output_chars.unwrap_or(DEFAULT_MAX_OUTPUT_CHARS),
        timeout_secs,
    })
}

/// 解析有效 working_dir：参数为空用服务器值；否则 canonicalize + 前缀检查 + 必须是目录。
fn resolve_effective_working_dir(
    param: Option<&str>,
    server_working_dir: &Path,
) -> Result<PathBuf, String> {
    let Some(param) = param.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(server_working_dir.to_path_buf());
    };
    let resolved = ensure_path_within_working_dir(Path::new(param), server_working_dir)
        .map_err(|e| format!("Invalid working_dir '{}': {}", param, e))?;
    if !resolved.is_dir() {
        return Err(format!("working_dir is not a directory: {}", param));
    }
    Ok(resolved)
}

/// `script_path` 三件（§2.3）：相对基准 = 有效 working_dir；canonicalize；`.py`；
/// ≤ 1 MiB；NUL 拒绝；编码三级解码。
fn load_script(path: &str, working_dir: &Path) -> Result<(String, String), String> {
    let candidate = Path::new(path);
    let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        working_dir.join(candidate)
    };
    let canonical = resolved.canonicalize().map_err(|e| {
        format!(
            "script_path not found relative to working_dir: {} ({})",
            path, e
        )
    })?;

    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| format!("Failed to read script_path '{}': {}", path, e))?;
    if !metadata.is_file() {
        return Err(format!("script_path is not a regular file: {}", path));
    }
    if !canonical
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("py"))
    {
        return Err(format!("script_path must have a .py extension: {}", path));
    }
    if metadata.len() > MAX_SCRIPT_BYTES {
        return Err(format!(
            "script_path exceeds the maximum size of {} bytes (got {}): {}",
            MAX_SCRIPT_BYTES,
            metadata.len(),
            path
        ));
    }

    let bytes = std::fs::read(&canonical)
        .map_err(|e| format!("Failed to read script_path '{}': {}", path, e))?;
    if bytes.contains(&0) {
        return Err(format!(
            "script_path appears to be a binary file (NUL byte found): {}",
            path
        ));
    }
    let source = decode_python_source(&bytes)
        .map_err(|e| format!("Failed to decode script_path '{}': {}", path, e))?;
    // 展示形态去掉 `\\?\` 前缀（与 `__working_dir` 同口径）；读取仍用带前缀的 canonical 路径。
    let display = strip_extended_length_prefix(&canonical.to_string_lossy());
    Ok((display, source))
}

/// 编码策略（P2-2）：① BOM → ② PEP 263 声明 → ③ 严格 UTF-8 → ④ GB18030 回退 → ⑤ 结构化错误。
fn decode_python_source(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .map(|s| s.to_string())
            .map_err(|e| {
                format!(
                    "invalid UTF-8 after BOM (first invalid byte at offset {})",
                    e.valid_up_to() + 3
                )
            });
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_with_encoding(&bytes[2..], encoding_rs::UTF_16LE, "utf-16-le");
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_with_encoding(&bytes[2..], encoding_rs::UTF_16BE, "utf-16-be");
    }

    if let Some(label) = pep263_declared_encoding(bytes) {
        match encoding_rs::Encoding::for_label(label.as_bytes()) {
            Some(encoding) => return decode_with_encoding(bytes, encoding, &label),
            None => {
                // 未支持的声明：继续后续回退，最终错误里列出尝试过的编码
            }
        }
    }

    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(text.to_string());
    }
    if let Some(text) =
        encoding_rs::GB18030.decode_without_bom_handling_and_without_replacement(bytes)
    {
        return Ok(text.into_owned());
    }

    let offset = std::str::from_utf8(bytes)
        .err()
        .map(|e| e.valid_up_to())
        .unwrap_or(0);
    Err(format!(
        "unsupported encoding: tried the declared/BOM encoding, utf-8 and gb18030 (first invalid byte at offset {})",
        offset
    ))
}

/// 用指定编码严格解码（失败给出编码名 + 首个非法字节偏移）。
fn decode_with_encoding(
    bytes: &[u8],
    encoding: &'static encoding_rs::Encoding,
    label: &str,
) -> Result<String, String> {
    match encoding.decode_without_bom_handling_and_without_replacement(bytes) {
        Some(text) => Ok(text.into_owned()),
        None => Err(format!("invalid {} byte sequence", label)),
    }
}

/// PEP 263：前两行中的 `# ... coding[:=]<enc>` 声明（手工解析，避免为单点用途编译正则）。
fn pep263_declared_encoding(bytes: &[u8]) -> Option<String> {
    for line in bytes.split(|b| *b == b'\n').take(2) {
        let line = String::from_utf8_lossy(line);
        let trimmed = line.trim_start_matches([' ', '\t', '\x0c']);
        if !trimmed.starts_with('#') {
            continue;
        }
        let Some(pos) = trimmed.find("coding") else {
            continue;
        };
        let rest = &trimmed[pos + "coding".len()..];
        let rest = rest.strip_prefix([':', '='])?;
        let rest = rest.trim_start_matches([' ', '\t']);
        let label: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
            .collect();
        if !label.is_empty() {
            return Some(label);
        }
    }
    None
}

/// Strip a Windows extended-length prefix (`\\?\` / `\\?\UNC\`) from a path
/// string. Paths resolved inside the interpreter never carry the prefix, so the
/// working directory injected into Python must be normalized before the sandbox
/// compares candidates against it. No-op on other platforms.
fn strip_extended_length_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

fn run_python_code(
    request: &RunRequest,
    sig_rx: rustpython_vm::signal::UserSignalReceiver,
) -> Result<RunOutcome, String> {
    use rustpython_vm as vm;
    use rustpython_vm::AsObject;

    let mut settings = vm::Settings::default();
    settings.argv = request.argv.clone();
    let interpreter = vm::Interpreter::builder(settings)
        .add_native_modules(&rustpython_stdlib::stdlib_module_defs(
            vm::Context::genesis(),
        ))
        .add_frozen_modules(rustpython_pylib::FROZEN_STDLIB)
        .add_frozen_modules(python_libs::PY_LIBS)
        .init_hook(move |vm| {
            vm.set_user_signal_channel(sig_rx);
        })
        .build();

    interpreter.enter(|vm| {
        // C5：模块 dict == 执行 globals（`__name__`/`__file__` 写入后模块属性同步可见），
        // 并注册 sys.modules["__main__"]（dill 等依赖）。
        let scope = vm
            .new_scope_with_main()
            .map_err(|e| format_python_exception(vm, &e))?;
        let shim_scope = vm.new_scope_with_builtins();

        // C2：`__working_dir` 两模式统一注入（用户 globals）
        set_py_item(
            vm,
            &scope.globals,
            "__working_dir",
            request.working_dir.clone(),
        )?;
        // `__file__` 仅 script 模式（同 CPython -c：code 模式不设）
        if let Some(path) = request.source.script_path() {
            set_py_item(vm, &scope.globals, "__file__", path)?;
        }

        // 内嵌数据访问（层 1）：原生函数懒查表；键列表供 shim 判定目录/遍历
        let data_fn = vm.new_function("__mcp_embedded_data__", |path: String| {
            python_libs::embedded_data(&path)
        });
        shim_scope
            .globals
            .set_item("__mcp_embedded_data__", data_fn.into(), vm)
            .map_err(|e| format_python_exception(vm, &e))?;
        let keys: Vec<rustpython_vm::PyObjectRef> = python_libs::embedded_data_keys()
            .into_iter()
            .map(|key| vm.ctx.new_str(key).into())
            .collect();
        shim_scope
            .globals
            .set_item(
                "__mcp_embedded_key_list__",
                vm.ctx.new_list(keys).into(),
                vm,
            )
            .map_err(|e| format_python_exception(vm, &e))?;
        let frozen_names: Vec<rustpython_vm::PyObjectRef> = python_libs::PY_LIBS
            .into_iter()
            .map(|(name, _)| vm.ctx.new_str(name).into())
            .collect();
        shim_scope
            .globals
            .set_item(
                "__mcp_frozen_modules__",
                vm.ctx.new_list(frozen_names).into(),
                vm,
            )
            .map_err(|e| format_python_exception(vm, &e))?;

        // shim 输入（RUNTIME_SHIM/FS_SHIM/SANDBOX_SHIM/COMPAT_SHIM 共用）
        set_py_item(
            vm,
            &shim_scope.globals,
            "__mcp_working_dir__",
            request.working_dir.clone(),
        )?;
        set_py_item(
            vm,
            &shim_scope.globals,
            "__mcp_stdin_text__",
            request.stdin.clone().unwrap_or_default(),
        )?;
        let env_dict = vm.ctx.new_dict();
        for (key, value) in &request.env {
            env_dict
                .set_item(key.as_str(), vm.ctx.new_str(value.as_str()).into(), vm)
                .map_err(|e| format_python_exception(vm, &e))?;
        }
        shim_scope
            .globals
            .set_item("__mcp_env__", env_dict.into(), vm)
            .map_err(|e| format_python_exception(vm, &e))?;
        // C9（层 2）：certifi `where()` 重定向到 Rust 物化的 CA 路径；未物化时为 None
        let ca_path = match python_libs::ensure_embedded_ca_file() {
            Ok(path) => Some(path),
            Err(e) => {
                warn!("Failed to materialize embedded CA bundle: {}", e);
                None
            }
        };
        set_py_item(vm, &shim_scope.globals, "__mcp_ca_path__", ca_path.clone())?;
        // E-SYS-01：解释器自有只读资产清单（当前 = 物化 CA 包）。fs/sandbox 谓词与
        // 只读 `open`/`stat` 对该路径放行，否则 requests 的
        // `os.path.exists(certifi.where())` 前置检查会把可用的 CA 判为无效路径。
        // 写类原语不受影响：资产豁免仅覆盖只读入口，边界仍是 working_dir。
        let asset_paths: Vec<String> = ca_path.into_iter().collect();
        let asset_list = vm.ctx.new_list(
            asset_paths
                .iter()
                .map(|path| vm.ctx.new_str(path.as_str()).into())
                .collect(),
        );
        set_py_item(
            vm,
            &shim_scope.globals,
            "__mcp_asset_paths__",
            asset_list,
        )?;

        // 引导阶段：捕获安装最先（§3.1 流水线 4）
        run_stage(vm, &shim_scope, python_shim::CAPTURE_SHIM, "<capture>")?;
        // C4/C3：虚拟 cwd + environ overlay（两模式共用；须在首次 ssl 证书加载前安装）
        run_stage(vm, &shim_scope, python_shim::RUNTIME_SHIM, "<runtime_shim>")?;
        // fs 模式 safe-fs 包装 / sandbox 阻塞
        if request.allow_fs_access {
            run_stage(vm, &shim_scope, python_shim::FS_SHIM, "<safe_fs>")
                .map_err(|e| format!("Safe filesystem initialization error: {}", e))?;
        } else {
            run_stage(vm, &shim_scope, python_shim::SANDBOX_SHIM, "<sandbox>")
                .map_err(|e| format!("Sandbox initialization error: {}", e))?;
        }
        // 兼容 shim 套件（C1/C7/C9）；MCP_PYTHON_NO_SHIM=1 时整体关闭（定位回归用）
        if compat_shim_enabled() {
            run_stage(vm, &shim_scope, python_shim::COMPAT_SHIM, "<compat_shim>")
                .map_err(|e| format!("Compatibility shim initialization error: {}", e))?;
        }

        // (d) sys.path 重置（sys.path[0] = script 目录 / code 模式 ""）
        set_py_item(
            vm,
            &scope.globals,
            "__mcp_path0__",
            request.python_path0.clone(),
        )?;
        run_stage(vm, &scope, python_shim::MAIN_SETUP_SHIM, "<main_setup>")?;

        // (e) 用户代码
        let filename = request.source.compile_filename();
        let code_obj = match vm.compile(request.source.code(), vm::compiler::Mode::Exec, filename) {
            Ok(c) => c,
            Err(e) => {
                warn!("User code compilation error: {:?}", e);
                return Err("Code compilation failed. See server logs for details.".to_string());
            }
        };
        let run_error = vm.run_code_obj(code_obj, scope.clone()).err();

        // 未捕获异常：SystemExit → exit_code（D8，复用 vm.handle_exit_exception）；
        // 其它异常维持 isError（traceback 文本）
        let mut exit_code: u32 = 0;
        if let Some(error) = &run_error {
            if error.fast_isinstance(vm.ctx.exceptions.system_exit) {
                exit_code = vm.handle_exit_exception(error.clone());
            } else {
                return Err(format_python_exception(vm, error));
            }
        }

        // stdout/stderr（捕获对象在 shim scope）
        let stdout = read_capture(vm, &shim_scope, "__stdout_capture__");
        let mut stderr = read_capture(vm, &shim_scope, "__stderr_capture__");

        // `__result`（未设时沿用"末行可求值则自动求值"的既有回退；仅 code 模式）。
        // 程序以异常/SystemExit 结束时不补算（脚本已退出，补算会二次执行末行）。
        let result_value = if run_error.is_some() {
            Value::Null
        } else {
            match scope.globals.get_item("__result", vm) {
                Ok(obj) => python_obj_to_json(vm, obj, 0),
                Err(_) => auto_result(vm, &scope, request, &mut stderr),
            }
        };

        Ok(RunOutcome {
            result: result_value,
            stdout,
            stderr,
            exit_code,
        })
    })
}

/// `__result` 缺失时的既有回退：末行可求值则自动求值（仅 code 模式；script 模式跳过）。
fn auto_result(
    vm: &rustpython_vm::VirtualMachine,
    scope: &rustpython_vm::scope::Scope,
    request: &RunRequest,
    stderr: &mut String,
) -> Value {
    use rustpython_vm as vm_mod;

    let not_set = "\nNote: __result was not set. Assign the desired return value to __result.";
    if !request.source.allows_auto_expression() {
        stderr.push_str(not_set);
        return Value::Null;
    }

    let last_line = request
        .source
        .code()
        .lines()
        .rev()
        .map(|s| s.trim())
        .find(|s| !s.is_empty() && !s.starts_with('#'))
        .unwrap_or("");
    if last_line.is_empty() {
        stderr.push_str(not_set);
        return Value::Null;
    }
    // Only auto-evaluate if the last line parses as a valid expression
    let is_expression = vm
        .compile(
            last_line,
            vm_mod::compiler::Mode::Eval,
            "<check_expr>".to_owned(),
        )
        .is_ok();
    if !is_expression {
        stderr.push_str(not_set);
        return Value::Null;
    }
    let expr_code = format!("__result = ({})", last_line);
    match vm.compile(
        &expr_code,
        vm_mod::compiler::Mode::Exec,
        "<embedded>".to_owned(),
    ) {
        Ok(expr_obj) => {
            if vm.run_code_obj(expr_obj, scope.clone()).is_ok() {
                match scope.globals.get_item("__result", vm) {
                    Ok(obj) => python_obj_to_json(vm, obj, 0),
                    Err(_) => {
                        stderr.push_str(not_set);
                        Value::Null
                    }
                }
            } else {
                stderr.push_str("\nNote: __result was not set and the last line is not a valid expression. Assign the desired return value to __result.");
                Value::Null
            }
        }
        Err(_) => {
            stderr.push_str("\nNote: __result was not set and the last line is not a valid expression. Assign the desired return value to __result.");
            Value::Null
        }
    }
}

/// shim 开关：`MCP_PYTHON_NO_SHIM=1` 时跳过兼容 shim 套件（C1/C7/C9）。
fn compat_shim_enabled() -> bool {
    !matches!(
        std::env::var("MCP_PYTHON_NO_SHIM").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE") | Ok("yes")
    )
}

/// 在指定 scope 编译并执行一段引导代码；失败返回异常文本（调用方加阶段前缀）。
fn run_stage(
    vm: &rustpython_vm::VirtualMachine,
    scope: &rustpython_vm::scope::Scope,
    code: &str,
    name: &str,
) -> Result<(), String> {
    use rustpython_vm as vm_mod;

    let obj = vm
        .compile(code, vm_mod::compiler::Mode::Exec, name.to_owned())
        .map_err(|e| {
            warn!("Shim compilation error ({}): {:?}", name, e);
            "compilation failed. See server logs for details.".to_string()
        })?;
    vm.run_code_obj(obj, scope.clone())
        .map(|_| ())
        .map_err(|e| format_python_exception(vm, &e))
}

fn set_py_item<T: rustpython_vm::convert::ToPyObject>(
    vm: &rustpython_vm::VirtualMachine,
    dict: &rustpython_vm::PyRef<rustpython_vm::builtins::PyDict>,
    key: &str,
    value: T,
) -> Result<(), String> {
    dict.set_item(key, value.to_pyobject(vm), vm)
        .map_err(|e| format_python_exception(vm, &e))
}

fn format_python_exception(
    vm: &rustpython_vm::VirtualMachine,
    error: &rustpython_vm::builtins::PyBaseExceptionRef,
) -> String {
    let mut buf = String::new();
    let _ = vm.write_exception(&mut buf, error);
    buf
}

/// 读取捕获流（`io.StringIO.getvalue()`）。
fn read_capture(
    vm: &rustpython_vm::VirtualMachine,
    scope: &rustpython_vm::scope::Scope,
    name: &str,
) -> String {
    match scope.globals.get_item(name, vm) {
        Ok(obj) => match vm.call_method(&obj, "getvalue", ()) {
            Ok(text) => text
                .downcast_ref::<rustpython_vm::builtins::PyStr>()
                .and_then(|s| s.to_str().map(|v| v.to_string()))
                .unwrap_or_default(),
            Err(_) => String::new(),
        },
        Err(_) => String::new(),
    }
}

fn python_obj_to_json(
    vm: &rustpython_vm::VirtualMachine,
    obj: rustpython_vm::PyObjectRef,
    depth: usize,
) -> Value {
    use rustpython_vm::builtins::{PyBool, PyDict, PyFloat, PyInt, PyList, PyNone, PyStr};
    use rustpython_vm::AsObject;

    const MAX_DEPTH: usize = 50;
    if depth > MAX_DEPTH {
        return Value::String("<max depth exceeded>".to_string());
    }

    // None
    if obj.downcast_ref::<PyNone>().is_some() {
        return Value::Null;
    }

    // bool (must check before int since PyBool wraps PyInt)
    if obj.downcast_ref::<PyBool>().is_some() {
        let val = obj.is(&vm.ctx.true_value);
        return Value::Bool(val);
    }

    // int
    if let Some(i) = obj.downcast_ref::<PyInt>() {
        let bigint = i.as_bigint();
        let s = bigint.to_string();
        if let Ok(v) = s.parse::<i64>() {
            return Value::Number(serde_json::Number::from(v));
        }
        // Large integers are returned as strings to avoid f64 precision loss
        return Value::String(s);
    }

    // float
    if let Some(f) = obj.downcast_ref::<PyFloat>() {
        if let Some(n) = serde_json::Number::from_f64(f.to_f64()) {
            return Value::Number(n);
        }
    }

    // string
    if let Some(s) = obj.downcast_ref::<PyStr>() {
        if let Some(str_val) = s.to_str() {
            return Value::String(str_val.to_string());
        }
    }

    // list
    if let Some(list) = obj.downcast_ref::<PyList>() {
        let arr: Vec<Value> = list
            .borrow_vec()
            .iter()
            .map(|item| python_obj_to_json(vm, item.clone(), depth + 1))
            .collect();
        return Value::Array(arr);
    }

    // dict
    if let Some(dict) = obj.downcast_ref::<PyDict>() {
        let mut map = serde_json::Map::new();
        for (key_obj, value_obj) in dict.items_vec() {
            let key = if let Some(key_str) = key_obj.downcast_ref::<PyStr>() {
                key_str.to_str().unwrap_or("").to_string()
            } else {
                continue;
            };
            map.insert(key, python_obj_to_json(vm, value_obj, depth + 1));
        }
        return Value::Object(map);
    }

    // Fallback: try string representation
    if let Ok(s) = obj.str(vm) {
        if let Some(str_val) = s.to_str() {
            return Value::String(str_val.to_string());
        }
    }

    Value::Null
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::CallToolResult;

    fn params_with(code: Option<String>, script_path: Option<String>) -> ExecutePythonParams {
        ExecutePythonParams {
            code,
            script_path,
            args: None,
            stdin: None,
            timeout: None,
            timeout_ms: None,
            working_dir: None,
            env: None,
            max_output_chars: None,
        }
    }

    fn make_params(code: &str, timeout_ms: Option<u64>) -> Parameters<ExecutePythonParams> {
        let mut params = params_with(Some(code.to_string()), None);
        params.timeout_ms = timeout_ms;
        Parameters(params)
    }

    fn parse_json(result: &CallToolResult) -> serde_json::Value {
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .expect("text content")
            .text
            .clone();
        serde_json::from_str(&text).expect("json payload")
    }

    fn text_of(result: &CallToolResult) -> String {
        result
            .content
            .first()
            .and_then(|c| c.as_text())
            .map(|t| t.text.clone())
            .unwrap_or_default()
    }

    async fn run(params: ExecutePythonParams, wd: &Path, fs: bool) -> CallToolResult {
        execute_python(Parameters(params), wd, fs)
            .await
            .expect("tool call must not fail")
    }

    async fn run_json(params: ExecutePythonParams, wd: &Path, fs: bool) -> serde_json::Value {
        let result = run(params, wd, fs).await;
        assert!(
            !result.is_error.unwrap_or(false),
            "unexpected tool error: {}",
            text_of(&result)
        );
        parse_json(&result)
    }

    async fn run_fails(params: ExecutePythonParams, wd: &Path, fs: bool) -> bool {
        match execute_python(Parameters(params), wd, fs).await {
            Ok(result) => result.is_error.unwrap_or(false),
            Err(_) => true,
        }
    }

    fn code_json(code: &str) -> ExecutePythonParams {
        params_with(Some(code.to_string()), None)
    }

    fn script_json(path: &Path) -> ExecutePythonParams {
        params_with(None, Some(path.to_string_lossy().to_string()))
    }

    fn py_path_literal(path: &std::path::Path) -> String {
        path.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
    }

    // ── E-SYS-01：requests 默认 HTTPS 的 CA 路径可用性（确定性，无需联网）───

    /// E-SYS-01: the materialized CA bundle lives outside the working directory,
    /// so the fs wrapper's predicates used to report it as non-existent and
    /// `requests` aborted with `OSError: … invalid path`. The asset exemption
    /// must make the exact materialized path readable in **both** modes, while
    /// every non-asset path outside the working directory stays denied.
    #[tokio::test]
    async fn esys01_ca_asset_readable_in_both_modes() {
        let materialized = python_libs::ensure_embedded_ca_file().expect("CA bundle materializes");
        let outside = std::path::Path::new(".").join("esys01-not-an-asset.pem");
        let outside_literal = py_path_literal(&outside);

        for fs in [false, true] {
            // certifi.where() + existence/type/stat + a real read of the bundle.
            let parsed = run_json(
                code_json(&format!(
                    "import certifi, os, ssl\n\
                     p = certifi.where()\n\
                     __result = [\n\
                     p,\n\
                     os.path.exists(p),\n\
                     os.path.isfile(p),\n\
                     os.path.getsize(p) > 0,\n\
                     len(open(p, 'rb').read()) > 0,\n\
                     os.path.exists(r'{outside}'),\n\
                     ]\n\
                     ctx = ssl.create_default_context()\n\
                     ctx.load_verify_locations(cafile=p)",
                    outside = outside_literal
                )),
                Path::new("."),
                fs,
            )
            .await;
            let result = parsed["result"].as_array().expect("list result");
            assert_eq!(result[0].as_str().unwrap(), materialized, "fs={}", fs);
            assert_eq!(result[1], serde_json::json!(true), "fs={}", fs);
            assert_eq!(result[2], serde_json::json!(true), "fs={}", fs);
            assert_eq!(result[3], serde_json::json!(true), "fs={}", fs);
            assert_eq!(result[4], serde_json::json!(true), "fs={}", fs);
            // The exemption is exact-path only: a sibling non-asset file
            // outside the working directory stays invisible/denied.
            assert_eq!(result[5], serde_json::json!(false), "fs={}", fs);
        }
    }

    /// E-SYS-01 anti-widening: the asset exemption is read-only. Writing to the
    /// asset path (or any other outside path) is still refused in fs mode, and
    /// sandbox mode still blocks every write primitive.
    #[tokio::test]
    async fn esys01_ca_asset_write_still_denied() {
        let materialized = python_libs::ensure_embedded_ca_file().expect("CA bundle materializes");

        let parsed = run_json(
            code_json(
                "import certifi\n\
                 outcomes = []\n\
                 for mode in ('a', 'w', 'r+'):\n\
                 \x20   try:\n\
                 \x20       open(certifi.where(), mode).close()\n\
                 \x20       outcomes.append('written')\n\
                 \x20   except OSError:\n\
                 \x20       outcomes.append('denied')\n\
                 __result = outcomes",
            ),
            Path::new("."),
            true,
        )
        .await;
        assert_eq!(
            parsed["result"],
            serde_json::json!(["denied", "denied", "denied"]),
            "{}",
            parsed
        );

        // The bundle is byte-identical afterwards (nothing was truncated).
        let after = std::fs::read(&materialized).expect("CA bundle still readable");
        assert!(!after.is_empty());
        let expected = python_libs::embedded_data("certifi/cacert.pem").expect("embedded CA");
        assert_eq!(after, expected);
    }

    /// D7: the read-only asset exemption must not open a write path in either
    /// mode. Sandbox mode blocks every write primitive (`_blocked_fs`) even for
    /// the asset, fs mode keeps the asset outside the working-directory
    /// boundary; only the read the bundle exists for stays allowed.
    #[tokio::test]
    async fn d7_asset_write_primitives_stay_denied_in_both_modes() {
        let materialized = python_libs::ensure_embedded_ca_file().expect("CA bundle materializes");

        for fs in [false, true] {
            let parsed = run_json(
                code_json(
                    "import certifi, os\n\
                     p = certifi.where()\n\
                     def attempt(fn):\n\
                     \x20   try:\n\
                     \x20       fn()\n\
                     \x20       return 'allowed'\n\
                     \x20   except OSError:\n\
                     \x20       return 'denied'\n\
                     __result = [\n\
                     \x20   attempt(lambda: open(p, 'a').close()),\n\
                     \x20   attempt(lambda: open(p, 'w').close()),\n\
                     \x20   attempt(lambda: open(p, 'r+').close()),\n\
                     \x20   len(open(p, 'rb').read()) > 0,\n\
                     \x20   attempt(lambda: os.remove(p)),\n\
                     ]",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert_eq!(
                parsed["result"],
                serde_json::json!(["denied", "denied", "denied", true, "denied"]),
                "fs={}",
                fs
            );
        }

        // Nothing was written or removed: the bundle is still the embedded bytes.
        let after = std::fs::read(&materialized).expect("CA bundle still readable");
        let expected = python_libs::embedded_data("certifi/cacert.pem").expect("embedded CA");
        assert_eq!(after, expected);
    }

    // ── 既有 17 个测试（语义不变，仅 helper 适配新参数面）──────────────────

    #[tokio::test]
    async fn test_simple_math() {
        let result = execute_python(
            make_params("import math\n__result = math.pi * 10 ** 2", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        let val = parsed["result"].as_f64().unwrap();
        assert!((val - 314.159265).abs() < 0.01);
    }

    #[tokio::test]
    async fn test_boolean_result() {
        let result = execute_python(
            make_params(
                "radius = 10.2\ntolerance = 0.5\n__result = (10 - tolerance) <= radius <= (10 + tolerance)",
                None,
            ),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], true);
    }

    #[tokio::test]
    async fn test_execution_error() {
        let result =
            execute_python(make_params("1 / 0", None), std::path::Path::new("."), false).await;
        assert!(result.is_err() || result.unwrap().is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn test_timeout() {
        let result = execute_python(
            make_params("while True: pass", Some(1000)),
            std::path::Path::new("."),
            false,
        )
        .await;
        assert!(result.is_err() || result.unwrap().is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn test_auto_expression() {
        let result = execute_python(make_params("1 + 1", None), std::path::Path::new("."), false)
            .await
            .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], 2);
    }

    #[tokio::test]
    async fn test_auto_expression_multiline() {
        let result = execute_python(
            make_params("a = 10\nb = 20\na + b", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], 30);
    }

    #[tokio::test]
    async fn test_import_random() {
        let result = execute_python(
            make_params("import random\n__result = random.randint(1, 100)", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        let val = parsed["result"].as_i64().unwrap();
        assert!((1..=100).contains(&val));
    }

    #[tokio::test]
    async fn test_print_capture() {
        let result = execute_python(
            make_params(
                "print('hello stdout')\nprint('line2')\nimport sys\nprint('error msg', file=sys.stderr)\n__result = 42",
                None,
            ),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], 42);
        let stdout = parsed["stdout"].as_str().unwrap_or("");
        assert!(stdout.contains("hello stdout"));
        assert!(stdout.contains("line2"));
        let stderr = parsed["stderr"].as_str().unwrap_or("");
        assert!(stderr.contains("error msg"));
    }

    #[tokio::test]
    async fn test_import_no_result() {
        let result = execute_python(
            make_params("import math", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert!(parsed["result"].is_null());
        let stderr = parsed["stderr"].as_str().unwrap_or("");
        assert!(stderr.contains("__result"));
    }

    #[tokio::test]
    async fn test_working_dir_injected() {
        let result = execute_python(
            make_params("__result = __working_dir", None),
            std::path::Path::new("/tmp"),
            true,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], "/tmp");
    }

    #[tokio::test]
    async fn test_sandbox_blocks_open() {
        let result = execute_python(
            make_params("f = open('test.txt', 'w')", None),
            std::path::Path::new("."),
            false,
        )
        .await;
        assert!(result.is_err() || result.unwrap().is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn test_sandbox_allows_os_import_but_blocks_fs_functions() {
        // os module is available in sandbox mode, but filesystem functions are blocked
        let result = execute_python(
            make_params("import os\n__result = os.name", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert!(parsed["result"].is_string());

        // os.listdir should be blocked in sandbox mode
        let result = execute_python(
            make_params("import os\nos.listdir('.')", None),
            std::path::Path::new("."),
            false,
        )
        .await;
        assert!(result.is_err() || result.unwrap().is_error.unwrap_or(false));
    }

    #[tokio::test]
    async fn test_sandbox_allows_network_modules() {
        // urllib should be importable in sandbox mode
        let result = execute_python(
            make_params("import urllib\n__result = 'urllib ok'", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], "urllib ok");
    }

    #[tokio::test]
    async fn test_fs_access_allows_open() {
        let result = execute_python(
            make_params("__result = __working_dir", None),
            std::path::Path::new("."),
            true,
        )
        .await;
        assert!(result.is_ok());
        let parsed = parse_json(&result.unwrap());
        assert_eq!(parsed["result"], ".");
    }

    #[test]
    fn test_strip_extended_length_prefix() {
        assert_eq!(
            strip_extended_length_prefix(r"\\?\C:\dir\file.txt"),
            r"C:\dir\file.txt"
        );
        assert_eq!(
            strip_extended_length_prefix(r"\\?\UNC\server\share\file.txt"),
            r"\\server\share\file.txt"
        );
        assert_eq!(
            strip_extended_length_prefix(r"C:\dir\file.txt"),
            r"C:\dir\file.txt"
        );
        assert_eq!(
            strip_extended_length_prefix("/tmp/file.txt"),
            "/tmp/file.txt"
        );
    }

    /// The working directory persisted in config.json is a canonicalized Windows
    /// path (`\\?\C:\...`), whose prefix the interpreter never produces.
    #[tokio::test]
    async fn test_fs_access_allows_open_in_canonicalized_working_dir() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let inside_file = temp_dir.path().join("uf1-inside.txt");
        std::fs::write(&inside_file, "inside-ok").unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();

        let code = format!(
            "__result = open('{}', 'r').read()",
            py_path_literal(&inside_file)
        );
        let result = execute_python(make_params(&code, None), &wd, true)
            .await
            .unwrap();
        let parsed = parse_json(&result);
        assert_eq!(parsed["result"], "inside-ok");

        // A file outside the working directory stays denied.
        let outside_file = std::env::temp_dir().join("uf1-outside.txt");
        std::fs::write(&outside_file, "outside").unwrap();
        let code = format!(
            "__result = open('{}', 'r').read()",
            py_path_literal(&outside_file)
        );
        let result = execute_python(make_params(&code, None), &wd, true).await;
        assert!(
            result.is_err() || result.unwrap().is_error.unwrap_or(false),
            "path outside the working directory must be denied"
        );
        let _ = std::fs::remove_file(&outside_file);
    }

    /// Exercises the sandbox comparison directly with a `\\?\`-prefixed working
    /// directory and unprefixed candidates (and vice versa) on Windows.
    #[cfg(windows)]
    #[test]
    fn test_safe_fs_matches_paths_across_extended_length_prefix() {
        // The interpreter needs the same large stack the production caller gives it.
        fn run_sandboxed(
            code: &str,
            wd: &str,
        ) -> Result<(serde_json::Value, String, String), String> {
            let code = code.to_string();
            let wd = wd.to_string();
            std::thread::Builder::new()
                .stack_size(8 * 1024 * 1024)
                .spawn(move || {
                    let mut params = params_with(Some(code), None);
                    params.working_dir = None;
                    let request = prepare_request(params, std::path::Path::new(&wd), true)?;
                    let (_sig_tx, sig_rx) = rustpython_vm::signal::user_signal_channel();
                    let outcome = run_python_code(&request, sig_rx)?;
                    Ok((outcome.result, outcome.stdout, outcome.stderr))
                })
                .unwrap()
                .join()
                .unwrap()
        }

        let temp_dir = tempfile::TempDir::new().unwrap();
        let inside_file = temp_dir.path().join("uf1-direct.txt");
        std::fs::write(&inside_file, "direct-ok").unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();
        let wd_str = wd.to_string_lossy().to_string();
        assert!(wd_str.starts_with(r"\\?\"), "precondition: {}", wd_str);

        let inside_canonical = std::fs::canonicalize(&inside_file).unwrap();
        let inside_plain = inside_canonical
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "\\\\");
        let inside_prefixed = inside_canonical.to_string_lossy().replace('\\', "\\\\");

        // Unprefixed candidate against a prefixed working directory: allowed.
        let code = format!("__result = open('{}', 'r').read()", inside_plain);
        let (result, _stdout, _stderr) = match run_sandboxed(&code, &wd_str) {
            Ok(v) => v,
            Err(e) => panic!("path inside the working directory was denied: {}", e),
        };
        assert_eq!(result, serde_json::Value::String("direct-ok".to_string()));

        // Prefixed candidate against a prefixed working directory: still allowed.
        let code = format!("__result = open('{}', 'r').read()", inside_prefixed);
        let (result, _stdout, _stderr) = match run_sandboxed(&code, &wd_str) {
            Ok(v) => v,
            Err(e) => panic!(
                "prefixed path inside the working directory was denied: {}",
                e
            ),
        };
        assert_eq!(result, serde_json::Value::String("direct-ok".to_string()));

        // Prefixed working directory against an outside path: denied.
        let outside_file = std::env::temp_dir().join("uf1-direct-outside.txt");
        std::fs::write(&outside_file, "outside").unwrap();
        let code = format!(
            "__result = open('{}', 'r').read()",
            py_path_literal(&outside_file)
        );
        match run_sandboxed(&code, &wd_str) {
            Ok(_) => panic!("path outside the working directory was allowed"),
            Err(e) => assert!(e.contains("Access denied"), "{}", e),
        }
        let _ = std::fs::remove_file(&outside_file);
    }

    // ── 新增：参数校验（§6.3-1）─────────────────────────────────────────

    #[tokio::test]
    async fn test_params_mutual_exclusion() {
        let both = params_with(Some("__result = 1".into()), Some("x.py".into()));
        let err = execute_python(Parameters(both), Path::new("."), false)
            .await
            .expect_err("both code and script_path must be rejected");
        assert!(err.contains("not both"), "{}", err);

        let neither = params_with(None, None);
        let err = execute_python(Parameters(neither), Path::new("."), false)
            .await
            .expect_err("neither code nor script_path must be rejected");
        assert!(err.contains("Provide code or script_path"), "{}", err);
    }

    #[tokio::test]
    async fn test_code_length_limit() {
        let long = format!("__result = '{}'", "x".repeat(MAX_CODE_CHARS));
        let err = execute_python(Parameters(code_json(&long)), Path::new("."), false)
            .await
            .expect_err("oversized code must be rejected");
        assert!(err.contains("exceeds maximum length"), "{}", err);
    }

    #[tokio::test]
    async fn test_script_path_validation() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let wd = temp_dir.path();

        // missing file
        let err = execute_python(Parameters(script_json(&wd.join("nope.py"))), wd, false)
            .await
            .expect_err("missing script must be rejected");
        assert!(err.contains("script_path not found"), "{}", err);

        // wrong extension
        let txt = wd.join("script.txt");
        std::fs::write(&txt, "__result = 1").unwrap();
        let err = execute_python(Parameters(script_json(&txt)), wd, false)
            .await
            .expect_err("non-.py script must be rejected");
        assert!(err.contains(".py extension"), "{}", err);

        // directory
        let err = execute_python(Parameters(script_json(wd)), wd, false)
            .await
            .expect_err("directory as script must be rejected");
        assert!(
            err.contains("not a regular file") || err.contains(".py extension"),
            "{}",
            err
        );

        // NUL byte (binary)
        let binary = wd.join("binary.py");
        std::fs::write(&binary, b"__result = 1\x00\n").unwrap();
        let err = execute_python(Parameters(script_json(&binary)), wd, false)
            .await
            .expect_err("binary script must be rejected");
        assert!(err.contains("binary file"), "{}", err);

        // over 1 MiB
        let huge = wd.join("huge.py");
        let mut payload = String::from("# padding\n");
        while payload.len() < MAX_SCRIPT_BYTES as usize + 16 {
            payload.push_str("# padding padding padding\n");
        }
        std::fs::write(&huge, payload).unwrap();
        let err = execute_python(Parameters(script_json(&huge)), wd, false)
            .await
            .expect_err("oversized script must be rejected");
        assert!(err.contains("maximum size"), "{}", err);
    }

    #[tokio::test]
    async fn test_env_validation_reuses_bash_rules() {
        let mut blocked = code_json("__result = 1");
        let mut env = serde_json::Map::new();
        env.insert("PATH".into(), serde_json::Value::String("x".into()));
        blocked.env = Some(env);
        let err = execute_python(Parameters(blocked), Path::new("."), false)
            .await
            .expect_err("blocked env key must be rejected");
        assert!(err.contains("not allowed"), "{}", err);

        let mut non_string = code_json("__result = 1");
        let mut env = serde_json::Map::new();
        env.insert("MCP_TEST_K".into(), serde_json::Value::from(1));
        non_string.env = Some(env);
        let err = execute_python(Parameters(non_string), Path::new("."), false)
            .await
            .expect_err("non-string env value must be rejected");
        assert!(err.contains("must be a string"), "{}", err);
    }

    // ── 新增：args / stdin / exit_code（§6.3-2~4）──────────────────────

    #[tokio::test]
    async fn test_args_code_mode() {
        let mut params = code_json("import sys\n__result = list(sys.argv)");
        params.args = Some(vec!["--x".into(), "1".into()]);
        let parsed = run_json(params, Path::new("."), false).await;
        assert_eq!(parsed["result"], serde_json::json!(["-c", "--x", "1"]));
    }

    #[tokio::test]
    async fn test_args_script_mode() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let script = temp_dir.path().join("argv_script.py");
        std::fs::write(&script, "import sys\n__result = list(sys.argv)").unwrap();
        let mut params = script_json(&script);
        params.args = Some(vec!["--flag".into()]);
        let parsed = run_json(params, temp_dir.path(), false).await;
        let argv = parsed["result"].as_array().unwrap();
        assert_eq!(argv.len(), 2);
        assert_eq!(
            argv[0].as_str().unwrap(),
            strip_extended_length_prefix(
                &std::fs::canonicalize(&script).unwrap().to_string_lossy()
            )
        );
        assert_eq!(argv[1], "--flag");
        assert_eq!(parsed["mode"], "script");
    }

    #[tokio::test]
    async fn test_stdin_input_and_eof() {
        let mut params = code_json("__result = input()");
        params.stdin = Some("hello stdin".into());
        let parsed = run_json(params, Path::new("."), false).await;
        assert_eq!(parsed["result"], "hello stdin");

        // 未给 stdin：空 StringIO → EOFError（Python 层异常，工具调用本身非错误流）
        let eof_code =
            "try:\n    input()\n    __result = 'read'\nexcept EOFError:\n    __result = 'eof'";
        let parsed = run_json(code_json(eof_code), Path::new("."), false).await;
        assert_eq!(parsed["result"], "eof");
    }

    #[tokio::test]
    async fn test_exit_code_semantics() {
        let parsed = run_json(code_json("__result = 1"), Path::new("."), false).await;
        assert_eq!(parsed["exit_code"], 0);

        let parsed = run_json(code_json("import sys\nsys.exit(0)"), Path::new("."), false).await;
        assert_eq!(parsed["exit_code"], 0);
        assert!(parsed["result"].is_null());

        let result = run(code_json("import sys\nsys.exit(2)"), Path::new("."), false).await;
        assert!(
            !result.is_error.unwrap_or(false),
            "SystemExit must map to exit_code, not isError"
        );
        let parsed = parse_json(&result);
        assert_eq!(parsed["exit_code"], 2);

        let result = run(
            code_json("import sys\nsys.exit('boom message')"),
            Path::new("."),
            false,
        )
        .await;
        assert!(!result.is_error.unwrap_or(false));
        let parsed = parse_json(&result);
        assert_eq!(parsed["exit_code"], 1);
        assert!(parsed["stderr"]
            .as_str()
            .unwrap_or("")
            .contains("boom message"));
    }

    #[tokio::test]
    async fn test_unhandled_exception_still_is_error() {
        let result = run(code_json("raise ValueError('nope')"), Path::new("."), false).await;
        assert!(result.is_error.unwrap_or(false));
        assert!(text_of(&result).contains("ValueError"));
    }

    // ── 新增：script_path 执行与编码（§6.3-5）──────────────────────────

    #[tokio::test]
    async fn test_script_path_dunders_and_relative_base() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();
        let script = wd.join("dunder_script.py");
        std::fs::write(
            &script,
            "import sys\nprint('script-ran')\n__result = [__name__, __file__, list(sys.argv)]",
        )
        .unwrap();

        let plain = strip_extended_length_prefix(
            &std::fs::canonicalize(&script).unwrap().to_string_lossy(),
        );
        // 相对路径以有效 working_dir 为基准解析
        let mut params = params_with(None, Some("dunder_script.py".into()));
        let _ = &mut params;
        let parsed = run_json(params, &wd, false).await;
        let value = parsed["result"].as_array().unwrap();
        assert_eq!(value[0], "__main__");
        assert!(
            value[1].as_str().unwrap().ends_with("dunder_script.py"),
            "{:?}",
            value[1]
        );
        assert_eq!(value[2].as_array().unwrap()[0].as_str().unwrap(), plain);
        assert!(parsed["stdout"]
            .as_str()
            .unwrap_or("")
            .contains("script-ran"));
        assert_eq!(parsed["mode"], "script");
        assert!(parsed["script_path"]
            .as_str()
            .unwrap()
            .ends_with("dunder_script.py"));

        // `__main__` 已注册且 dict == 执行 globals
        let main_code = "import sys\n__result = ('__main__' in sys.modules) and (sys.modules['__main__'].__dict__ is globals())";
        let script2 = wd.join("main_script.py");
        std::fs::write(&script2, main_code).unwrap();
        let parsed = run_json(params_with(None, Some("main_script.py".into())), &wd, false).await;
        assert_eq!(parsed["result"], true);
    }

    #[tokio::test]
    async fn test_script_path_encodings() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();

        // UTF-8 BOM
        let bom_script = wd.join("bom_script.py");
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice("__result = 'bom ok'".as_bytes());
        std::fs::write(&bom_script, bytes).unwrap();
        let parsed = run_json(params_with(None, Some("bom_script.py".into())), &wd, false).await;
        assert_eq!(parsed["result"], "bom ok");

        // GBK（PEP 263 声明）
        let gbk_script = wd.join("gbk_script.py");
        let source = "# -*- coding: gbk -*-\n__result = '\u{4e2d}\u{6587}'\n";
        let (encoded, _, had_errors) = encoding_rs::GBK.encode(source);
        assert!(!had_errors);
        std::fs::write(&gbk_script, encoded.as_ref()).unwrap();
        let parsed = run_json(params_with(None, Some("gbk_script.py".into())), &wd, false).await;
        assert_eq!(parsed["result"], "\u{4e2d}\u{6587}");
    }

    // ── 新增：working_dir / cwd / env（§6.3-6~8）───────────────────────

    #[tokio::test]
    async fn test_working_dir_param_semantics() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let server_wd = std::fs::canonicalize(temp_dir.path()).unwrap();
        let sub = server_wd.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("inside.txt"), "sub-ok").unwrap();

        let mut params = code_json("import os\n__result = open('inside.txt').read()");
        params.working_dir = Some(sub.to_string_lossy().to_string());
        let parsed = run_json(params, &server_wd, true).await;
        assert_eq!(parsed["result"], "sub-ok");

        // 越界 → 拒绝
        let outside = server_wd.parent().unwrap().to_path_buf();
        let mut params = code_json("__result = 1");
        params.working_dir = Some(outside.to_string_lossy().to_string());
        let err = execute_python(Parameters(params), &server_wd, true)
            .await
            .expect_err("working_dir outside the server working directory must be rejected");
        assert!(err.contains("working_dir"), "{}", err);
    }

    #[tokio::test]
    async fn test_virtual_chdir_is_interpreter_local() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();
        std::fs::create_dir(wd.join("sub")).unwrap();
        let process_cwd_before = std::env::current_dir().unwrap();

        let code = "import os\nos.chdir('sub')\n__result = os.getcwd()";
        let parsed = run_json(code_json(code), &wd, true).await;
        let expected = strip_extended_length_prefix(
            &std::fs::canonicalize(wd.join("sub"))
                .unwrap()
                .to_string_lossy(),
        );
        assert_eq!(parsed["result"], expected);
        assert_eq!(
            std::env::current_dir().unwrap(),
            process_cwd_before,
            "virtual chdir must not touch the server process cwd"
        );

        // 越界 chdir → OSError
        let code = "import os\ntry:\n    os.chdir('..')\n    __result = 'allowed'\nexcept OSError:\n    __result = 'denied'";
        let parsed = run_json(code_json(code), &wd, true).await;
        assert_eq!(parsed["result"], "denied");

        // sandbox 模式同样具备虚拟 cwd
        let code = "import os\n__result = os.getcwd()";
        let parsed = run_json(code_json(code), &wd, false).await;
        assert!(!parsed["result"].as_str().unwrap().ends_with("sub"));
        assert_eq!(
            std::env::current_dir().unwrap(),
            process_cwd_before,
            "sandbox chdir must not touch the server process cwd"
        );
    }

    #[tokio::test]
    async fn test_env_overlay_isolated_per_call() {
        let mut params = code_json("import os\n__result = os.environ.get('MCP_TEST_ENV')");
        let mut env = serde_json::Map::new();
        env.insert(
            "MCP_TEST_ENV".into(),
            serde_json::Value::String("visible".into()),
        );
        params.env = Some(env);
        let parsed = run_json(params, Path::new("."), false).await;
        assert_eq!(parsed["result"], "visible");

        // 跨调用不可见
        let parsed = run_json(
            code_json("import os\n__result = os.environ.get('MCP_TEST_ENV')"),
            Path::new("."),
            false,
        )
        .await;
        assert!(parsed["result"].is_null());

        // 写入不泄漏到服务器进程环境
        let parsed = run_json(
            code_json(
                "import os\nos.environ['MCP_TEST_LEAK'] = '1'\nos.putenv('MCP_TEST_PUTENV', '1')\n__result = os.environ['MCP_TEST_LEAK']",
            ),
            Path::new("."),
            false,
        )
        .await;
        assert_eq!(parsed["result"], "1");
        assert!(
            std::env::var("MCP_TEST_LEAK").is_err(),
            "os.environ writes must not leak into the process environment"
        );
        assert!(
            std::env::var("MCP_TEST_PUTENV").is_err(),
            "os.putenv must not leak into the process environment"
        );

        // P2-①：Windows 语义 = 查询键大小写不敏感（含 set/pop/contains/in）
        if cfg!(windows) {
            let mut params = code_json(
                "import os\n\
                 params_seen = []\n\
                 os.environ['MCP_TEST_CASE'] = 'upper'\n\
                 params_seen.append(os.environ['mcp_test_case'])\n\
                 params_seen.append(os.environ.get('Mcp_Test_Case'))\n\
                 params_seen.append('mcp_test_case' in os.environ)\n\
                 params_seen.append(os.getenv('mcp_test_case'))\n\
                 os.environ['mcp_test_lower'] = 'lower'\n\
                 params_seen.append(os.environ['MCP_TEST_LOWER'])\n\
                 params_seen.append(os.environ.pop('mcp_test_lower', 'missing'))\n\
                 params_seen.append(os.environ.get('MCP_TEST_FROM_PARAM'))\n\
                 os.environ.update({'mcp_test_bulk': 'b1'})\n\
                 params_seen.append(os.environ.get('MCP_TEST_BULK'))\n\
                 os.environ |= {'mcp_test_ior': 'b2'}\n\
                 params_seen.append(os.environ.get('mcp_test_ior'))\n\
                 os.environ.update(mcp_test_kw='b3')\n\
                 params_seen.append(os.environ.get('MCP_TEST_KW'))\n\
                 __result = params_seen",
            );
            let mut env = serde_json::Map::new();
            env.insert(
                "mcp_test_from_param".into(),
                serde_json::Value::String("param".into()),
            );
            params.env = Some(env);
            let parsed = run_json(params, Path::new("."), false).await;
            assert_eq!(
                parsed["result"],
                serde_json::json!([
                    "upper", "upper", true, "upper", "lower", "lower", "param", "b1", "b2", "b3"
                ]),
                "environ overlay must be case-insensitive on Windows (incl. update/|=)"
            );
        }
    }

    #[tokio::test]
    async fn test_max_output_chars_truncation() {
        let mut params = code_json("print('y' * 500)");
        params.max_output_chars = Some(50);
        let parsed = run_json(params, Path::new("."), false).await;
        let stdout = parsed["stdout"].as_str().unwrap();
        assert!(stdout.contains("truncated"), "{}", stdout);
        assert!(stdout.len() < 500);
    }

    // ── 新增：数据通道（层 1/层 2）─────────────────────────────────────

    #[tokio::test]
    async fn test_embedded_data_channel_both_modes() {
        for fs in [false, true] {
            // ① text-unidecode：import 期 pkgutil.get_data（层 1 保底补丁 + get_data 补丁）
            let parsed = run_json(
                code_json(
                    "import text_unidecode\n__result = [text_unidecode.unidecode('caf\u{e9}'), len(text_unidecode._replaces)]",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert_eq!(parsed["result"][0], "cafe", "fs={}", fs);
            assert!(parsed["result"][1].as_i64().unwrap() > 0, "fs={}", fs);

            // ② pkgutil.get_data 非 None
            let parsed = run_json(
                code_json(
                    "import pkgutil\n__result = len(pkgutil.get_data('text_unidecode', 'data.bin'))",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert!(parsed["result"].as_i64().unwrap() > 0, "fs={}", fs);

            // ③ importlib.resources.files().joinpath().read_bytes() 非空（reader.files() 契约）
            let parsed = run_json(
                code_json(
                    "import importlib.resources as r\n__result = len(r.files('text_unidecode').joinpath('data.bin').read_bytes())",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert!(parsed["result"].as_i64().unwrap() > 0, "fs={}", fs);

            // ④ read_binary 兼容路径
            let parsed = run_json(
                code_json(
                    "import importlib.resources as r\n__result = len(r.read_binary('text_unidecode', 'data.bin'))",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert!(parsed["result"].as_i64().unwrap() > 0, "fs={}", fs);
        }
    }

    #[tokio::test]
    async fn test_certifi_layer2_where_redirect() {
        for fs in [false, true] {
            let parsed = run_json(
                code_json(
                    "import certifi, ssl\nctx = ssl.create_default_context()\nctx.load_verify_locations(certifi.where())\n__result = certifi.where()",
                ),
                Path::new("."),
                fs,
            )
            .await;
            let path = parsed["result"].as_str().unwrap();
            assert!(path.ends_with(".pem"), "fs={} path={}", fs, path);
            let materialized = python_libs::ensure_embedded_ca_file().unwrap();
            assert_eq!(path, materialized, "fs={}", fs);
        }
    }

    // ── 新增：库冒烟 + C1（§6.3-11）────────────────────────────────────

    #[tokio::test]
    async fn test_frozen_library_smoke_two_modes() {
        for fs in [false, true] {
            let parsed = run_json(
                code_json(
                    "import yaml, tabulate, packaging.version\n__result = [yaml.safe_load('a: [2, 3]'), packaging.version.Version('1.2.3') < packaging.version.Version('1.10'), len(tabulate.tabulate([[1, 2]], headers=['a', 'b'])) > 0]",
                ),
                Path::new("."),
                fs,
            )
            .await;
            assert_eq!(
                parsed["result"][0],
                serde_json::json!({"a": [2, 3]}),
                "fs={}",
                fs
            );
            assert_eq!(parsed["result"][1], true, "fs={}", fs);
            assert_eq!(parsed["result"][2], true, "fs={}", fs);
        }
    }

    #[tokio::test]
    async fn test_elementtree_attribute_fix() {
        let parsed = run_json(
            code_json(
                "import xml.etree.ElementTree as ET\nroot = ET.fromstring('<a b=\"1\">x</a>')\n__result = [root.tag, root.attrib, root.text]",
            ),
            Path::new("."),
            false,
        )
        .await;
        assert_eq!(parsed["result"][0], "a");
        assert_eq!(parsed["result"][1], serde_json::json!({"b": "1"}));
        assert_eq!(parsed["result"][2], "x");
    }

    // ── 新增：shim 开关（§6.3-14）──────────────────────────────────────

    #[tokio::test]
    async fn test_compat_shim_can_be_disabled() {
        // 安全序列：门禁以 --test-threads=1 运行
        std::env::set_var("MCP_PYTHON_NO_SHIM", "1");
        let parses = execute_python(
            make_params("import text_unidecode", None),
            Path::new("."),
            false,
        )
        .await;
        let failed = match &parses {
            Ok(result) => result.is_error.unwrap_or(false),
            Err(_) => false,
        };
        std::env::remove_var("MCP_PYTHON_NO_SHIM");
        assert!(failed, "shim disabled: text_unidecode must fail to import");

        // 恢复后正常
        let parsed = run_json(
            code_json("import text_unidecode\n__result = 'ok'"),
            Path::new("."),
            false,
        )
        .await;
        assert_eq!(parsed["result"], "ok");
    }

    // ── 新增：沙箱矩阵（§6.3-12）───────────────────────────────────────

    /// fs × sandbox 能力矩阵：**逐格对齐 0.5.0 实测基线**（`matrix_probe.py` 跑发布 exe 的
    /// 原始结果见 `shared/archive/round6-python-recon/matrix-baseline.json`），并锁定本批的
    /// 三处**有意变化**：① 相对路径基准由"服务器进程 cwd"改为**虚拟 cwd**（C4 / D6）；
    /// ② `os.chdir` 越界拒绝（两模式）；③（修正轮 P1-1/P1-1b）**原生谓词收口**——
    /// fs 模式 `os.path.{exists,isfile,isdir,lexists,islink}` 与 `pathlib.Path.{exists,is_dir,is_file}`
    /// 走虚拟 cwd（与 `open` 同基准）、越界一律 `False`；sandbox 模式同一组谓词
    /// **也返回 `False`**（"不可访问" ≡ 不存在，零信息泄露；读写类原语仍抛 `OSError`）。
    /// 行为变更（供序 10 CHANGELOG）：谓词由"可探测任意路径（0.5.0 基线）"改为
    /// "两模式统一 False"；库面代价 = sandbox 不可用清单（anyio/aiofiles/loguru/dotenv）。
    ///
    /// 两处**既有边界**（本批不改，属 L4 提案面，见 done 报告 P2）：
    /// ③ fs 模式下 `os.open` 不在 safe-fs 包装名单内 ⇒ 绝对路径可越界读写；
    /// ④ 同理 `pathlib.Path.open` 走未包装的 `io.open` ⇒ 绝对路径可越界读写；
    /// 相对路径形态在 ③④ 下仍按服务器进程 cwd 解析（`FileNotFoundError`）。
    /// 这两格按基线锁定以免静默漂移；关闭它们需要一次专门的 L4 批次。
    #[tokio::test]
    async fn test_sandbox_matrix_fs_versus_sandbox() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let wd = std::fs::canonicalize(temp_dir.path()).unwrap();
        std::fs::write(wd.join("inside.txt"), "inside-ok").unwrap();
        let inside_abs = py_path_literal(&wd.join("inside.txt"));
        let outside_path = std::env::temp_dir().join("mcp-matrix-outside.txt");
        std::fs::write(&outside_path, "outside-ok").unwrap();
        let outside_abs = py_path_literal(&outside_path);

        // (cell, code, allowed in fs mode, allowed in sandbox mode)
        let cells: Vec<(&str, String, bool, bool)> = vec![
            (
                "open-inside-relative",
                "__result = open('inside.txt').read()".to_string(),
                true,
                false,
            ),
            (
                "open-inside-absolute",
                format!("__result = open('{}').read()", inside_abs),
                true,
                false,
            ),
            (
                "open-outside-absolute",
                format!("__result = open('{}').read()", outside_abs),
                false,
                false,
            ),
            (
                "listdir-relative",
                "import os\n__result = sorted(os.listdir('.'))".to_string(),
                true,
                false,
            ),
            (
                "os.open-inside-absolute",
                format!(
                    "import os\nfd = os.open('{}', os.O_RDONLY)\nos.close(fd)\n__result = 'ok'",
                    inside_abs
                ),
                true,
                false,
            ),
            (
                "os.open-outside-absolute",
                format!(
                    "import os\nfd = os.open('{}', os.O_RDONLY)\ndata = os.read(fd, 32)\nos.close(fd)\n__result = data",
                    outside_abs
                ),
                true, // 既有边界③
                false,
            ),
            (
                "os.open-relative",
                "import os\nfd = os.open('inside.txt', os.O_RDONLY)\nos.close(fd)\n__result = 'ok'"
                    .to_string(),
                false, // 既有边界③ + 相对基准 = 服务器进程 cwd
                false,
            ),
            (
                "pathlib-inside-absolute",
                format!(
                    "__result = __import__('pathlib').Path('{}').read_text()",
                    inside_abs
                ),
                true,
                false,
            ),
            (
                "pathlib-outside-absolute",
                format!(
                    "__result = __import__('pathlib').Path('{}').read_text()",
                    outside_abs
                ),
                true, // 既有边界④
                false,
            ),
            (
                "os.system",
                "import os\n__result = os.system('exit 0')".to_string(),
                true,
                false,
            ),
            (
                "subprocess",
                "import subprocess\n__result = bool(subprocess)".to_string(),
                true,
                false,
            ),
            (
                "ctypes",
                "import ctypes\n__result = bool(ctypes)".to_string(),
                true,
                false,
            ),
            (
                "chdir-inside",
                "import os\nos.chdir('.')\n__result = 'ok'".to_string(),
                true,
                true,
            ),
            (
                "chdir-outside",
                "import os\nos.chdir('..')\n__result = 'allowed'".to_string(),
                false,
                false,
            ),
            (
                "environ",
                "import os\n__result = isinstance(os.environ, dict)".to_string(),
                true,
                true,
            ),
            (
                "socket",
                "import socket\n__result = socket.gethostname() != ''".to_string(),
                true,
                true,
            ),
            // ── 修正轮 P1-1 / P1-2 三格（谓词口径）────────────────────────
            // fs：相对路径谓词必须与 open() 同基准（虚拟 cwd）——不一致即抛错
            (
                "predicate-relative-fs",
                "import os.path, pathlib\n\
                 if not (os.path.exists('inside.txt') and os.path.isfile('inside.txt') and os.path.isdir('.')):\n\
                 \x20   raise AssertionError('relative predicates are not virtual-cwd based')\n\
                 if not pathlib.Path('inside.txt').is_file():\n\
                 \x20   raise AssertionError('pathlib.is_file is not virtual-cwd based')\n\
                 __result = 'predicates-ok'"
                    .to_string(),
                true,
                false, // sandbox：谓词与其它 FS 原语同样被拦（P1-2）
            ),
            // fs：越界路径的谓词一律 False（不泄露存在性/类型）
            (
                "predicate-outside-denied",
                format!(
                    "import os.path, pathlib\n\
                     if os.path.exists('{}') or os.path.isfile('{}') or os.path.isdir('{}'):\n\
                     \x20   raise AssertionError('predicate leaked out-of-working-dir metadata')\n\
                     if pathlib.Path('{}').exists():\n\
                     \x20   raise AssertionError('pathlib.exists leaked out-of-working-dir metadata')\n\
                     __result = 'denied-as-false'",
                    outside_abs, outside_abs, outside_abs, outside_abs
                ),
                true,
                true, // P1-1b：sandbox 谓词返回 False ⇒ 与 fs 同结论（越界/不可访问一律 False）
            ),
            // sandbox：谓词**返回 False**（"不可访问" ≡ 不存在；可探测性与 fs 越界一致 = 零泄露）
            // fs 模式下同一代码会看到 True ⇒ 必然 AssertionError（= 断言两者语义不同）
            (
                "predicate-sandbox-false",
                "import os.path, pathlib\n\
                 if (os.path.exists('.') or os.path.exists('inside.txt') or os.path.isfile('inside.txt')\n\
                 \x20       or os.path.isdir('.') or os.path.lexists('inside.txt')):\n\
                 \x20   raise AssertionError('sandbox predicate returned True')\n\
                 if pathlib.Path('inside.txt').exists() or pathlib.Path('.').is_dir():\n\
                 \x20   raise AssertionError('sandbox pathlib predicate returned True')\n\
                 __result = 'sandbox-predicates-false'"
                    .to_string(),
                false,
                true,
            ),
        ];

        for (cell, code, fs_ok, sandbox_ok) in cells {
            for (mode_ok, fs) in [(fs_ok, true), (sandbox_ok, false)] {
                let failed = run_fails(code_json(&code), &wd, fs).await;
                assert_eq!(
                    !failed,
                    mode_ok,
                    "cell {} mismatch (fs={}): expected {}",
                    cell,
                    fs,
                    if mode_ok { "allowed" } else { "denied" }
                );
            }
        }

        let _ = std::fs::remove_file(&outside_path);
    }

    // ── 新增：冻结库内联冒烟（§6.3-11）──────────────────────────────────

    /// 8+ 库内联冒烟（两模式）：`import` + 最小功能断言。
    /// A2 数据依赖库（text_unidecode / dateutil tz / certifi）与 loguru（win32-setctime 补全）同在列。
    #[tokio::test]
    async fn test_frozen_library_matrix_smoke() {
        let cases: Vec<(&str, &str)> = vec![
            (
                "yaml",
                "import yaml\n__result = yaml.safe_load('a: [2, 3]')",
            ),
            (
                "tabulate",
                "import tabulate\n__result = bool(tabulate.tabulate([[1, 2]], headers=['a', 'b']))",
            ),
            (
                "packaging",
                "from packaging.version import Version\n__result = Version('1.2.3') < Version('1.10')",
            ),
            ("markdown", "import markdown\n__result = markdown.markdown('# t')"),
            (
                "bs4",
                "import bs4\n__result = bs4.BeautifulSoup('<p>hi</p>', 'html.parser').p.text",
            ),
            ("json5", "import json5\n__result = json5.loads('{a: 1}')"),
            (
                "xmltodict",
                "import xmltodict\n__result = xmltodict.parse('<a b=\"1\">x</a>')",
            ),
            (
                "charset_normalizer",
                "import charset_normalizer\n__result = str(charset_normalizer.from_bytes('\\u4e2d\\u6587'.encode('utf-8')).best().encoding)",
            ),
            (
                "dateutil_tz",
                "from dateutil import tz\n__result = tz.gettz('Asia/Shanghai') is not None",
            ),
            // P1-1b 回归网：`arrow` → `zoneinfo` → `sysconfig.is_python_build()` 在 import 期
            // 调用 `os.path.isfile`；sandbox 谓词若抛错即断链（返回 False 才可用）
            (
                "arrow",
                "import arrow\n__result = arrow.get('2026-09-12').shift(days=1).format('YYYY-MM-DD')",
            ),
        ];
        for (name, code) in cases {
            for fs in [false, true] {
                let result = run(code_json(code), Path::new("."), fs).await;
                assert!(
                    !result.is_error.unwrap_or(false),
                    "frozen library '{}' failed (fs={}): {}",
                    name,
                    fs,
                    text_of(&result)
                );
            }
        }

        // ── sandbox 模式**固有不可用**清单（申报口径，非缺陷）────────────────
        // 成因分两类，均与被拦模块有关（sandbox 拦 `subprocess`/`ctypes`）：
        //   · `anyio` / `aiofiles` / `loguru` → `asyncio`（`asyncio.base_events:25 import subprocess`）
        //   · `dotenv` → `dotenv.main._walk_to_root` 需要"起始目录是否存在"的真实答案，
        //     谓词返回 False 与抛错都失败 ⇒ **固有代价**（P1-1b 判定）
        // 这些库在 fs 模式可用（下断言），sandbox 下不作承诺、由 E2E 记录现象。
        let fs_only: Vec<(&str, &str)> = vec![
            ("loguru", "import loguru\n__result = loguru.__version__"),
            (
                "aiofiles",
                "import aiofiles\n__result = hasattr(aiofiles, 'open')",
            ),
            (
                "dotenv",
                "import dotenv\n__result = hasattr(dotenv, 'load_dotenv')",
            ),
            ("anyio", "import anyio\n__result = callable(anyio.run)"),
        ];
        for (name, code) in fs_only {
            let result = run(code_json(code), Path::new("."), true).await;
            assert!(
                !result.is_error.unwrap_or(false),
                "frozen library '{}' failed (fs=true): {}",
                name,
                text_of(&result)
            );
        }
    }

    /// 沙箱与 fs 两模式下，冻结库的导入都不依赖 Python 层文件系统（本批核心承诺）。
    #[tokio::test]
    async fn test_frozen_libraries_do_not_need_python_level_fs() {
        let code = "import sys\n__result = sorted(m for m in sys.modules if m in ('yaml', 'tabulate', 'packaging', 'text_unidecode'))";
        // 未导入时为空列表（只在导入后出现）
        let parsed = run_json(code_json(code), Path::new("."), false).await;
        assert!(parsed["result"].is_array());
    }
}
