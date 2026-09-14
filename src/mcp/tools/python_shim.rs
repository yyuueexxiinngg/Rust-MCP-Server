//! Python 引导 shim 源码（方案 §3.4 C1~C9）。
//!
//! 全部为内联字符串：不依赖冻结库，顺序上先于用户代码执行，与冻结 stdlib/第三方库无关。
//! 执行顺序（方案 §四批 2-4）：捕获 → 运行期（cwd/environ）→ fs/sandbox → 兼容 shim → 用户代码。
//!
//! 实现纪律（P2-6）：shim 内**不得**使用被沙箱/fs 包装拦截的 API 做探测
//! （禁 `os.stat`/`os.listdir`/`open`；只用 `sys.modules`/纯字符串/内存判断）。

/// (a) 捕获安装——**必须最先执行**（后续 shim 的输出与 `input()` 都走捕获流）。
pub const CAPTURE_SHIM: &str = r##"
import io as _mcp_io
import sys as _mcp_sys

__stdout_capture__ = _mcp_io.StringIO()
__stderr_capture__ = _mcp_io.StringIO()
_mcp_sys.stdout = __stdout_capture__
_mcp_sys.stderr = __stderr_capture__
# stdin：未给参数时为空 StringIO —— input() 抛 EOFError，与真实 CLI 无输入一致，
# 同时消除"挂服务器 stdin 阻塞"的隐患（D9）。
_mcp_sys.stdin = _mcp_io.StringIO(__mcp_stdin_text__)
"##;

/// (b) 运行期语义：C4 虚拟 cwd + C3 environ overlay（两种模式共用）。
///
/// - `os.chdir` 只改解释器内虚拟 cwd，**不动进程 cwd**（并发默认 10，进程级 chdir 会互相踩）；
///   越界（出 `working_dir`）→ `OSError`。
/// - `os.getcwd`/`getcwdb` 返回虚拟 cwd；相对路径由 `_mcp_abs` 按虚拟 cwd 解析。
/// - `os.environ` 替换为纯 dict overlay（初始 = 进程环境快照 + `env` 参数）；
///   `putenv`/`unsetenv` 只改 overlay，**不写进程环境**（D7；子进程仍继承真实进程环境）。
/// - overlay 必须是 `obj[name]`（`get_item`）兼容对象且须在首次 ssl 证书加载前安装
///   （R-8：`ssl.rs:1331-1345` 读 Python `os.environ`）。
pub const RUNTIME_SHIM: &str = r##"
import os

def _mcp_strip_ext(p):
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

def _mcp_cmp_key(p):
    return _mcp_strip_ext(os.path.normcase(os.fspath(p)))

# Comparison-time normalization only: the paths handed to the real filesystem
# functions are never modified. __working_dir may carry the extended-length
# prefix while interpreter-resolved paths do not, so both sides are folded.
_wd = _mcp_strip_ext(__mcp_working_dir__)
_wd_key = _mcp_strip_ext(os.path.normcase(_wd))
_wd_prefix = _wd_key if _wd_key.endswith(os.sep) else _wd_key + os.sep

_mcp_vcwd = [_wd]

def _mcp_in_wd(p):
    key = _mcp_cmp_key(p)
    return key == _wd_key or key.startswith(_wd_prefix)

def _mcp_abs(p):
    # 相对路径按虚拟 cwd 解析（不调用 os.getcwd，避免依赖被 patch 后的行为）
    s = _mcp_strip_ext(os.fspath(p))
    if not os.path.isabs(s):
        s = os.path.join(_mcp_vcwd[0], s)
    return os.path.normpath(s)

# ── E-SYS-01: 解释器自有资产（只读豁免）───────────────────────────────
# Rust 侧把内嵌 CA 包物化到系统临时目录（进程私有目录），其路径经
# `__mcp_asset_paths__` 传入。该文件不属于用户工作目录，但也不是用户数据：
# 它是解释器/服务器自有的只读资产。若不豁免，requests/urllib3 的
# `os.path.exists(certifi.where())` 会被 fs 谓词判 False 并抛
# `OSError: Could not find a suitable TLS CA certificate bundle, invalid path`
# （实机缺陷 E-SYS-01）。豁免范围严格限定：**精确路径 + 只读操作**——写类原语
# 仍走原边界（工作目录），也不新增任何目录级豁免。
_mcp_asset_keys = set()
for _mcp_asset in __mcp_asset_paths__:
    try:
        _mcp_asset_keys.add(_mcp_cmp_key(_mcp_asset))
    except (OSError, ValueError, TypeError):
        continue

