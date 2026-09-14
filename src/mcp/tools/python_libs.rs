//! 第三方纯 Python 库的编译期冻结包（方案 §3.2 机制 A）与内嵌数据表（§3.3 层 1）。
//!
//! - `PY_LIBS`：`python-libs/**/*.py` 在编译期被编译成字节码并 LZ4 打包进 exe，
//!   经 `add_frozen_modules` 与冻结 stdlib 平行注册，`import` 由 `FrozenImporter` 命中，
//!   因此 sandbox 与 fs 两种模式都可用（无文件系统依赖）。
//! - `EMBEDDED_DATA`：`py_freeze!` 只收录 `.py`，非 `.py` 数据文件（`cacert.pem`、
//!   `data.bin`、zoneinfo 压缩包等）由 `build.rs` 扫描 `python-libs/data/**` 生成索引
//!   并 `include_bytes!` 进二进制；运行期由 `__mcp_embedded_data__` 懒查表取用。

use rustpython_vm::frozen::FrozenLib;
use tracing::warn;

/// 第三方库冻结包。`dir` 按 proc macro 语义相对**本文件**解析：
/// `src/mcp/tools/` 上溯三级 = `Rust-MCP-Server/python-libs`。
pub static PY_LIBS: &FrozenLib = rustpython_vm::py_freeze!(dir = "../../../python-libs");

include!(concat!(env!("OUT_DIR"), "/python_data_index.rs"));

/// 按路径查内嵌数据。
///
/// 两种入参形态都要覆盖（方案 §3.3 层 1① / R-4）：
/// - **精确键**：`"text_unidecode/data.bin"`（保底补丁与 shim 自用）；
/// - **路径**：`pkgutil.get_data` 把 `os.path.dirname(mod.__file__)` 拼在资源名前，
///   实收形如 `C:\Lib\text_unidecode\data.bin`（`sys._stdlib_dir` 非空时）⇒ 需按
///   “末段 = 键”做归一化匹配。未命中返回 `None`（由 shim 决定抛错还是回落）。
pub fn embedded_data(path: &str) -> Option<Vec<u8>> {
    let normalized = path.replace('\\', "/");
    if let Some((_, bytes)) = EMBEDDED_DATA.iter().find(|(key, _)| *key == normalized) {
        return Some(bytes.to_vec());
    }
    EMBEDDED_DATA
        .iter()
        .find(|(key, _)| {
            normalized.len() > key.len()
                && normalized.ends_with(*key)
                && normalized.as_bytes()[normalized.len() - key.len() - 1] == b'/'
        })
        .map(|(_, bytes)| bytes.to_vec())
}

/// 全部内嵌键（shim 用来判定目录 / 遍历子节点）。
pub fn embedded_data_keys() -> Vec<String> {
    EMBEDDED_DATA
        .iter()
        .map(|(key, _)| (*key).to_string())
        .collect()
}

/// certifi 的 CA 包在 `python-libs/data/` 下的键（层 2 物化源）。
const CA_BUNDLE_KEY: &str = "certifi/cacert.pem";

