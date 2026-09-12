//! 解压路径安全校验：从原 `archive.rs` extract 内联逻辑抽取，行为等价。
//!
//! 规则：反斜杠归一化为 `/`；去掉首个前导 `/`；拒绝盘符（`:`）与 `..` 组件；
//! 再对目标路径的每个已存在组件做 canonicalize 校验，防止符号链接逃逸出解压目录。

use std::path::{Path, PathBuf};

/// 计算条目在解压目录内的安全落盘路径。
pub(super) fn safe_extract_path(
    dest: &Path,
    dest_canonical: &Path,
    raw_name: &str,
) -> Result<PathBuf, String> {
    let name = raw_name.replace('\\', "/");
    // 剥掉全部前导 `/`（`//evil.txt` 与 zip 侧归一化行为对齐；仍不允许逃出 dest）。
    let name = name.trim_start_matches('/');
    if name.starts_with('\\') || name.contains(':') {
        return Err(
            "Invalid path in archive: contains absolute Windows path or drive letter".to_string(),
        );
    }
    if name.split('/').any(|part| part == "..") {
        return Err("Invalid path in archive: contains parent directory references".to_string());
    }

    let out_path = dest.join(name);

    // Symlink traversal check: verify each path component below dest stays within dest.
    // 注意：必须从 dest 起逐个「相对组件」拼接校验；若从空路径拼起，绝对路径前缀
    // （盘符/根目录）会被当作组件命中，导致 Windows 下任意解压都误报。
    let mut check_path = dest.to_path_buf();
    for component in Path::new(name).components() {
        check_path.push(component);
        if check_path.exists() {
            if let Ok(real) = std::fs::canonicalize(&check_path) {
                if !real.starts_with(dest_canonical) {
                    return Err(format!(
                        "Symlink traversal detected at '{}': resolves outside destination",
                        check_path.display()
                    ));
                }
            }
        }
    }

    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safe_path_normal_nesting() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path();
        let canonical = std::fs::canonicalize(dest).unwrap();
        let out = safe_extract_path(dest, &canonical, "a/b/c.txt").unwrap();
        assert!(out.ends_with("a/b/c.txt") || out.ends_with("a\\b\\c.txt"));
    }

    #[test]
    fn test_safe_path_rejects_parent_component() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path();
        let canonical = std::fs::canonicalize(dest).unwrap();
        let err = safe_extract_path(dest, &canonical, "../evil.txt").unwrap_err();
        assert!(err.contains("parent directory references"), "{}", err);
        let err = safe_extract_path(dest, &canonical, "a/../../evil.txt").unwrap_err();
        assert!(err.contains("parent directory references"), "{}", err);
    }

    #[test]
    fn test_safe_path_rejects_drive_letter() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path();
        let canonical = std::fs::canonicalize(dest).unwrap();
        let err = safe_extract_path(dest, &canonical, "C:/evil.txt").unwrap_err();
        assert!(err.contains("drive letter"), "{}", err);
    }

    #[test]
    fn test_safe_path_strips_leading_slash() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path();
        let canonical = std::fs::canonicalize(dest).unwrap();
        let out = safe_extract_path(dest, &canonical, "/inner.txt").unwrap();
        assert_eq!(out, dest.join("inner.txt"));
    }
}