def _mcp_is_asset(p):
    try:
        return _mcp_cmp_key(os.fspath(p)) in _mcp_asset_keys
    except (OSError, ValueError, TypeError):
        return False

def _mcp_open_is_read_only(args, kwargs):
    # `mode` 可能以位置或关键字给出；缺省 open 模式为只读 'r'。
    mode = kwargs.get('mode')
    if mode is None:
        mode = args[0] if args else 'r'
    if isinstance(mode, bytes):
        mode = mode.decode('ascii', 'ignore')
    if not isinstance(mode, str):
        return False
    if 'r' not in mode:
        return False
    return not any(flag in mode for flag in ('w', 'a', 'x', '+'))

def _mcp_getcwd():
    return _mcp_vcwd[0]

def _mcp_getcwdb():
    return _mcp_vcwd[0].encode('utf-8', 'surrogateescape')

def _mcp_chdir(path):
    if isinstance(path, bytes):
        path = path.decode('utf-8', 'surrogateescape')
    target = _mcp_abs(path)
    if not _mcp_in_wd(target):
        raise OSError("Access denied: chdir outside working directory")
    _mcp_vcwd[0] = target

os.getcwd = _mcp_getcwd
os.chdir = _mcp_chdir
if hasattr(os, 'getcwdb'):
    os.getcwdb = _mcp_getcwdb

# C3: environ overlay（不改进程环境；子进程不继承 overlay）
# Windows 语义（P2-①）：查询键大小写不敏感（对照 VM 原生 `_Environ` 的 `key.upper()`），
# 故 overlay 用 dict 子类统一把 str 键归一为大写；仍是 `obj[name]`（get_item）兼容对象（R-8）。
if os.name == 'nt':
    class _MCPEnviron(dict):
        @staticmethod
        def _mcp_key(key):
            return key.upper() if isinstance(key, str) else key

        def __getitem__(self, key):
            return dict.__getitem__(self, self._mcp_key(key))

        def __setitem__(self, key, value):
            dict.__setitem__(self, self._mcp_key(key), value)

        def __delitem__(self, key):
            dict.__delitem__(self, self._mcp_key(key))

        def __contains__(self, key):
            return dict.__contains__(self, self._mcp_key(key))

        def get(self, key, default=None):
            return dict.get(self, self._mcp_key(key), default)

        def pop(self, key, *default):
            return dict.pop(self, self._mcp_key(key), *default)

        def setdefault(self, key, default=None):
            return dict.setdefault(self, self._mcp_key(key), default)

        def update(self, *args, **kwargs):
            # P2-1b：dict.update 在 C 层直接写底层 dict，会绕过本子类的 __setitem__
            # ⇒ 键以原始大小写落库、经映射接口不可达。这里显式走 self[key] = value。
            for other in args:
                items = other.items() if hasattr(other, 'items') else other
                for key, value in items:
                    self[key] = value
            for key, value in kwargs.items():
                self[key] = value

        def __ior__(self, other):
            self.update(other)
            return self
else:
    _MCPEnviron = dict

_mcp_overlay = _MCPEnviron()
for _mcp_env_key, _mcp_env_value in list(os.environ.items()) + list(__mcp_env__.items()):
    # 显式循环（dict.update 会绕过子类的 __setitem__，大小写归一会失效）
    _mcp_overlay[_mcp_env_key] = _mcp_env_value
del _mcp_env_key, _mcp_env_value

def _mcp_putenv(key, value):
    if isinstance(key, bytes):
        key = key.decode('utf-8', 'surrogateescape')
    if isinstance(value, bytes):
        value = value.decode('utf-8', 'surrogateescape')
    _mcp_overlay[str(key)] = str(value)

def _mcp_unsetenv(key):
    if isinstance(key, bytes):
        key = key.decode('utf-8', 'surrogateescape')
    _mcp_overlay.pop(str(key), None)

os.environ = _mcp_overlay
os.putenv = _mcp_putenv
os.unsetenv = _mcp_unsetenv
"##;

