use crate::mcp::tools::{
    TOOL_NAME_ARCHIVE, TOOL_NAME_ASK_USER, TOOL_NAME_BASH, TOOL_NAME_DIFF, TOOL_NAME_EDIT,
    TOOL_NAME_EXECUTE_PYTHON, TOOL_NAME_FILE_OPS, TOOL_NAME_FILE_STAT, TOOL_NAME_GIT,
    TOOL_NAME_GLOB, TOOL_NAME_GREP, TOOL_NAME_MONITOR, TOOL_NAME_NOTEBOOK_EDIT,
    TOOL_NAME_NOTE_STORAGE, TOOL_NAME_OFFICE, TOOL_NAME_READ, TOOL_NAME_SYSTEM_INFO,
    TOOL_NAME_TASK, TOOL_NAME_WEB_FETCH, TOOL_NAME_WEB_SEARCH, TOOL_NAME_WRITE,
};
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

/// A predefined tool preset profile
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolPreset {
    pub name: String,
    pub description: String,
    pub tools_enabled: Vec<String>,
    /// Whether ExecutePython filesystem access is enabled in this preset
    pub python_fs_access_enabled: bool,
}

impl ToolPreset {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        tools_enabled: Vec<String>,
        python_fs_access_enabled: bool,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            tools_enabled,
            python_fs_access_enabled,
        }
    }
}

static PRESETS: LazyLock<Vec<ToolPreset>> = LazyLock::new(|| {
    vec![
        ToolPreset::new(
            "minimal",
            "Minimal safe mode: read-only, computation, and sandboxed Python tools only",
            vec![
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_GIT.to_string(),
                TOOL_NAME_EXECUTE_PYTHON.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_TASK.to_string(),
            ],
            false,
        ),
        ToolPreset::new(
            "coding",
            "Coding & development: full file operations, git, commands, Python with FS access, Archive, Office, NotebookEdit",
            vec![
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_WRITE.to_string(),
                TOOL_NAME_EDIT.to_string(),
                TOOL_NAME_OFFICE.to_string(),
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_FILE_OPS.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_BASH.to_string(),
                TOOL_NAME_EXECUTE_PYTHON.to_string(),
                TOOL_NAME_SYSTEM_INFO.to_string(),
                TOOL_NAME_GIT.to_string(),
                TOOL_NAME_ARCHIVE.to_string(),
                TOOL_NAME_DIFF.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_TASK.to_string(),
                TOOL_NAME_ASK_USER.to_string(),
                TOOL_NAME_NOTEBOOK_EDIT.to_string(),
                TOOL_NAME_MONITOR.to_string(),
            ],
            true,
        ),
        ToolPreset::new(
            "data_analysis",
            "Data analysis: Python with FS access, web tools, file reading/writing, Diff, Archive, Office, NotebookEdit",
            vec![
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_WRITE.to_string(),
                TOOL_NAME_EDIT.to_string(),
                TOOL_NAME_OFFICE.to_string(),
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_EXECUTE_PYTHON.to_string(),
                TOOL_NAME_SYSTEM_INFO.to_string(),
                TOOL_NAME_WEB_FETCH.to_string(),
                TOOL_NAME_DIFF.to_string(),
                TOOL_NAME_ARCHIVE.to_string(),
                TOOL_NAME_TASK.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_NOTEBOOK_EDIT.to_string(),
            ],
            true,
        ),
        ToolPreset::new(
            "system_admin",
            "System administration: system info, processes, commands, Python with FS access, file operations, Archive, Office, Monitor",
            vec![
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_WRITE.to_string(),
                TOOL_NAME_EDIT.to_string(),
                TOOL_NAME_OFFICE.to_string(),
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_FILE_OPS.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_BASH.to_string(),
                TOOL_NAME_EXECUTE_PYTHON.to_string(),
                TOOL_NAME_SYSTEM_INFO.to_string(),
                TOOL_NAME_GIT.to_string(),
                TOOL_NAME_ARCHIVE.to_string(),
                TOOL_NAME_DIFF.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_TASK.to_string(),
                TOOL_NAME_ASK_USER.to_string(),
                TOOL_NAME_MONITOR.to_string(),
            ],
            true,
        ),
        ToolPreset::new(
            "research",
            "Research & documentation: web search, content fetching, file reading, notes, task tracking, user elicitation, NotebookEdit",
            vec![
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_WEB_SEARCH.to_string(),
                TOOL_NAME_WEB_FETCH.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_TASK.to_string(),
                TOOL_NAME_ASK_USER.to_string(),
                TOOL_NAME_NOTEBOOK_EDIT.to_string(),
            ],
            false,
        ),
        ToolPreset::new(
            "full_power",
            "Full power: all 21 tools enabled",
            vec![
                TOOL_NAME_GLOB.to_string(),
                TOOL_NAME_READ.to_string(),
                TOOL_NAME_GREP.to_string(),
                TOOL_NAME_EDIT.to_string(),
                TOOL_NAME_WRITE.to_string(),
                TOOL_NAME_OFFICE.to_string(),
                TOOL_NAME_FILE_OPS.to_string(),
                TOOL_NAME_FILE_STAT.to_string(),
                TOOL_NAME_GIT.to_string(),
                TOOL_NAME_BASH.to_string(),
                TOOL_NAME_SYSTEM_INFO.to_string(),
                TOOL_NAME_EXECUTE_PYTHON.to_string(),
                TOOL_NAME_ARCHIVE.to_string(),
                TOOL_NAME_DIFF.to_string(),
                TOOL_NAME_NOTE_STORAGE.to_string(),
                TOOL_NAME_TASK.to_string(),
                TOOL_NAME_WEB_SEARCH.to_string(),
                TOOL_NAME_ASK_USER.to_string(),
                TOOL_NAME_WEB_FETCH.to_string(),
                TOOL_NAME_NOTEBOOK_EDIT.to_string(),
                TOOL_NAME_MONITOR.to_string(),
            ],
            true,
        ),
    ]
});

