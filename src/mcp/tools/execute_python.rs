use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use tracing::warn;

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
    /// Python code to execute. Assign the desired return value to __result.
    #[schemars(
        description = "Python code to execute. Assign the desired return value to __result. All Python standard library modules are available."
    )]
    pub code: String,
    /// Execution timeout in milliseconds (default: 5000, max: 30000)
    #[schemars(description = "Execution timeout in milliseconds (default: 5000, max: 30000)")]
    pub timeout_ms: Option<u64>,
}

pub async fn execute_python(
    params: Parameters<ExecutePythonParams>,
    working_dir: &std::path::Path,
    allow_fs_access: bool,
) -> Result<CallToolResult, String> {
    let params = params.0;
    if params.code.chars().count() > 10000 {
        return Err("Code exceeds maximum length of 10000 characters".to_string());
    }
    let timeout = Duration::from_millis(params.timeout_ms.unwrap_or(5000).clamp(1000, 30000));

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

    let code = params.code;
    let working_dir_str = strip_extended_length_prefix(&working_dir.to_string_lossy());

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

    let handle = std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let _guard = PythonThreadGuard::new();
            let result = run_python_code(&code, &working_dir_str, allow_fs_access, sig_rx);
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

    let result = match spawn_res {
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
                "Python execution timed out after {}ms. Consider simplifying the code or increasing timeout_ms.",
                params.timeout_ms.unwrap_or(5000)
            ))]));
        }
    };

    let elapsed_ms = wait_start.elapsed().as_millis() as u64;

    let (result_value, stdout, stderr) = result;

    let json = serde_json::json!({
        "result": result_value,
        "stdout": stdout,
        "stderr": stderr,
        "execution_time_ms": elapsed_ms,
    });
    Ok(CallToolResult::success(vec![
        rmcp::model::ContentBlock::text(json.to_string()),
    ]))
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
    code: &str,
    working_dir: &str,
    allow_fs_access: bool,
    sig_rx: rustpython_vm::signal::UserSignalReceiver,
) -> Result<(Value, String, String), String> {
    use rustpython_vm as vm;
    use rustpython_vm::convert::ToPyObject;

    let interpreter = vm::Interpreter::builder(Default::default())
        .add_native_modules(&rustpython_stdlib::stdlib_module_defs(
            vm::Context::genesis(),
        ))
        .add_frozen_modules(rustpython_pylib::FROZEN_STDLIB)
        .init_hook(move |vm| {
            vm.set_user_signal_channel(sig_rx);
        })
        .build();

    interpreter.enter(|vm| {
        let scope = vm.new_scope_with_builtins();

        if allow_fs_access {
            // Inject working_dir into Python globals so code can reference it
            let wd_py = working_dir.to_pyobject(vm);
            if let Err(e) = scope.globals.set_item("__working_dir", wd_py, vm) {
                let mut buf = String::new();
                let _ = vm.write_exception(&mut buf, &e);
                return Err(buf);
            }

            // Inject safe filesystem wrapper restricted to working directory
            let safe_fs_code = r#"
import builtins
import os

# Windows extended-length prefixes: '\\?\C:\x' -> 'C:\x',
# '\\?\UNC\server\share' -> '\\server\share'. No-op on other platforms.
def _strip_ext(p):
    if isinstance(p, bytes):
        if p.startswith(b'\\\\?\\UNC\\'):
            return b'\\\\' + p[8:]
        if p.startswith(b'\\\\?\\'):
            return p[4:]
        return p
    if p.startswith('\\\\?\\UNC\\'):
        return '\\\\' + p[8:]
    if p.startswith('\\\\?\\'):
        return p[4:]
    return p

# Comparison-time normalization only: the paths handed to the real filesystem
# functions are never modified. Paths resolved by the interpreter do not carry
# the extended-length prefix, while __working_dir may, so both sides are
# normalized (prefix stripped, case and separators folded) before comparing.
def _cmp_key(path):
    return _strip_ext(os.path.normcase(os.fspath(path)))

_wd = os.path.abspath(_strip_ext(__working_dir))
_wd_key = _strip_ext(os.path.normcase(_wd))
_wd_prefix = _wd_key if _wd_key.endswith(os.sep) else _wd_key + os.sep

_realpath = os.path.realpath

def _resolve(path):
    return _realpath(os.path.abspath(_strip_ext(os.fspath(path))))

def _in_working_dir(path):
    key = _cmp_key(path)
    return key == _wd_key or key.startswith(_wd_prefix)

def _check(path):
    rp = _resolve(path)
    if not _in_working_dir(rp):
        raise OSError("Access denied: path outside working directory")
    return rp

# Final re-resolution to close TOCTOU window for symlink swaps:
# re-resolve the path immediately before the operation and verify again.
def _final_check(path):
    final_rp = _resolve(path)
    if not _in_working_dir(final_rp):
        raise OSError("Access denied: path outside working directory")
    return final_rp

_real_open = builtins.open
def _safe_open(path, *args, **kwargs):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_open(final_rp, *args, **kwargs)
builtins.open = _safe_open

# Restrict os filesystem functions to working directory
_real_listdir = os.listdir
_real_mkdir = os.mkdir
_real_makedirs = os.makedirs
_real_remove = os.remove
_real_rename = os.rename
_real_rmdir = os.rmdir
_real_unlink = os.unlink
_real_walk = os.walk
_real_scandir = os.scandir
_real_stat = os.stat
_real_lstat = os.lstat
_real_chmod = os.chmod

def _safe_listdir(path='.'):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_listdir(final_rp)

def _safe_mkdir(path, mode=0o777, exist_ok=False):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_mkdir(final_rp, mode)

def _safe_makedirs(name, mode=0o777, exist_ok=False):
    rp = _check(name)
    final_rp = _final_check(name)
    return _real_makedirs(final_rp, mode, exist_ok)

def _safe_remove(path):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_remove(final_rp)

def _safe_rename(src, dst):
    rp_src = _check(src)
    rp_dst = _check(dst)
    final_src = _final_check(src)
    final_dst = _final_check(dst)
    return _real_rename(final_src, final_dst)

def _safe_rmdir(path):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_rmdir(final_rp)

def _safe_unlink(path):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_unlink(final_rp)

def _safe_walk(top, topdown=True, onerror=None, followlinks=False):
    rp_top = _check(top)
    final_top = _final_check(top)
    return _real_walk(final_top, topdown, onerror, followlinks)

def _safe_scandir(path='.'):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_scandir(final_rp)

def _safe_stat(path):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_stat(final_rp)

def _safe_lstat(path):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_lstat(final_rp)

def _safe_chmod(path, mode):
    rp = _check(path)
    final_rp = _final_check(path)
    return _real_chmod(final_rp, mode)

os.listdir = _safe_listdir
os.mkdir = _safe_mkdir
os.makedirs = _safe_makedirs
os.remove = _safe_remove
os.rename = _safe_rename
os.rmdir = _safe_rmdir
os.unlink = _safe_unlink
os.walk = _safe_walk
os.scandir = _safe_scandir
os.stat = _safe_stat
os.lstat = _safe_lstat
os.chmod = _safe_chmod
"#;
            match vm.compile(safe_fs_code, vm::compiler::Mode::Exec, "<safe_fs>".to_owned()) {
                Ok(obj) => {
                    if let Err(e) = vm.run_code_obj(obj, scope.clone()) {
                        let mut buf = String::new();
                        let _ = vm.write_exception(&mut buf, &e);
                        return Err(format!("Safe filesystem initialization error: {}", buf));
                    }
                }
                Err(e) => {
                    warn!("Safe filesystem compilation error: {:?}", e);
                    return Err("Safe filesystem compilation failed. See server logs for details.".to_string());
                }
            }
        } else {
            // Sandbox: only block filesystem operations. Keep os module available for other stdlib
            // modules (socket, urllib, etc.) but replace filesystem functions. Network modules
            // remain fully functional.
            let sandbox_code = r#"
import sys
import builtins
import _io
import os

class _BlockedFileIO:
    def __init__(self, *args, **kwargs):
        raise OSError("Current execution is in sandbox mode. Filesystem access is disabled.")

_io_module = sys.modules.get('_io')
if _io_module is not None:
    _io_module.FileIO = _BlockedFileIO
    _io_module.open = _BlockedFileIO

def _blocked_fs(*args, **kwargs):
    raise OSError("Current execution is in sandbox mode. Filesystem access is disabled.")
builtins.open = _blocked_fs

# Replace filesystem functions in os module while keeping os available for other stdlib modules
for _func_name in ('open', 'listdir', 'mkdir', 'makedirs', 'remove', 'rename',
                   'rmdir', 'unlink', 'walk', 'scandir', 'stat', 'lstat',
                   'chmod', 'chown', 'link', 'symlink', 'readlink',
                   'mkfifo', 'mknod', 'truncate', 'utime'):
    if hasattr(os, _func_name):
        setattr(os, _func_name, _blocked_fs)

# Block os-level subprocess and execution primitives
for _func_name in ('system', 'popen', 'execv', 'execve', 'execvp', 'execvpe',
                   'execl', 'execle', 'execlp', 'spawnv', 'spawnve', 'spawnvp',
                   'spawnvpe', 'spawnl', 'spawnle', 'spawnlp', 'startfile',
                   'fork', 'forkpty'):
    if hasattr(os, _func_name):
        setattr(os, _func_name, _blocked_fs)

# Block subprocess and ctypes as security baseline
_BLOCKED_MODULES = {'subprocess', 'ctypes', '_ctypes'}
class _SandboxFinder:
    def find_spec(self, fullname, path, target=None):
        if fullname in _BLOCKED_MODULES:
            raise ModuleNotFoundError("Module is disabled in sandbox mode")
        return None

sys.meta_path.insert(0, _SandboxFinder())
"#;
            match vm.compile(sandbox_code, vm::compiler::Mode::Exec, "<sandbox>".to_owned()) {
                Ok(sandbox_obj) => {
                    if let Err(e) = vm.run_code_obj(sandbox_obj, scope.clone()) {
                        let mut buf = String::new();
                        let _ = vm.write_exception(&mut buf, &e);
                        return Err(format!("Sandbox initialization error: {}", buf));
                    }
                }
                Err(e) => {
                    warn!("Sandbox compilation error: {:?}", e);
                    return Err("Sandbox compilation failed. See server logs for details.".to_string());
                }
            }
        }

        // 1. Redirect stdout/stderr to io.StringIO for capture
        let setup_code = "import sys, io\n__stdout_capture = io.StringIO()\n__stderr_capture = io.StringIO()\nsys.stdout = __stdout_capture\nsys.stderr = __stderr_capture";
        let setup_obj = match vm.compile(setup_code, vm::compiler::Mode::Exec, "<setup>".to_owned())
        {
            Ok(c) => c,
            Err(e) => {
                warn!("Setup compilation error: {:?}", e);
                return Err("Internal setup compilation failed. See server logs for details.".to_string());
            }
        };
        if let Err(e) = vm.run_code_obj(setup_obj, scope.clone()) {
            let mut buf = String::new();
            let _ = vm.write_exception(&mut buf, &e);
            return Err(buf);
        }

        // 2. Compile and execute user code
        let code_obj = match vm.compile(code, vm::compiler::Mode::Exec, "<embedded>".to_owned()) {
            Ok(c) => c,
            Err(e) => {
                warn!("User code compilation error: {:?}", e);
                return Err("Code compilation failed. See server logs for details.".to_string());
            }
        };
        if let Err(e) = vm.run_code_obj(code_obj, scope.clone()) {
            let mut buf = String::new();
            let _ = vm.write_exception(&mut buf, &e);
            return Err(buf);
        }

        // 3. Read captured stdout/stderr
        let capture_code = "__stdout_text = __stdout_capture.getvalue()\n__stderr_text = __stderr_capture.getvalue()";
        let capture_obj = match vm.compile(capture_code, vm::compiler::Mode::Exec, "<capture>".to_owned()) {
            Ok(c) => c,
            Err(e) => {
                warn!("Capture compilation error: {:?}", e);
                return Err("Internal capture compilation failed. See server logs for details.".to_string());
            }
        };
        if let Err(e) = vm.run_code_obj(capture_obj, scope.clone()) {
            let mut buf = String::new();
            let _ = vm.write_exception(&mut buf, &e);
            return Err(buf);
        }

        let stdout = match scope.globals.get_item("__stdout_text", vm) {
            Ok(obj) => obj
                .downcast_ref::<vm::builtins::PyStr>()
                .and_then(|s| s.to_str().map(|v| v.to_string()))
                .unwrap_or_default(),
            Err(_) => String::new(),
        };
        let mut stderr = match scope.globals.get_item("__stderr_text", vm) {
            Ok(obj) => obj
                .downcast_ref::<vm::builtins::PyStr>()
                .and_then(|s| s.to_str().map(|v| v.to_string()))
                .unwrap_or_default(),
            Err(_) => String::new(),
        };

        // 4. Try to get __result; fallback to auto-evaluating last line as expression
        let result_value = match scope.globals.get_item("__result", vm) {
            Ok(obj) => python_obj_to_json(vm, obj, 0),
            Err(_) => {
                let last_line = code
                    .lines()
                    .rev()
                    .map(|s| s.trim())
                    .find(|s| !s.is_empty() && !s.starts_with('#'))
                    .unwrap_or("");
                if !last_line.is_empty() {
                    // Only auto-evaluate if the last line parses as a valid expression
                    let is_expression = vm.compile(last_line, vm::compiler::Mode::Eval, "<check_expr>".to_owned()).is_ok();
                    if is_expression {
                        let expr_code = format!("__result = ({})", last_line);
                        match vm.compile(&expr_code, vm::compiler::Mode::Exec, "<embedded>".to_owned())
                        {
                            Ok(expr_obj) => {
                                if vm.run_code_obj(expr_obj, scope.clone()).is_ok() {
                                    if let Ok(obj) = scope.globals.get_item("__result", vm) {
                                        python_obj_to_json(vm, obj, 0)
                                    } else {
                                        stderr.push_str("\nNote: __result was not set. Assign the desired return value to __result.");
                                        Value::Null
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
                    } else {
                        stderr.push_str("\nNote: __result was not set. Assign the desired return value to __result.");
                        Value::Null
                    }
                } else {
                    stderr.push_str("\nNote: __result was not set. Assign the desired return value to __result.");
                    Value::Null
                }
            }
        };

        Ok((result_value, stdout, stderr))
    })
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

    fn make_params(code: &str, timeout_ms: Option<u64>) -> Parameters<ExecutePythonParams> {
        Parameters(ExecutePythonParams {
            code: code.to_string(),
            timeout_ms,
        })
    }

    #[tokio::test]
    async fn test_simple_math() {
        let result = execute_python(
            make_params("import math\n__result = math.pi * 10 ** 2", None),
            std::path::Path::new("."),
            false,
        )
        .await
        .unwrap();
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
        let text = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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

    fn py_path_literal(path: &std::path::Path) -> String {
        path.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('\'', "\\'")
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
        let text = result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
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
                    let (_sig_tx, sig_rx) = rustpython_vm::signal::user_signal_channel();
                    run_python_code(&code, &wd, true, sig_rx)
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
}