/// (b1) fs 模式：safe-fs 包装（限定 `working_dir`；保留 TOCTOU 双重校验）。
pub const FS_SHIM: &str = r##"
import builtins
import os

_realpath = os.path.realpath
_real_open = builtins.open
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

def _resolve(path):
    return _realpath(_mcp_abs(path))

def _check(path):
    rp = _resolve(path)
    if not _mcp_in_wd(rp):
        raise OSError("Access denied: path outside working directory")
    return rp

# Final re-resolution to close the TOCTOU window for symlink swaps:
# re-resolve the path immediately before the operation and verify again.
def _final_check(path):
    final_rp = _resolve(path)
    if not _mcp_in_wd(final_rp):
        raise OSError("Access denied: path outside working directory")
    return final_rp

# E-SYS-01：解释器自有资产（物化 CA 包）的**只读**豁免。写类操作不豁免。
def _asset_read_check(path, *args, **kwargs):
    if not _mcp_is_asset(path):
        return None
    if not _mcp_open_is_read_only(args, kwargs):
        raise OSError("Access denied: path outside working directory")
    return _realpath(_mcp_abs(path))

def _safe_open(path, *args, **kwargs):
    asset = _asset_read_check(path, *args, **kwargs)
    if asset is not None:
        return _real_open(asset, *args, **kwargs)
    _check(path)
    final_rp = _final_check(path)
    return _real_open(final_rp, *args, **kwargs)

def _safe_listdir(path='.'):
    _check(path)
    final_rp = _final_check(path)
    return _real_listdir(final_rp)

def _safe_mkdir(path, mode=0o777, exist_ok=False):
    _check(path)
    final_rp = _final_check(path)
    return _real_mkdir(final_rp, mode)

def _safe_makedirs(name, mode=0o777, exist_ok=False):
    _check(name)
    final_rp = _final_check(name)
    return _real_makedirs(final_rp, mode, exist_ok)

def _safe_remove(path):
    _check(path)
    final_rp = _final_check(path)
    return _real_remove(final_rp)

def _safe_rename(src, dst):
    _check(src)
    _check(dst)
    final_src = _final_check(src)
    final_dst = _final_check(dst)
    return _real_rename(final_src, final_dst)

def _safe_rmdir(path):
    _check(path)
    final_rp = _final_check(path)
    return _real_rmdir(final_rp)

def _safe_unlink(path):
    _check(path)
    final_rp = _final_check(path)
    return _real_unlink(final_rp)

def _safe_walk(top, topdown=True, onerror=None, followlinks=False):
    _check(top)
    final_top = _final_check(top)
    return _real_walk(final_top, topdown, onerror, followlinks)

def _safe_scandir(path='.'):
    _check(path)
    final_rp = _final_check(path)
    return _real_scandir(final_rp)

def _safe_stat(path, follow_symlinks=True):
    # P3-b：显式支持 follow_symlinks（预存在的 TypeError 面：`pathlib.Path.stat()` /
    # `os.stat(p, follow_symlinks=False)` 在 0.5.0 基线下同样报 TypeError）
    if _mcp_is_asset(path):
        # E-SYS-01：只读元数据面同样豁免（只读，不放开写类原语）。
        target = _realpath(_mcp_abs(path))
        if follow_symlinks:
            return _real_stat(target)
        return _real_lstat(target)
    _check(path)
    final_rp = _final_check(path)
    if follow_symlinks:
        return _real_stat(final_rp)
    return _real_lstat(final_rp)

def _safe_lstat(path):
    if _mcp_is_asset(path):
        return _real_lstat(_realpath(_mcp_abs(path)))
    _check(path)
    final_rp = _final_check(path)
    return _real_lstat(final_rp)

def _safe_chmod(path, mode):
    _check(path)
    final_rp = _final_check(path)
    return _real_chmod(final_rp, mode)

builtins.open = _safe_open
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