/// Get all predefined presets as a static slice (avoids allocating a new Vec on every call)
pub fn get_all_presets() -> &'static [ToolPreset] {
    &PRESETS
}

/// Get a preset by name (returns a reference to the static preset, avoiding clone)
pub fn get_preset(name: &str) -> Option<&'static ToolPreset> {
    PRESETS.iter().find(|p| p.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preset_counts() {
        let presets = get_all_presets();
        assert_eq!(presets.len(), 6);
        assert!(get_preset("minimal").is_some());
        assert!(get_preset("coding").is_some());
        assert!(get_preset("data_analysis").is_some());
        assert!(get_preset("system_admin").is_some());
        assert!(get_preset("research").is_some());
        assert!(get_preset("full_power").is_some());
        assert!(get_preset("nonexistent").is_none());
        assert!(get_preset("document").is_none());
    }

    #[test]
    fn test_full_power_has_all_tools() {
        let full = get_preset("full_power").unwrap();
        assert_eq!(full.tools_enabled.len(), 21);
    }

    /// §10 preset-membership lock: Office is write-capable, so it belongs to
    /// the four full presets and never to the read-only minimal/research ones.
    #[test]
    fn test_office_preset_membership() {
        for name in ["coding", "data_analysis", "system_admin", "full_power"] {
            let preset = get_preset(name).unwrap();
            assert!(
                preset.tools_enabled.contains(&TOOL_NAME_OFFICE.to_string()),
                "{name} preset must include Office (§10)"
            );
        }
        for name in ["minimal", "research"] {
            let preset = get_preset(name).unwrap();
            assert!(
                !preset.tools_enabled.contains(&TOOL_NAME_OFFICE.to_string()),
                "{name} preset must not include Office (§10)"
            );
        }
    }

    /// D-2 regression lock: the minimal preset must not re-enable AskUser.
    #[test]
    fn test_minimal_preset_excludes_ask_user() {
        let minimal = get_preset("minimal").unwrap();
        assert!(
            !minimal
                .tools_enabled
                .contains(&TOOL_NAME_ASK_USER.to_string()),
            "minimal preset must not include AskUser (D-2 default-disabled)"
        );
    }

    #[test]
    fn test_preset_python_fs_access() {
        assert!(!get_preset("minimal").unwrap().python_fs_access_enabled);
        assert!(get_preset("coding").unwrap().python_fs_access_enabled);
        assert!(
            get_preset("data_analysis")
                .unwrap()
                .python_fs_access_enabled
        );
        assert!(get_preset("system_admin").unwrap().python_fs_access_enabled);
        assert!(!get_preset("research").unwrap().python_fs_access_enabled);
        assert!(get_preset("full_power").unwrap().python_fs_access_enabled);
    }
}