/// 层 2：把内嵌 CA 包物化到进程私有目录（系统临时目录下的专用子目录），返回其路径。
///
/// 该路径**只被 Rust 侧的 ssl 实现读取**（`std::fs::read`），因此 sandbox 模式下同样可用；
/// Python 层的 `certifi.where()` 由 C9 shim 重定向到这里（绕过 `resources.files`）。
/// 文件名带内容 sha256 前 16 位：内容变化自然换名，写入按“临时文件 + 改名”原子完成，
/// 重复调用只做一次 `exists` 检查（幂等）。
pub fn ensure_embedded_ca_file() -> Result<String, String> {
    use sha2::{Digest, Sha256};

    let Some(bytes) = embedded_data(CA_BUNDLE_KEY) else {
        return Err(format!("no embedded CA bundle ({})", CA_BUNDLE_KEY));
    };

    let dir = std::env::temp_dir().join("rust-mcp-server-data");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create '{}': {}", dir.display(), e))?;

    let digest = Sha256::digest(&bytes);
    let short = digest
        .iter()
        .take(8)
        .map(|b| format!("{:02x}", b))
        .collect::<String>();
    let path = dir.join(format!("cacert-{}.pem", short));

    // P2-⑤：内容寻址名不是信任凭据 —— 同名文件可能被同用户（或共享 TEMP 下的他用户）
    // 预置成攻击者 CA。存在时**读回校验内容哈希**，不符即重写（而不是直接短路返回）。
    if path.exists() {
        match std::fs::read(&path) {
            Ok(existing) if Sha256::digest(&existing) == digest => {
                return Ok(path.to_string_lossy().to_string());
            }
            Ok(existing) => {
                warn!(
                    "Embedded CA bundle '{}' has unexpected content ({} bytes, sha256 mismatch); rewriting",
                    path.display(),
                    existing.len()
                );
            }
            Err(e) => {
                warn!(
                    "Embedded CA bundle '{}' could not be read back ({}); rewriting",
                    path.display(),
                    e
                );
            }
        }
        std::fs::remove_file(&path)
            .map_err(|e| format!("failed to replace '{}': {}", path.display(), e))?;
    }

    let tmp = dir.join(format!("cacert-{}.{}.tmp", short, std::process::id()));
    std::fs::write(&tmp, &bytes)
        .map_err(|e| format!("failed to write '{}': {}", tmp.display(), e))?;
    match std::fs::rename(&tmp, &path) {
        Ok(()) => {}
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            if !path.exists() {
                return Err(format!("failed to materialize '{}': {}", path.display(), e));
            }
        }
    }
    Ok(path.to_string_lossy().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_embedded_data_exact_key() {
        let data = embedded_data("text_unidecode/data.bin").expect("pilot data must be embedded");
        assert!(!data.is_empty());
    }

    #[test]
    fn test_embedded_data_path_form() {
        // pkgutil.get_data 形态：目录前缀 + 键（Windows 反斜杠）
        let data = embedded_data(r"C:Lib\text_unidecode\data.bin");
        assert!(data.is_some(), "path-form lookup must be normalized");

        let data = embedded_data("/usr/lib/python3/text_unidecode/data.bin");
        assert!(data.is_some(), "posix path-form lookup must match");
    }

    #[test]
    fn test_embedded_data_miss() {
        assert!(embedded_data("text_unidecode/nope.bin").is_none());
        assert!(embedded_data("").is_none());
        // 末段相同但前缀不构成目录边界的不得命中
        assert!(embedded_data("xtext_unidecode/data.bin").is_none());
    }

    #[test]
    fn test_embedded_data_keys_contains_pilot() {
        let keys = embedded_data_keys();
        assert!(keys.iter().any(|k| k == "text_unidecode/data.bin"));
    }

    /// P2-⑤：物化路径被预置为**不同内容**时必须重写（内容寻址名不是信任凭据）。
    #[test]
    fn test_ca_materialization_rejects_preseeded_content() {
        use sha2::{Digest, Sha256};

        let path = ensure_embedded_ca_file().expect("CA bundle must materialize");
        let expected = embedded_data(CA_BUNDLE_KEY).expect("embedded CA bundle");
        assert!(
            std::fs::metadata(&path).is_ok(),
            "materialized file must exist"
        );

        // 篡改：写入同名但内容不同的"CA"（模拟同用户/共享 TEMP 预置）
        let tampered = b"-----BEGIN CERTIFICATE-----\nTAMPERED\n-----END CERTIFICATE-----\n";
        std::fs::write(&path, tampered).expect("tamper must succeed in test");

        let path_again = ensure_embedded_ca_file().expect("re-materialize after tamper");
        assert_eq!(path_again, path, "content-addressed name must stay stable");
        let restored = std::fs::read(&path).expect("read back");
        assert_eq!(
            Sha256::digest(&restored),
            Sha256::digest(&expected),
            "tampered CA bundle must be rewritten with the embedded content"
        );
        assert_ne!(restored, tampered.to_vec());
    }
}