# ── P1-1: 原生谓词统一走虚拟 cwd（闭合"open 能开、exists 说没有"的语义分裂）────
# Windows 上 `os.path.{exists,isfile,isdir,lexists,islink}` 由 VM 原生 nt 模块实现
# （`from nt import _path_exists as exists` …），既不经过 Python 层覆写、也不经过
# `os.stat` 包装；`pathlib.Path.{exists,is_dir,is_file}` 默认路径直接调这组谓词。
# 语义：按虚拟 cwd 解析 + working_dir 边界；越界/解析失败一律 False（对齐 CPython：
# `os.path.exists` 对任何失败都返回 False，不泄露信息）。
import stat as _mcp_stat

def _mcp_pred_target(path):
    try:
        target = _realpath(_mcp_abs(path))
    except (OSError, ValueError, TypeError):
        return None
    if not _mcp_in_wd(target):
        # E-SYS-01：解释器自有资产（物化 CA 包）是只读存在性/类型询问的豁免项——
        # 它是服务器自有文件，不构成对用户文件系统的探测面。
        if _mcp_is_asset(path):
            return target
        return None
    return target

def _mcp_exists(path):
    target = _mcp_pred_target(path)
    if target is None:
        return False
    try:
        _real_stat(target)
        return True
    except (OSError, ValueError):
        return False

def _mcp_isfile(path):
    target = _mcp_pred_target(path)
    if target is None:
        return False
    try:
        return _mcp_stat.S_ISREG(_real_stat(target).st_mode)
    except (OSError, ValueError):
        return False

def _mcp_isdir(path):
    target = _mcp_pred_target(path)
    if target is None:
        return False
    try:
        return _mcp_stat.S_ISDIR(_real_stat(target).st_mode)
    except (OSError, ValueError):
        return False

def _mcp_lexists(path):
    # 不跟随符号链接：只做词法与边界判定 + lstat。
    # P3-a：中间目录可能是符号链接/junction ⇒ 还需 realpath **父目录** 并要求其落在
    # working_dir 内，否则"词法判界 + lstat"仍可对 wd 外路径做真实存在性 oracle。
    if _mcp_is_asset(path):
        # E-SYS-01：资产豁免（服务器自有只读文件，见 RUNTIME_SHIM 注释）。
        try:
            _real_lstat(_realpath(_mcp_abs(path)))
            return True
        except (OSError, ValueError):
            return False
    try:
        target = _mcp_abs(path)
    except (OSError, ValueError, TypeError):
        return False
    if not _mcp_in_wd(target):
        return False
    if _mcp_cmp_key(target) != _wd_key:
        try:
            parent = _realpath(os.path.dirname(target))
        except (OSError, ValueError, TypeError):
            return False
        if not _mcp_in_wd(parent):
            return False
    try:
        _real_lstat(target)
        return True
    except (OSError, ValueError):
        return False

def _mcp_islink(path):
    if _mcp_is_asset(path):
        try:
            return _mcp_stat.S_ISLNK(_real_lstat(_realpath(_mcp_abs(path))).st_mode)
        except (OSError, ValueError):
            return False
    try:
        target = _mcp_abs(path)
    except (OSError, ValueError, TypeError):
        return False
    if not _mcp_in_wd(target):
        return False
    if _mcp_cmp_key(target) != _wd_key:
        try:
            parent = _realpath(os.path.dirname(target))
        except (OSError, ValueError, TypeError):
            return False
        if not _mcp_in_wd(parent):
            return False
    try:
        return _mcp_stat.S_ISLNK(_real_lstat(target).st_mode)
    except (OSError, ValueError):
        return False

os.path.exists = _mcp_exists
os.path.isfile = _mcp_isfile
os.path.isdir = _mcp_isdir
os.path.lexists = _mcp_lexists
os.path.islink = _mcp_islink

try:
    import pathlib as _mcp_pathlib

    def _mcp_path_exists(self, *, follow_symlinks=True):
        return os.path.exists(self) if follow_symlinks else os.path.lexists(self)

    def _mcp_path_is_dir(self, *, follow_symlinks=True):
        if follow_symlinks:
            return os.path.isdir(self)
        try:
            return _mcp_stat.S_ISDIR(self.stat(follow_symlinks=False).st_mode)
        except (OSError, ValueError):
            return False

    def _mcp_path_is_file(self, *, follow_symlinks=True):
        if follow_symlinks:
            return os.path.isfile(self)
        try:
            return _mcp_stat.S_ISREG(self.stat(follow_symlinks=False).st_mode)
        except (OSError, ValueError):
            return False

    _mcp_pathlib.Path.exists = _mcp_path_exists
    _mcp_pathlib.Path.is_dir = _mcp_path_is_dir
    _mcp_pathlib.Path.is_file = _mcp_path_is_file
