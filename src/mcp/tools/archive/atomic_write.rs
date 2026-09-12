//! 条目级原子写入：先写同目录 `.archive-part-*.part` 临时文件，条目完整解码
//! 成功后再原子改名到最终路径（`seven_z` P1-1 已过审模式，全格式统一）。
//!
//! 任何失败路径（解码错误、损坏、超限、写失败）都随 `NamedTempFile` 析构自动
//! 删除临时文件——解压失败绝不截断 dest 既有文件，也不留 `.part` 残留。

use std::fs::File;
use std::path::{Path, PathBuf};

/// 解压条目写入器：临时文件 + 成功后原子改名。
pub(super) struct AtomicWriteFile {
    temp: tempfile::NamedTempFile,
    target: PathBuf,
}

impl AtomicWriteFile {
    /// 在目标同目录创建临时文件（调用方须已确保父目录存在）。
    pub(super) fn create(target: &Path) -> Result<Self, String> {
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        let temp = tempfile::Builder::new()
            .prefix(".archive-part-")
            .suffix(".part")
            .tempfile_in(parent)
            .map_err(|e| {
                format!(
                    "Failed to create temporary file in '{}': {}",
                    parent.display(),
                    e
                )
            })?;
        Ok(Self {
            temp,
            target: target.to_path_buf(),
        })
    }

    /// 写入解码出的条目内容。
    pub(super) fn file_mut(&mut self) -> &mut File {
        self.temp.as_file_mut()
    }

    /// 条目完整解码成功后原子改名到最终路径（覆盖既有文件）。
    pub(super) fn persist(self) -> Result<(), String> {
        let Self { temp, target } = self;
        temp.persist(&target).map_err(|e| {
            format!(
                "Failed to finalize file '{}': {}",
                target.display(),
                e.error
            )
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_persist_replaces_existing_and_cleans_up_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");
        std::fs::write(&target, b"existing").unwrap();

        // 未 persist 即析构 → 既有文件保持不变、无残留
        {
            let mut w = AtomicWriteFile::create(&target).unwrap();
            use std::io::Write;
            w.file_mut().write_all(b"partial").unwrap();
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // persist → 覆盖既有文件、无残留
        {
            let mut w = AtomicWriteFile::create(&target).unwrap();
            use std::io::Write;
            w.file_mut().write_all(b"complete").unwrap();
            w.persist().unwrap();
        }
        assert_eq!(std::fs::read(&target).unwrap(), b"complete");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