except Exception:
    pass
"##;

/// (b2) sandbox 模式：Python 层文件系统全拦 + `subprocess`/`ctypes` 由 meta_path 拦截。
///
/// `os` 模块本身保留（socket/urllib 等依赖它）；虚拟 cwd 与 environ overlay 由
/// `RUNTIME_SHIM` 先行安装，本段不覆盖 `chdir`/`getcwd`/`environ`。
pub const SANDBOX_SHIM: &str = r##"
import sys
import builtins
import _io
import os

class _BlockedFileIO:
    def __init__(self, *args, **kwargs):
        raise OSError("Current execution is in sandbox mode. Filesystem access is disabled.")

# E-SYS-01：解释器自有资产（物化 CA 包）的**只读**豁免 —— 先捕获真实入口点，
# 再整体替换；非资产路径与写模式仍走 `_blocked_fs`，沙箱边界不变。
_real_open = builtins.open
_real_stat = os.stat
_real_lstat = os.lstat

_io_module = sys.modules.get('_io')
if _io_module is not None:
    _io_module.FileIO = _BlockedFileIO
    _io_module.open = _BlockedFileIO

# 捕获安装最先执行（方案 §3.1 流水线 4a）⇒ `io` 模块可能已导入并缓存了真实 `open`
# （io.py 的 `from _io import open`）。显式覆写 `io.open` 才能维持基线拦截面：
# pathlib 走 `io.open`，不补这一刀就会从 sandbox 漏出去。
_io_py_module = sys.modules.get('io')
if _io_py_module is not None:
    _io_py_module.open = _BlockedFileIO

def _blocked_fs(*args, **kwargs):
    raise OSError("Current execution is in sandbox mode. Filesystem access is disabled.")

def _sandbox_open(path, *args, **kwargs):
    if _mcp_is_asset(path) and _mcp_open_is_read_only(args, kwargs):
        return _real_open(path, *args, **kwargs)
    return _blocked_fs(path, *args, **kwargs)

def _sandbox_stat(path, *args, **kwargs):
    if _mcp_is_asset(path):
        return _real_stat(path, *args, **kwargs)
    return _blocked_fs(path, *args, **kwargs)

def _sandbox_lstat(path, *args, **kwargs):
    if _mcp_is_asset(path):
        return _real_lstat(path, *args, **kwargs)
    return _blocked_fs(path, *args, **kwargs)

builtins.open = _sandbox_open

# ── P1-1b: sandbox 谓词**返回 False**（而非抛错）────────────────────────
# 语义 = "路径不可访问" ≡ 不存在：零信息泄露（外部/内部一律 False，无法作存在性 oracle），
# 且贴合 CPython `os.path.exists` 对 FS 错误返回 False 的真实语义。返回 False 而非抛错是
# 必须的库面兼容性：`arrow` → `zoneinfo` → `sysconfig.is_python_build()` 在 import 期
# 调用 `os.path.isfile`，抛错会打断 import（实测；返回 False 即可恢复）。
# 注意与其它 FS 原语的分工：**读写类原语仍抛 OSError**（`open`/`os.stat`/…），只有
# "存在性/类型询问"这类谓词返回 False。
def _sandbox_predicate_false(*args, **kwargs):
    return False

# E-SYS-01：解释器自有资产（物化 CA 包）的存在性/类型询问在 sandbox 模式同样放行——
# 它是服务器自有只读文件，不构成用户文件系统探测面；非资产路径仍然全拦。
# 判定走精确路径比较（`_mcp_is_asset` 为纯字符串比较，不需要 realpath/stat），
# 故这里不依赖任何被沙箱替换掉的元数据原语。
def _sandbox_exists(path):
    if not _mcp_is_asset(path):
        return False
    try:
        _real_stat(_mcp_abs(path))
        return True
    except (OSError, ValueError):
        return False

def _sandbox_isfile(path):
    if not _mcp_is_asset(path):
        return False
    try:
        import stat as _mcp_sandbox_stat

        return _mcp_sandbox_stat.S_ISREG(_real_stat(_mcp_abs(path)).st_mode)
    except (OSError, ValueError):
        return False

for _pred_name in ('exists', 'isfile', 'isdir', 'lexists', 'islink', 'isjunction'):
    if hasattr(os.path, _pred_name):
        if _pred_name == 'exists':
            setattr(os.path, _pred_name, _sandbox_exists)
        elif _pred_name == 'isfile':
            setattr(os.path, _pred_name, _sandbox_isfile)
        else:
            setattr(os.path, _pred_name, _sandbox_predicate_false)

try:
    import pathlib as _mcp_pathlib_sandbox

    _mcp_pathlib_sandbox.Path.exists = lambda self, **kwargs: os.path.exists(self)
    _mcp_pathlib_sandbox.Path.is_file = lambda self, **kwargs: os.path.isfile(self)
    _mcp_pathlib_sandbox.Path.is_dir = _sandbox_predicate_false
except Exception:
    pass

# Replace filesystem functions in os module while keeping os available for other stdlib modules
for _func_name in ('open', 'listdir', 'mkdir', 'makedirs', 'remove', 'rename',
                   'rmdir', 'unlink', 'walk', 'scandir', 'stat', 'lstat',
                   'chmod', 'chown', 'link', 'symlink', 'readlink',
                   'mkfifo', 'mknod', 'truncate', 'utime'):
    if hasattr(os, _func_name):
        if _func_name == 'stat':
            setattr(os, _func_name, _sandbox_stat)
        elif _func_name == 'lstat':
            setattr(os, _func_name, _sandbox_lstat)
        else:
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
"##;

/// (c) 兼容 shim 套件：C1（ElementTree）+ C7（内嵌数据适配）+ C9（certifi 重定向）。
///
/// 可用 `MCP_PYTHON_NO_SHIM=1` 整体关闭（批 2 交付项，用于定位 shim 引入的回归）。
pub const COMPAT_SHIM: &str = r##"
import io as _mcp_io
import sys as _mcp_sys
import pkgutil as _mcp_pkgutil
import importlib._bootstrap as _mcp_bootstrap

# ── C1: ElementTree 修复 ────────────────────────────────────────────────
# 真因：pyexpat 从未实现 ordered_attributes（恒以 dict 回调），而 ET 的
# XMLParser._start 按 ordered_attributes 列表做索引 → 根元素带属性时
# “AssertionError: missing toplevel element”（回调内异常被吞）。
# 单点覆写 `_start` 覆盖 fromstring/parse/feed/iterparse/XMLPullParser 全部路径。
try:
    import xml.etree.ElementTree as _mcp_et

    def _mcp_et_start(self, tag, attr_list):
        fixname = self._fixname
        tag = fixname(tag)
        attrib = {}
        if attr_list:
            if isinstance(attr_list, dict):
                items = list(attr_list.items())
            else:
                items = list(zip(attr_list[::2], attr_list[1::2]))
            for attr_key, attr_value in items:
                attrib[fixname(attr_key)] = attr_value
        start = getattr(self.target, 'start', None)
        if start is None:
            return None
        return start(tag, attrib)

    _mcp_et.XMLParser._start = _mcp_et_start
except Exception:
    _mcp_et = None

# ── C7: 层 1 内嵌数据适配 ───────────────────────────────────────────────
_embed = __mcp_embedded_data__
_embed_keys = __mcp_embedded_key_list__
_frozen_module_names = __mcp_frozen_modules__

def _mcp_has_data(package):
    prefix = package.replace('.', '/') + '/'
    for _key in _embed_keys:
        if _key.startswith(prefix):
            return True
    return False

def _mcp_is_dir(path):
    prefix = path + '/'
    for _key in _embed_keys:
        if _key.startswith(prefix):
            return True
    return False

class _MCPDataPath:
    # 冻结库数据的最小 Traversable：reader 必须自带 files()（R-3），
    # 故这里实现 resources 需要的完整方法集（joinpath/read_bytes/open/iterdir/...）。
    def __init__(self, path, name):
        self._path = path
        self._name = name

    @property
    def name(self):
        return self._name

    def __str__(self):
        return self._path

    def __repr__(self):
        return "<embedded data %r>" % self._path

    def __truediv__(self, child):
        return self.joinpath(child)

    def joinpath(self, *descendants):
        path = self._path
        name = self._name
        for descendant in descendants:
            segment = str(descendant)
            path = path + '/' + segment
            name = segment.rsplit('/', 1)[-1]
        return _MCPDataPath(path, name)

    def is_dir(self):
        return _mcp_is_dir(self._path)

    def is_file(self):
        return not _mcp_is_dir(self._path)

    def iterdir(self):
        prefix = self._path + '/'
        seen = []
        for _key in _embed_keys:
            if not _key.startswith(prefix):
                continue
            segment = _key[len(prefix):].split('/', 1)[0]
            if segment not in seen:
                seen.append(segment)
        return iter([_MCPDataPath(prefix + s, s) for s in seen])

    def open(self, mode='r', *args, **kwargs):
        if 'w' in mode or 'a' in mode or 'x' in mode or '+' in mode:
            raise OSError("embedded library data is read-only")
        data = _embed(self._path)
        if data is None:
            raise FileNotFoundError(self._path)
        if 'b' in mode:
            return _mcp_io.BytesIO(data)
        return _mcp_io.StringIO(data.decode(kwargs.get('encoding') or 'utf-8'))

    def read_bytes(self):
        data = _embed(self._path)
        if data is None:
            raise FileNotFoundError(self._path)
        return data

    def read_text(self, encoding=None, errors=None):
        return self.read_bytes().decode(encoding or 'utf-8', errors or 'strict')

class _MCPResourceReader:
    def __init__(self, package):
        self._package = package

    def files(self):
        return _mcp_root(self._package)

    def open_resource(self, resource):
        data = _embed(self._package.replace('.', '/') + '/' + resource)
        if data is None:
            raise FileNotFoundError(resource)
        return _mcp_io.BytesIO(data)

    def is_resource(self, name):
        return _embed(self._package.replace('.', '/') + '/' + name) is not None

    def contents(self):
        return [child.name for child in _mcp_root(self._package).iterdir()]

    def resource_path(self, resource):
        raise FileNotFoundError(resource)

    def __repr__(self):
        return "<embedded resource reader %r>" % self._package

def _mcp_root(package):
    return _MCPDataPath(package.replace('.', '/'), package.rsplit('.', 1)[-1])

# ① FrozenImporter.get_data：入参是**路径**（pkgutil 拼了 dirname(mod.__file__)），
#    归一化交给 Rust 侧查表；未命中抛 OSError（不静默返回 None）。
def _mcp_frozen_get_data(cls, path):
    data = _embed(path if isinstance(path, str) else str(path))
    if data is None:
        raise OSError("No embedded data for frozen module resource: %r" % (path,))
    return data

# ② FrozenImporter.get_resource_reader：冻结包（含仅数据包）返回自带 files() 的 reader。
def _mcp_frozen_get_resource_reader(cls, name):
    if name in _frozen_module_names or _mcp_has_data(name):
        return _MCPResourceReader(name)
    return None

try:
    _mcp_bootstrap.FrozenImporter.get_data = classmethod(_mcp_frozen_get_data)
    _mcp_bootstrap.FrozenImporter.get_resource_reader = classmethod(
        _mcp_frozen_get_resource_reader
    )
except Exception:
    pass

# ③ 保底补丁：直接覆写 pkgutil.get_data 与 importlib.resources.*（R-4：stdlib_dir
#    为空时冻结模块无 __file__，pkgutil.get_data 提前返回 None，只有本补丁有效）。
_mcp_orig_pkgutil_get_data = _mcp_pkgutil.get_data

def _mcp_pkgutil_get_data(package, resource):
    if isinstance(package, str):
        data = _embed(package.replace('.', '/') + '/' + resource)
        if data is not None:
            return data
    return _mcp_orig_pkgutil_get_data(package, resource)

_mcp_pkgutil.get_data = _mcp_pkgutil_get_data

try:
    import importlib.resources as _mcp_resources
except Exception:
    _mcp_resources = None

if _mcp_resources is not None:
    _mcp_orig_files = _mcp_resources.files

    def _mcp_files(package=None):
        if isinstance(package, str) and (
            _mcp_has_data(package) or package in _frozen_module_names
        ):
            return _mcp_root(package)
        return _mcp_orig_files(package)

    _mcp_orig_read_binary = _mcp_resources.read_binary

    def _mcp_read_binary(package, resource):
        if isinstance(package, str):
            data = _embed(package.replace('.', '/') + '/' + resource)
            if data is not None:
                return data
        return _mcp_orig_read_binary(package, resource)

    _mcp_orig_read_text = _mcp_resources.read_text

    def _mcp_read_text(package, resource, encoding='utf-8', errors='strict'):
        if isinstance(package, str):
            data = _embed(package.replace('.', '/') + '/' + resource)
            if data is not None:
                return data.decode(encoding, errors)
        return _mcp_orig_read_text(package, resource, encoding, errors)

    _mcp_orig_as_file = _mcp_resources.as_file

    def _mcp_as_file(path):
        # as_file 需要真实文件系统路径（两模式都不可达）；给出明确错误而不是
        # tempfile 的模糊 OSError。certifi 走 C9 的 where() 重定向，不依赖它。
        if isinstance(path, _MCPDataPath):
            raise OSError(
                "as_file() is unavailable for embedded library data; use read_bytes() instead"
            )
        return _mcp_orig_as_file(path)

    _mcp_resources.files = _mcp_files
    _mcp_resources.read_binary = _mcp_read_binary
    _mcp_resources.read_text = _mcp_read_text
    _mcp_resources.as_file = _mcp_as_file

# ── C10: inspect × 冻结模块（VM 兼容补丁）────────────────────────────────
# 冻结模块在本 VM 无 `__file__`（`sys._stdlib_dir` 为 None ⇒ `FrozenImporter._resolve_filename`
# 返回 (None, None)），于是 `inspect.getfile` 抛 **TypeError**；而 CPython 对冻结模块抛的是
# `OSError('source code not available')`。库生态按 CPython 语义写 `except OSError` 兜底
# （anyio `_lazyimport.py:113-117` 即此模式，连带 httpcore/httpx 异步面在**两模式**下 import 失败）。
# 本补丁只把"冻结/内建模块"这一类目标的 `getsource`/`getsourcelines` 归一为 OSError，
# 不改变普通模块行为。
import inspect as _mcp_inspect

def _mcp_module_is_frozen(obj):
    try:
        module = _mcp_inspect.getmodule(obj)
    except Exception:
        return False
    if module is None:
        return False
    loader = getattr(getattr(module, '__spec__', None), 'loader', None)
    return getattr(loader, '__name__', '') in ('FrozenImporter', 'BuiltinImporter')

def _mcp_patch_inspect_source(func_name):
    original = getattr(_mcp_inspect, func_name, None)
    if original is None:
        return

    def wrapper(object, *args, **kwargs):
        if _mcp_module_is_frozen(object):
            raise OSError('source code not available')
        return original(object, *args, **kwargs)

    wrapper.__name__ = func_name
    setattr(_mcp_inspect, func_name, wrapper)

try:
    _mcp_patch_inspect_source('getsource')
    _mcp_patch_inspect_source('getsourcelines')
except Exception:
    pass

# ── C9: certifi.where() 重定向（层 2）──────────────────────────────────
# 物化路径只被 ssl（Rust 侧 std::fs::read）读取，因此 sandbox 模式同样可用。
_mcp_ca_path = __mcp_ca_path__
if _mcp_ca_path:
    try:
        import certifi as _mcp_certifi

        def _mcp_certifi_where():
            return _mcp_ca_path

        _mcp_certifi.where = _mcp_certifi_where
        try:
            import certifi.core as _mcp_certifi_core

            _mcp_certifi_core.where = _mcp_certifi_where
        except Exception:
            pass
    except Exception:
        pass
"##;

/// (d) `__main__` 预置收尾：`sys.path` 重置（`sys.path[0]` = 脚本目录 / code 模式 `""`）。
///
/// VM 内部的 argv → `sys.path[0]` 推演只用于 shadowing 检查，不会自动达成该语义，
/// 故引导期显式重置（去掉 `["C:python314.zip", "C:DLLs", "C:Lib"]` 噪声）。
pub const MAIN_SETUP_SHIM: &str = r##"
import sys as _mcp_sys

_mcp_sys.path[:] = [__mcp_path0__]
del __mcp_path0__
"##;
