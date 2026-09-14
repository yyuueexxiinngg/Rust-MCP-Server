use clap::Parser;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Parser, Debug, Clone, Serialize, Deserialize)]
#[command(
    name = "rust-mcp-server",
    author = "MCP Server Team",
    version = env!("CARGO_PKG_VERSION"),
    about = "A high-performance MCP server with WebUI control panel / 高性能 MCP 服务器，带 WebUI 控制面板",
    long_about = "Rust MCP Server - A high-performance Model Context Protocol server\n\
                    Rust MCP 服务器 - 高性能模型上下文协议服务器\n\n\
                    Features / 功能特性:\n\
                    - Streamable HTTP transport / Streamable HTTP 传输\n\
                    - WebUI control panel for tool management / WebUI 控制面板管理工具\n\
                                     - 20 built-in tools (file ops, HTTP, diff, archive, notes, etc.) / 20个内置工具（文件操作、HTTP、差异比较、归档、笔记等）\n\
                    - Tool preset profiles for quick scenario switching / 工具预设集快速切换场景\n\
                    - Real-time tool call statistics / 实时工具调用统计\n\
                    - Tool enable/disable control / 工具启用/禁用控制",
    help_template = "{name} {version}\n{about}\n\nUsage / 用法:\n  {usage}\n\nOptions / 选项:\n{options}"
)]
pub struct AppConfig {
    /// WebUI listening address / WebUI 监听地址
    #[arg(long, default_value = "127.0.0.1", env = "MCP_WEBUI_HOST")]
    pub webui_host: String,

    /// WebUI listening port / WebUI 监听端口，默认: 2233
    #[arg(long, default_value_t = 2233, env = "MCP_WEBUI_PORT")]
    pub webui_port: u16,

    /// MCP service listening address / MCP 服务监听地址
    #[arg(long, default_value = "127.0.0.1", env = "MCP_HOST")]
    pub mcp_host: String,

    /// MCP service listening port / MCP 服务监听端口，默认: 3344
    #[arg(long, default_value_t = 3344, env = "MCP_PORT")]
    pub mcp_port: u16,

    /// Maximum concurrent tool calls / 最大并发调用数，默认: 10
    #[arg(long, default_value_t = 10, env = "MCP_MAX_CONCURRENCY")]
    pub max_concurrency: usize,

    /// Disabled tools, comma-separated / 禁用的工具列表，逗号分隔
    /// Default enabled: Glob, Read, Grep, Git, ExecutePython, Diff, NoteStorage, WebSearch, WebFetch, NotebookEdit, Monitor
    /// Default disabled: Write, FileOps, Edit, Office, Bash, SystemInfo, Archive, Task, AskUser
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "Write,FileOps,Edit,Office,Bash,SystemInfo,Archive,Task,AskUser",
        env = "MCP_DISABLE_TOOLS"
    )]
    #[serde(default = "default_disable_tools")]
    pub disable_tools: Vec<String>,

    /// Working directory for file operations (dangerous ops restricted here) / 文件操作工作目录（危险操作限制在此目录内）
    #[arg(long, default_value = ".", env = "MCP_WORKING_DIR")]
    pub working_dir: PathBuf,

    /// Log level: trace, debug, info, warn, error / 日志级别: trace, debug, info, warn, error
    #[arg(long, default_value = "info", env = "MCP_LOG_LEVEL")]
    pub log_level: String,

    /// Disable WebUI / 禁用 WebUI 控制面板
    #[arg(long, env = "MCP_DISABLE_WEBUI")]
    pub disable_webui: bool,

    /// Tool preset to apply on startup (minimal/coding/data_analysis/system_admin/research/full_power/none) / 启动时应用的工具预设
    #[arg(long, default_value = "minimal", env = "MCP_PRESET")]
    pub preset: String,

    /// Custom system prompt passed to LLM via MCP instructions / 自定义系统提示词，通过 MCP instructions 传递给 LLM
    #[arg(long, env = "MCP_SYSTEM_PROMPT")]
    #[serde(skip_serializing)] // Sensitive: do not persist to config.json
    pub system_prompt: Option<String>,

    /// WebUI authentication token (Bearer) / WebUI 认证令牌
    #[arg(long, env = "MCP_WEBUI_TOKEN")]
    #[serde(skip_serializing)] // Sensitive: do not persist to config.json
    pub webui_token: Option<String>,

    /// Allowed dangerous commands for execute_command tool / 允许执行的危险命令序号列表
    /// 默认全部禁止，可通过序号启用特定命令
    /// 1=rm, 2=del, 3=format, 4=mkfs, 5=dd, 6=fork, 7=eval, 8=exec, 9=system, 10=shred
    /// 11=rd, 12=format, 13=diskpart, 14=reg, 15=net, 16=sc, 17=schtasks, 18=powercfg, 19=bcdedit, 20=wevtutil
    /// 21=PowerShell Remove-Item(-Recurse/-Force), 22=PowerShell Format-Volume/Clear-Disk/diskpart
    #[arg(
        long,
        value_delimiter = ',',
        env = "MCP_ALLOW_DANGEROUS_COMMANDS",
        help = "Allowed dangerous command IDs, comma-separated. Default: none. / 允许执行的危险命令序号，逗号分隔。默认全部禁止。\n\
                Dangerous command list / 危险命令列表:\n\
                Linux: 1=rm(delete), 2=del(delete), 3=format, 4=mkfs, 5=dd, 6=fork(:(){:|:&};:), 7=eval, 8=exec, 9=system, 10=shred\n\
                Windows: 11=rd/s, 12=format, 13=diskpart, 14=reg(registry/注册表), 15=net(network/网络), 16=sc(service/服务), 17=schtasks(scheduled tasks/计划任务), 18=powercfg, 19=bcdedit, 20=wevtutil\n\
                PowerShell: 21=Remove-Item -Recurse/-Force(recursive/forced delete), 22=Format-Volume/Clear-Disk/diskpart(disk destruction)"
    )]
    #[serde(default)]
    pub allow_dangerous_commands: Vec<u8>,

    /// Custom allowed hosts for DNS rebinding protection / 自定义允许的 Host 头列表，用于 DNS 重绑定保护
    #[arg(long, value_delimiter = ',', env = "MCP_ALLOWED_HOSTS")]
    #[serde(default)]
    pub allowed_hosts: Option<Vec<String>>,

    /// Disable allowed hosts check (NOT recommended for public deployments) / 禁用 allowed_hosts 检查（不推荐用于公网部署）
    #[arg(long, env = "MCP_DISABLE_ALLOWED_HOSTS")]
    #[serde(default)]
    pub disable_allowed_hosts: bool,

    /// Allowed remote hosts for Git network actions (comma-separated; the https SSRF check always applies).
    /// Unset = no extra host restriction. / Git 网络操作的允许远端主机列表（逗号分隔；https SSRF 校验始终生效）。
    /// 未配置 = 不额外限制主机。
    #[arg(long, value_delimiter = ',', env = "MCP_GIT_ALLOWED_HOSTS")]
    #[serde(default)]
    pub git_allowed_hosts: Option<Vec<String>>,

    /// Extra allowed browser origins for the MCP CORS layer (comma-separated). Loopback only:
    /// http(s)://localhost | 127.0.0.1 | [::1] with any port. Other entries are ignored with a
    /// warning; the literal `null` (opaque origins: file:// pages, sandboxed iframes, data: URLs)
    /// is always allowed and needs no entry.
    /// Unset = current defaults only. / MCP CORS 额外放行来源（逗号分隔；仅限回环地址，端口任意）。
    /// 非回环项忽略并告警；`null`（**不透明来源**：`file://` 页面、沙箱 iframe、`data:` 等）始终放行，无需配置。
    /// 未配置 = 仅默认名单。
    #[arg(long, value_delimiter = ',', env = "MCP_ALLOWED_ORIGINS")]
    #[serde(default)]
    pub allowed_origins: Option<Vec<String>>,

    /// Enable Git write actions (init/add/commit/branch/tag/config/checkout/merge/reset/stash).
    /// Disabled by default; read actions are unaffected. / 启用 Git 写操作（默认关闭）。
    #[arg(long, env = "MCP_GIT_ALLOW_WRITE")]
    #[serde(default)]
    pub git_allow_write: bool,

    /// Enable Git network actions (clone/fetch/pull/push/remote).
    /// Disabled by default; read actions are unaffected. / 启用 Git 网络操作（默认关闭）。
    #[arg(long, env = "MCP_GIT_ALLOW_NETWORK")]
    #[serde(default)]
    pub git_allow_network: bool,

    /// Force CLI arguments to override config.json
    /// Deprecated: CLI args now always take precedence.
    #[arg(
        long,
        env = "MCP_FORCE_CLI_CONFIG",
        help = "Deprecated: CLI args now always take precedence."
    )]
    #[serde(default)]
    pub force_cli_config: bool,

    /// Enable custom shell executable path via shell_path parameter / 启用自定义 shell 可执行文件路径
    #[arg(long, env = "MCP_CUSTOM_SHELL_ENABLED")]
    #[serde(default)]
    pub custom_shell_enabled: bool,

    /// Web search backend: "duckduckgo" (default, no key) or "moonshot" (remote API, DuckDuckGo fallback)
    #[arg(long, default_value = "duckduckgo", env = "MCP_WEB_SEARCH_PROVIDER")]
    #[serde(default = "default_web_search_provider")]
    pub web_search_provider: String,

    /// Moonshot-compatible search endpoint (full URL; POST {"text_query": ...} with Bearer auth)
    #[arg(long, env = "MCP_MOONSHOT_SEARCH_URL")]
    #[serde(default)]
    pub moonshot_search_url: Option<String>,

    /// Moonshot API key (sensitive: never persisted, never logged, never echoed)
    #[arg(long, env = "MCP_MOONSHOT_API_KEY")]
    #[serde(skip_serializing)] // Sensitive: do not persist to config.json
    pub moonshot_api_key: Option<String>,

    /// PDF page rendering engine: "auto" (default: embedded PDFium, then pdftoppm,
    /// then the images embedded in the PDF), "pdfium" (force PDFium; no silent
    /// fallback) or "legacy" (skip PDFium; Win7 field escape hatch).
    /// / PDF 页面渲染引擎：auto（默认）/ pdfium（强制）/ legacy（跳过 PDFium，Win7 逃生舱）
    #[arg(long, env = "MCP_PDF_RENDER_ENGINE")]
    #[serde(default)]
    pub pdf_render_engine: Option<String>,
}

/// Default value for web_search_provider
fn default_web_search_provider() -> String {
    "duckduckgo".to_string()
}

/// Default value for disable_tools
fn default_disable_tools() -> Vec<String> {
    vec![
        "Write".to_string(),
        "FileOps".to_string(),
        "Edit".to_string(),
        "Office".to_string(),
        "Bash".to_string(),
        "SystemInfo".to_string(),
        "Archive".to_string(),
        "Task".to_string(),
        "AskUser".to_string(),
    ]
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            webui_host: "127.0.0.1".to_string(),
            webui_port: 2233,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: 3344,
            max_concurrency: 10,
            disable_tools: default_disable_tools(),
            working_dir: PathBuf::from("."),
            log_level: "info".to_string(),
            disable_webui: false,
            preset: "minimal".to_string(),
            system_prompt: None,
            webui_token: None,
            allow_dangerous_commands: vec![],
            allowed_hosts: None,
            disable_allowed_hosts: false,
            git_allowed_hosts: None,
            allowed_origins: None,
            git_allow_write: false,
            git_allow_network: false,
            force_cli_config: false,
            custom_shell_enabled: false,
            web_search_provider: default_web_search_provider(),
            moonshot_search_url: None,
            moonshot_api_key: None,
            pdf_render_engine: None,
        }
    }
}

/// PowerShell executable prefixes shared by the PowerShell profiles (21-23).
///
/// Prefix-anchored like every other profile: the cmdlet must be reached through
/// a PowerShell one-liner. Wrappers such as `cmd /c powershell …` are outside the
/// prefix anchor, exactly like the long-standing `/bin/rm` limitation (H27).
const POWERSHELL_PROFILE_PREFIXES: &[&str] = &["powershell ", "powershell.exe ", "pwsh ", "pwsh.exe "];

/// Dangerous command profiles: (id, prefixes, substrings, all_substrings_required).
///
/// Matching semantics: the trimmed lower-cased command must start with one of
/// `prefixes` (an empty `prefixes` slice means "match anywhere"), and then either
/// **any** or **all** of `substrings` must be present (`all_substrings_required`).
///
/// The all-of mode exists for cmdlets whose destructive power comes from a flag
/// combination (`Remove-Item -Recurse` / `-Force`): requiring only `remove-item`
/// would flag every plain single-file delete, and requiring only the flag would
/// flag read-only recursive listing. Two rows may share one id when the same
/// user-facing toggle covers several flag combinations.
const DANGEROUS_COMMAND_PROFILES: &[(u8, &[&str], &[&str], bool)] = &[
    // 1: rm with recursive/delete flags
    (1, &["rm "], &["-r", "-rf", "--recursive", "-fr"], false),
    // 2: del / erase with recursive/force flags
    (2, &["del ", "erase "], &["/s", "/q", "/f"], false),
    // 3: format disk (Linux)
    (3, &["format "], &[], false),
    // 4: mkfs
    (4, &["mkfs.", "mkfs "], &[], false),
    // 5: dd with if=/of=
    (5, &["dd "], &["if=", "of="], false),
    // 6: fork bomb
    (6, &[], &[":(){:|:&};:", "fork bomb"], false),
    // 7: eval with code execution patterns
    (7, &["eval "], &["$(", "`"], false),
    // 8: exec
    (8, &["exec "], &[], false),
    // 9: system
    (9, &["system(", "system "], &[], false),
    // 10: shred
    (10, &["shred "], &[], false),
    // 11: rd / rmdir with /s
    (11, &["rd ", "rmdir "], &["/s", "/q"], false),
    // 12: format (Windows)
    (12, &["format "], &[], false),
    // 13: diskpart
    (13, &["diskpart", "diskpart.exe"], &[], false),
    // 14: reg modifications
    (14, &["reg "], &["delete", "add", "import"], false),
    // 15: net commands
    (
        15,
        &["net "],
        &["user", "localgroup", "stop", "start", "share", "use"],
        false,
    ),
    // 16: sc service control
    (16, &["sc "], &["delete", "config", "stop", "start"], false),
    // 17: schtasks
    (17, &["schtasks "], &["/create", "/delete", "/run"], false),
    // 18: powercfg
    (18, &["powercfg ", "powercfg-"], &[], false),
    // 19: bcdedit
    (19, &["bcdedit ", "bcdedit-"], &[], false),
    // 20: wevtutil clear
    (20, &["wevtutil "], &["cl", "clear-log"], false),
    // 21: PowerShell `Remove-Item` combined with a recursive or forced delete
    // flag. Two rows, one id: each row is an all-of group (cmdlet + one flag) and
    // both map to the same `allow_dangerous_commands` toggle.
    (
        21,
        POWERSHELL_PROFILE_PREFIXES,
        &["remove-item", "-recurse"],
        true,
    ),
    (
        21,
        POWERSHELL_PROFILE_PREFIXES,
        &["remove-item", "-force"],
        true,
    ),
    // 22: PowerShell / disk-level destruction (`Format-Volume`, `Clear-Disk`,
    // `Initialize-Disk` wipe a volume or disk; `diskpart` is destructive by
    // nature even when reached through a one-liner).
    (
        22,
        POWERSHELL_PROFILE_PREFIXES,
        &["format-volume", "clear-disk", "initialize-disk", "diskpart"],
        false,
    ),
];

/// Highest id in [`DANGEROUS_COMMAND_PROFILES`]; bounds `allow_dangerous_commands`
/// in validation. A unit test keeps this constant and the table in sync.
pub const MAX_DANGEROUS_COMMAND_ID: u8 = 22;

impl AppConfig {
    /// Load configuration following the priority: CLI > config.json > env > default.
    ///
    /// 1. Parse CLI arguments (clap automatically applies env defaults).
    /// 2. Detect which arguments were explicitly provided via CLI.
    /// 3. Load config.json if it exists.
    /// 4. Merge: CLI explicit values take precedence, then file values, then env/default.
    /// 5. Canonicalize working_dir.
    /// 6. Validate the configuration.
    /// 7. Persist the effective configuration to config.json.
    pub fn parse_args() -> Self {
        let app = <Self as clap::CommandFactory>::command();
        let matches = app.get_matches();
        let cli_and_env =
            <Self as clap::FromArgMatches>::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());

        let is_cli =
            |name: &str| matches.value_source(name) == Some(clap::parser::ValueSource::CommandLine);

        let (file_config, file_value) = match Self::load_from_file() {
            Ok(Some((cfg, value))) => {
                // Migration warning: if both CLI args and config.json exist,
                // notify users that CLI now takes precedence.
                let cli_arg_names = [
                    "webui_host",
                    "webui_port",
                    "mcp_host",
                    "mcp_port",
                    "max_concurrency",
                    "disable_tools",
                    "working_dir",
                    "log_level",
                    "disable_webui",
                    "preset",
                    "system_prompt",
                    "webui_token",
                    "allow_dangerous_commands",
                    "allowed_hosts",
                    "disable_allowed_hosts",
                    "git_allowed_hosts",
                    "allowed_origins",
                    "git_allow_write",
                    "git_allow_network",
                    "custom_shell_enabled",
                    "force_cli_config",
                    "web_search_provider",
                    "moonshot_search_url",
                    "moonshot_api_key",
                    "pdf_render_engine",
                ];
                if cli_arg_names.iter().any(|&name| is_cli(name)) {
                    tracing::warn!(
                        "Config priority changed in v0.4.0: CLI args now override config.json. See CHANGELOG for details."
                    );
                }
                (Some(cfg), Some(value))
            }
            Ok(None) => (None, None),
            Err(e) => {
                let msg = format!(
                    "Failed to load config.json: {}. Continuing with CLI arguments.",
                    e
                );
                eprintln!("Warning: {}", msg);
                tracing::error!("{}", msg);
                (None, None)
            }
        };

        // Merge: CLI explicit > file > env/default
        let mut config =
            Self::merge_with_file(cli_and_env, &matches, file_config, file_value.as_ref());

        // Canonicalize working_dir for all relative paths
        if !config.working_dir.as_os_str().is_empty() {
            match std::fs::canonicalize(&config.working_dir) {
                Ok(path) => config.working_dir = path,
                Err(e) => {
                    let msg = format!(
                        "Failed to canonicalize working_dir '{}': {}. Using path as-is.",
                        config.working_dir.display(),
                        e
                    );
                    eprintln!("Warning: {}", msg);
                    tracing::warn!("{}", msg);
                }
            }
        }

        // Validate configuration
        if let Err(e) = config.validate() {
            eprintln!("Error: Invalid configuration: {}", e);
            std::process::exit(1);
        }

        // Persist effective configuration
        if let Err(e) = config.save_to_file() {
            let msg = format!("Failed to save config: {}", e);
            eprintln!("Warning: {}", msg);
            tracing::error!("{}", msg);
        }

        config
    }

    /// Merge CLI/env config with file config respecting priority:
    /// CLI explicit > config.json concrete value > env/default.
    ///
    /// `file_value` is the raw JSON object from config.json. A field only counts
    /// as "present in config.json" when it exists in `file_value` **and is not
    /// `null`**, preventing both serde defaults and the startup write-back (which
    /// materializes unset `Option` keys as `null`) from silently overriding
    /// environment variables. A key stored as `null` therefore means "not set".
    pub(crate) fn merge_with_file(
        mut config: Self,
        matches: &clap::ArgMatches,
        file_config: Option<Self>,
        file_value: Option<&serde_json::Value>,
    ) -> Self {
        let is_cli =
            |name: &str| matches.value_source(name) == Some(clap::parser::ValueSource::CommandLine);

        let Some(ref file) = file_config else {
            return config;
        };
        let Some(value) = file_value else {
            return config;
        };

        if !is_cli("webui_host") && value.get("webui_host").is_some_and(|v| !v.is_null()) {
            config.webui_host = file.webui_host.clone();
        }
        if !is_cli("webui_port") && value.get("webui_port").is_some_and(|v| !v.is_null()) {
            config.webui_port = file.webui_port;
        }
        if !is_cli("mcp_host") && value.get("mcp_host").is_some_and(|v| !v.is_null()) {
            config.mcp_host = file.mcp_host.clone();
        }
        if !is_cli("mcp_port") && value.get("mcp_port").is_some_and(|v| !v.is_null()) {
            config.mcp_port = file.mcp_port;
        }
        if !is_cli("max_concurrency") && value.get("max_concurrency").is_some_and(|v| !v.is_null())
        {
            config.max_concurrency = file.max_concurrency;
        }
        if !is_cli("disable_tools") && value.get("disable_tools").is_some_and(|v| !v.is_null()) {
            config.disable_tools = file.disable_tools.clone();
        }
        if !is_cli("working_dir") && value.get("working_dir").is_some_and(|v| !v.is_null()) {
            config.working_dir = file.working_dir.clone();
        }
        if !is_cli("log_level") && value.get("log_level").is_some_and(|v| !v.is_null()) {
            config.log_level = file.log_level.clone();
        }
        if !is_cli("disable_webui") && value.get("disable_webui").is_some_and(|v| !v.is_null()) {
            config.disable_webui = file.disable_webui;
        }
        if !is_cli("preset") && value.get("preset").is_some_and(|v| !v.is_null()) {
            config.preset = file.preset.clone();
        }
        if !is_cli("system_prompt") && value.get("system_prompt").is_some_and(|v| !v.is_null()) {
            config.system_prompt = file.system_prompt.clone();
        }
        if !is_cli("webui_token") && value.get("webui_token").is_some_and(|v| !v.is_null()) {
            config.webui_token = file.webui_token.clone();
        }
        if !is_cli("allow_dangerous_commands")
            && value
                .get("allow_dangerous_commands")
                .is_some_and(|v| !v.is_null())
        {
            config.allow_dangerous_commands = file.allow_dangerous_commands.clone();
        }
        if !is_cli("allowed_hosts") && value.get("allowed_hosts").is_some_and(|v| !v.is_null()) {
            config.allowed_hosts = file.allowed_hosts.clone();
        }
        if !is_cli("disable_allowed_hosts")
            && value
                .get("disable_allowed_hosts")
                .is_some_and(|v| !v.is_null())
        {
            config.disable_allowed_hosts = file.disable_allowed_hosts;
        }
        if !is_cli("git_allowed_hosts")
            && value.get("git_allowed_hosts").is_some_and(|v| !v.is_null())
        {
            config.git_allowed_hosts = file.git_allowed_hosts.clone();
        }
        if !is_cli("allowed_origins") && value.get("allowed_origins").is_some_and(|v| !v.is_null())
        {
            config.allowed_origins = file.allowed_origins.clone();
        }
        if !is_cli("git_allow_write") && value.get("git_allow_write").is_some_and(|v| !v.is_null())
        {
            config.git_allow_write = file.git_allow_write;
        }
        if !is_cli("git_allow_network")
            && value.get("git_allow_network").is_some_and(|v| !v.is_null())
        {
            config.git_allow_network = file.git_allow_network;
        }
        if !is_cli("custom_shell_enabled")
            && value
                .get("custom_shell_enabled")
                .is_some_and(|v| !v.is_null())
        {
            config.custom_shell_enabled = file.custom_shell_enabled;
        }
        if !is_cli("force_cli_config")
            && value.get("force_cli_config").is_some_and(|v| !v.is_null())
        {
            config.force_cli_config = file.force_cli_config;
        }
        if !is_cli("web_search_provider")
            && value
                .get("web_search_provider")
                .is_some_and(|v| !v.is_null())
        {
            config.web_search_provider = file.web_search_provider.clone();
        }
        if !is_cli("moonshot_search_url")
            && value
                .get("moonshot_search_url")
                .is_some_and(|v| !v.is_null())
        {
            config.moonshot_search_url = file.moonshot_search_url.clone();
        }
        if !is_cli("moonshot_api_key")
            && value.get("moonshot_api_key").is_some_and(|v| !v.is_null())
        {
            config.moonshot_api_key = file.moonshot_api_key.clone();
        }
        if !is_cli("pdf_render_engine")
            && value.get("pdf_render_engine").is_some_and(|v| !v.is_null())
        {
            config.pdf_render_engine = file.pdf_render_engine.clone();
        }

        config
    }

    /// Persist the current configuration to `config.json` in the executable's directory.
    /// Sensitive fields (webui_token, system_prompt, moonshot_api_key) are explicitly
    /// excluded from the written file even if the `#[serde(skip_serializing)]`
    /// attributes are removed.
    pub fn save_to_file(&self) -> anyhow::Result<()> {
        let exe_dir = std::env::current_exe()?
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Could not get executable directory"))?
            .to_path_buf();
        let config_path = exe_dir.join("config.json");

        // Defense-in-depth: serialize to Value so we can strip sensitive fields
        // before writing. #[serde(skip_serializing)] already omits them during
        // normal serialization, but this guarantees they never hit disk.
        let mut value = serde_json::to_value(self)?;
        if let Some(obj) = value.as_object_mut() {
            obj.remove("webui_token");
            obj.remove("system_prompt");
            obj.remove("moonshot_api_key");
        }
        let json = serde_json::to_string_pretty(&value)?;
        std::fs::write(&config_path, json)?;
        Ok(())
    }

    /// Return a redacted representation of the configuration safe for logging.
    /// `webui_token` and `moonshot_api_key` are always shown as `[REDACTED]` and
    /// `system_prompt` is truncated to its first 10 characters followed by
    /// `...[REDACTED]`.
    pub fn to_log_string(&self) -> String {
        let token_str = match &self.webui_token {
            Some(_) => "Some([REDACTED])".to_string(),
            None => "None".to_string(),
        };
        let api_key_str = match &self.moonshot_api_key {
            Some(_) => "Some([REDACTED])".to_string(),
            None => "None".to_string(),
        };
        let prompt_str = match &self.system_prompt {
            Some(s) => {
                let truncated: String = s.chars().take(10).collect();
                if s.chars().count() > 10 {
                    format!("Some(\"{}...[REDACTED]\")", truncated)
                } else {
                    "Some([REDACTED])".to_string()
                }
            }
            None => "None".to_string(),
        };
        format!(
            "AppConfig {{ webui_host: {:?}, webui_port: {}, mcp_host: {:?}, mcp_port: {}, max_concurrency: {}, disable_tools: {:?}, working_dir: {:?}, log_level: {:?}, disable_webui: {}, preset: {:?}, system_prompt: {}, webui_token: {}, allow_dangerous_commands: {:?}, allowed_hosts: {:?}, disable_allowed_hosts: {}, git_allowed_hosts: {:?}, allowed_origins: {:?}, git_allow_write: {}, git_allow_network: {}, custom_shell_enabled: {}, force_cli_config: {}, web_search_provider: {:?}, moonshot_search_url: {:?}, moonshot_api_key: {}, pdf_render_engine: {:?} }}",
            self.webui_host,
            self.webui_port,
            self.mcp_host,
            self.mcp_port,
            self.max_concurrency,
            self.disable_tools,
            self.working_dir,
            self.log_level,
            self.disable_webui,
            self.preset,
            prompt_str,
            token_str,
            self.allow_dangerous_commands,
            self.allowed_hosts,
            self.disable_allowed_hosts,
            self.git_allowed_hosts,
            self.allowed_origins,
            self.git_allow_write,
            self.git_allow_network,
            self.custom_shell_enabled,
            self.force_cli_config,
            self.web_search_provider,
            self.moonshot_search_url,
            api_key_str,
            self.pdf_render_engine
        )
    }

    /// Load configuration from `config.json` in the executable's directory.
    /// Returns `Ok(None)` if the file does not exist.
    /// Returns `Err` if the file exists but cannot be read or parsed.
    /// Also returns the raw JSON value so callers can check field presence.
    pub fn load_from_file() -> anyhow::Result<Option<(Self, serde_json::Value)>> {
        let config_path = std::env::current_exe()?
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Could not get executable directory"))?
            .join("config.json");
        if !config_path.exists() {
            return Ok(None);
        }
        let content = std::fs::read_to_string(&config_path)
            .map_err(|e| anyhow::anyhow!("Failed to read config.json: {}", e))?;
        let value: serde_json::Value = serde_json::from_str(&content)
            .map_err(|e| anyhow::anyhow!("Failed to parse config.json: {}", e))?;
        let config: Self = serde_json::from_value(value.clone())
            .map_err(|e| anyhow::anyhow!("Failed to parse config.json: {}", e))?;
        Ok(Some((config, value)))
    }

    /// Get WebUI bind address
    pub fn webui_bind_addr(&self) -> String {
        format!("{}:{}", self.webui_host, self.webui_port)
    }

    /// Get MCP bind address (for http)
    pub fn mcp_bind_addr(&self) -> String {
        format!("{}:{}", self.mcp_host, self.mcp_port)
    }

    /// Check if a tool is disabled
    pub fn is_tool_disabled(&self, tool_name: &str) -> bool {
        self.disable_tools.iter().any(|t| t.trim() == tool_name)
    }

    /// Check if a dangerous command is allowed
    pub fn is_dangerous_command_allowed(&self, command_id: u8) -> bool {
        self.allow_dangerous_commands.contains(&command_id)
    }

    /// Get dangerous command name by ID (for logging/display)
    pub fn get_dangerous_command_name(command_id: u8) -> Option<&'static str> {
        match command_id {
            // Linux commands
            1 => Some("rm (delete files)"),
            2 => Some("del (delete files)"),
            3 => Some("format (format disk)"),
            4 => Some("mkfs (create filesystem)"),
            5 => Some("dd (disk copy)"),
            6 => Some("fork bomb (:(){:|:&};:)"),
            7 => Some("eval (code execution)"),
            8 => Some("exec (process replacement)"),
            9 => Some("system (system call)"),
            10 => Some("shred (secure delete)"),
            // Windows commands
            11 => Some("rd /s (delete directory tree)"),
            12 => Some("format (format disk)"),
            13 => Some("diskpart (disk partition)"),
            14 => Some("reg (registry operations)"),
            15 => Some("net (network/account management)"),
            16 => Some("sc (service control)"),
            17 => Some("schtasks (scheduled tasks)"),
            18 => Some("powercfg (power configuration)"),
            19 => Some("bcdedit (boot configuration)"),
            20 => Some("wevtutil (event logs)"),
            // PowerShell commands
            21 => Some("PowerShell Remove-Item (recursive or forced delete)"),
            22 => Some("PowerShell disk destruction (Format-Volume/Clear-Disk/diskpart)"),
            _ => None,
        }
    }

    /// Validate configuration fields.
    pub fn validate(&self) -> anyhow::Result<()> {
        const VALID_PRESETS: &[&str] = &[
            "minimal",
            "coding",
            "data_analysis",
            "system_admin",
            "research",
            "full_power",
            "none",
        ];
        if !VALID_PRESETS.contains(&self.preset.as_str()) {
            anyhow::bail!(
                "Invalid configuration: preset '{}' is not valid. Valid values: {}",
                self.preset,
                VALID_PRESETS.join(", ")
            );
        }

        const VALID_LOG_LEVELS: &[&str] = &["trace", "debug", "info", "warn", "error"];
        if !VALID_LOG_LEVELS.contains(&self.log_level.as_str()) {
            anyhow::bail!(
                "Invalid configuration: log_level '{}' is not valid. Valid values: {}",
                self.log_level,
                VALID_LOG_LEVELS.join(", ")
            );
        }

        for &id in &self.allow_dangerous_commands {
            if !(1..=MAX_DANGEROUS_COMMAND_ID).contains(&id) {
                anyhow::bail!(
                    "Invalid configuration: allow_dangerous_commands contains invalid id '{}'. Valid range: 1-{}",
                    id,
                    MAX_DANGEROUS_COMMAND_ID
                );
            }
        }

        if !self.working_dir.as_os_str().is_empty() {
            if !self.working_dir.exists() {
                anyhow::bail!(
                    "Invalid configuration: working_dir '{}' does not exist",
                    self.working_dir.display()
                );
            }
            if !self.working_dir.is_dir() {
                anyhow::bail!(
                    "Invalid configuration: working_dir '{}' is not a directory",
                    self.working_dir.display()
                );
            }
        }

        const VALID_WEB_SEARCH_PROVIDERS: &[&str] = &["duckduckgo", "moonshot"];
        if !VALID_WEB_SEARCH_PROVIDERS.contains(&self.web_search_provider.as_str()) {
            anyhow::bail!(
                "Invalid configuration: web_search_provider '{}' is not valid. Valid values: {}",
                self.web_search_provider,
                VALID_WEB_SEARCH_PROVIDERS.join(", ")
            );
        }

        // Unset = "auto" (the default), so only an explicit value is validated.
        // Case-sensitive exact match, consistent with `preset`/`log_level`/
        // `web_search_provider`; `utils::pdfium::PdfRenderEngine::from_config_value`
        // documents the same口径 on the runtime side (no case folding there either).
        const VALID_PDF_RENDER_ENGINES: &[&str] = &["auto", "pdfium", "legacy"];
        if let Some(engine) = &self.pdf_render_engine {
            if !VALID_PDF_RENDER_ENGINES.contains(&engine.as_str()) {
                anyhow::bail!(
                    "Invalid configuration: pdf_render_engine '{}' is not valid. Valid values: {}",
                    engine,
                    VALID_PDF_RENDER_ENGINES.join(", ")
                );
            }
        }

        // The remote backend is fail-fast: a missing endpoint or key aborts
        // startup instead of silently falling back to DuckDuckGo.
        if self.web_search_provider == "moonshot" {
            let endpoint = self
                .moonshot_search_url
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Invalid configuration: moonshot_search_url is required when web_search_provider is 'moonshot'"
                    )
                })?;
            // Parse errors never echo the raw URL (it may embed credentials).
            let parsed = url::Url::parse(endpoint).map_err(|e| {
                anyhow::anyhow!(
                    "Invalid configuration: moonshot_search_url is not a valid URL ({})",
                    e
                )
            })?;
            let scheme = parsed.scheme();
            if scheme != "http" && scheme != "https" {
                anyhow::bail!(
                    "Invalid configuration: moonshot_search_url must use http or https, got '{}'",
                    scheme
                );
            }
            if !parsed.username().is_empty() || parsed.password().is_some() {
                anyhow::bail!(
                    "Invalid configuration: moonshot_search_url must not embed credentials"
                );
            }
            let has_key = self
                .moonshot_api_key
                .as_deref()
                .map(str::trim)
                .is_some_and(|value| !value.is_empty());
            if !has_key {
                anyhow::bail!(
                    "Invalid configuration: moonshot_api_key is required when web_search_provider is 'moonshot'"
                );
            }
        }

        Ok(())
    }

    /// Check command for dangerous patterns using heuristic matching.
    ///
    /// **Limitations (H27):** This is a heuristic check, not a parser. It can be bypassed by:
    /// - Obfuscation (e.g., shell variables, backticks, eval tricks)
    /// - Absolute paths to binaries (e.g., `/bin/rm` instead of `rm`)
    /// - Subshells or indirect execution
    /// - Commands embedded in scripts passed to interpreters
    /// - Shell wrappers around a prefixed command (e.g. `cmd /c powershell …`)
    ///
    /// This variant has no shell context; callers that know the effective shell
    /// must use [`Self::check_dangerous_command_in_shell`] so that a bare
    /// PowerShell cmdlet reached through `shell="powershell"` is checked too.
    ///
    /// Returns Some(command_id) if dangerous command found and not allowed
    pub fn check_dangerous_command(&self, command: &str) -> Option<u8> {
        self.check_dangerous_command_in_shell(command, "", "")
    }

    /// Check command for dangerous patterns, aware of the shell it runs in.
    ///
    /// `shell_exec`/`shell_arg` are the resolved shell invocation of the call
    /// (pass empty strings when the caller has no shell context). Under an
    /// effective PowerShell shell a **bare cmdlet** is a complete command even
    /// though the text never names the interpreter, so the PowerShell-anchored
    /// profiles (21/22) are additionally matched against the text viewed as
    /// `powershell <command>`. The historical prefix form
    /// (`powershell -Command "Remove-Item …"`) keeps matching unchanged, and a
    /// non-PowerShell shell (cmd/sh/bash) is unaffected.
    ///
    /// Returns Some(command_id) if dangerous command found and not allowed
    pub fn check_dangerous_command_in_shell(
        &self,
        command: &str,
        shell_exec: &str,
        shell_arg: &str,
    ) -> Option<u8> {
        let cmd_lower = command.to_lowercase();
        let cmd_trimmed = cmd_lower.trim();
        // Second view of the same command for the PowerShell-anchored profiles:
        // the resolved shell is the interpreter the prefix constant would
        // otherwise have to see in the text itself (H28).
        let powershell_view = is_powershell_invocation(shell_exec, shell_arg)
            .then(|| format!("powershell {}", cmd_trimmed));
        let views = [cmd_trimmed, powershell_view.as_deref().unwrap_or("")];

        for &(id, prefixes, substrings, all_required) in DANGEROUS_COMMAND_PROFILES {
            if self.is_dangerous_command_allowed(id) {
                continue;
            }

            let matched = views
                .iter()
                .filter(|view| !view.is_empty())
                .any(|view| {
                    let text = *view;
                    if prefixes.is_empty() {
                        // Pure substring match (e.g. fork bomb)
                        let hit = |s: &str| text.contains(s);
                        if all_required {
                            substrings.iter().all(|&s| hit(s))
                        } else {
                            substrings.iter().any(|&s| hit(s))
                        }
                    } else {
                        // Must match a prefix first
                        prefixes.iter().any(|&prefix| {
                            if !text.starts_with(prefix) {
                                return false;
                            }
                            if substrings.is_empty() {
                                return true;
                            }
                            let hit = |s: &str| text.contains(s);
                            if all_required {
                                substrings.iter().all(|&s| hit(s))
                            } else {
                                substrings.iter().any(|&s| hit(s))
                            }
                        })
                    }
                });

            if matched {
                return Some(id);
            }
        }

        None
    }
}

/// Whether a resolved shell invocation runs PowerShell.
///
/// `shell="powershell"`/`"pwsh"`, a `shell_path` whose file stem is
/// `powershell`/`pwsh`/`pwh`, and (on Windows) an explicit `-Command` argument
/// all resolve to a PowerShell interpreter — the same rule `resolve_shell` uses
/// in `mcp/tools/bash.rs`. An empty `shell_exec` means "no shell context".
fn is_powershell_invocation(shell_exec: &str, shell_arg: &str) -> bool {
    if shell_exec.is_empty() {
        return false;
    }
    let stem = std::path::Path::new(shell_exec)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(stem.as_str(), "powershell" | "pwsh" | "pwh")
        || (cfg!(windows) && shell_arg.eq_ignore_ascii_case("-command"))
}

#[cfg(test)]
impl AppConfig {
    /// Convenience constructor for tests that need a minimal valid config.
    pub fn create_test_config() -> Self {
        Self {
            webui_host: "127.0.0.1".to_string(),
            webui_port: 2233,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: 3344,
            max_concurrency: 10,
            disable_tools: vec![],
            working_dir: std::path::PathBuf::from("."),
            log_level: "info".to_string(),
            disable_webui: false,
            allow_dangerous_commands: vec![],
            allowed_hosts: None,
            disable_allowed_hosts: false,
            git_allowed_hosts: None,
            allowed_origins: None,
            git_allow_write: false,
            git_allow_network: false,
            preset: "minimal".to_string(),
            system_prompt: None,
            webui_token: None,
            custom_shell_enabled: false,
            force_cli_config: false,
            web_search_provider: default_web_search_provider(),
            moonshot_search_url: None,
            moonshot_api_key: None,
            pdf_render_engine: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, FromArgMatches};

    /// Serializes tests that mutate process-wide `MCP_*` environment variables
    /// with the tests whose clap parsing reads them: `cargo test` runs these in
    /// parallel by default, and an env var set by one test would otherwise leak
    /// into another test's parse (observed: `test_merge_with_file_git_allow_gates`
    /// failing while `test_git_allow_write_env_binding` had `MCP_GIT_ALLOW_WRITE`
    /// set). The dedicated serial gate (`--test-threads=1`) never hits this, but
    /// plain `cargo test` must stay green too.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn test_default_config() {
        let config = AppConfig {
            webui_host: "127.0.0.1".to_string(),
            webui_port: 2233,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: 8080,
            max_concurrency: 10,
            disable_tools: vec!["Bash".to_string(), "Archive".to_string()],
            working_dir: PathBuf::from("."),
            log_level: "info".to_string(),
            disable_webui: false,
            preset: "minimal".to_string(),
            system_prompt: None,
            webui_token: None,
            allow_dangerous_commands: vec![],
            allowed_hosts: None,
            disable_allowed_hosts: false,
            git_allowed_hosts: None,
            allowed_origins: None,
            git_allow_write: false,
            git_allow_network: false,
            custom_shell_enabled: false,
            force_cli_config: false,
            web_search_provider: "duckduckgo".to_string(),
            moonshot_search_url: None,
            moonshot_api_key: None,
            pdf_render_engine: None,
        };

        assert!(config.is_tool_disabled("Bash"));
        assert!(config.is_tool_disabled("Archive"));
        assert!(!config.is_tool_disabled("Read"));
    }

    #[test]
    fn test_validate_valid_config() {
        let config = AppConfig::default();
        assert!(config.validate().is_ok());
    }

    /// Compatibility contract: an old `config.json` that still carries the
    /// removed `mcp_transport` key loads normally (serde ignores unknown keys)
    /// and the key never reappears in the serialized form written back to disk.
    #[test]
    fn test_legacy_config_ignores_removed_transport_key() {
        // A real legacy file is a full config plus the stale key, written by an
        // earlier release's `save_to_file`.
        let mut legacy = serde_json::to_value(AppConfig::default()).expect("config must serialize");
        legacy
            .as_object_mut()
            .expect("config must serialize to an object")
            .insert("mcp_transport".to_string(), serde_json::json!("http"));

        let config: AppConfig =
            serde_json::from_value(legacy).expect("legacy transport key must be ignored");
        assert_eq!(config.webui_port, 2233);

        let saved = serde_json::to_value(&config).expect("config must serialize");
        assert!(
            saved.get("mcp_transport").is_none(),
            "saved config must not carry the removed key: {saved}"
        );
    }

    #[test]
    fn test_validate_invalid_preset() {
        let config = AppConfig {
            preset: "hack".to_string(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("preset"));
        assert!(err.contains("hack"));
    }

    #[test]
    fn test_validate_invalid_log_level() {
        let config = AppConfig {
            log_level: "verbose".to_string(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("log_level"));
        assert!(err.contains("verbose"));
    }

    #[test]
    fn test_validate_invalid_dangerous_command_id() {
        let config = AppConfig {
            allow_dangerous_commands: vec![1, 25, 5],
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("allow_dangerous_commands"));
        assert!(err.contains("25"));
    }

    #[test]
    fn test_validate_working_dir() {
        // Valid: current directory should exist and be a directory
        let mut config = AppConfig {
            working_dir: PathBuf::from("."),
            ..Default::default()
        };
        assert!(config.validate().is_ok());

        // Invalid: non-existent path
        config.working_dir = PathBuf::from("this_path_does_not_exist_for_sure_12345");
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("working_dir"));
        assert!(err.contains("does not exist"));

        // Invalid: path points to a file instead of a directory
        let temp_file = format!("test_validate_temp_file_{}.txt", std::process::id());
        std::fs::File::create(&temp_file).unwrap();
        config.working_dir = PathBuf::from(&temp_file);
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("working_dir"));
        assert!(err.contains("not a directory"));
        std::fs::remove_file(&temp_file).unwrap();
    }

    #[test]
    fn test_check_dangerous_command_case_insensitive() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("RM -RF /home"), Some(1));
        assert_eq!(config.check_dangerous_command("Rm -Rf"), Some(1));
        assert_eq!(config.check_dangerous_command("rM --recursive"), Some(1));
    }

    #[test]
    fn test_check_dangerous_command_path_prefix_bypass() {
        let config = AppConfig::default();
        // Known limitation: absolute paths bypass prefix check
        assert_eq!(config.check_dangerous_command("/bin/rm -rf /home"), None);
        assert_eq!(config.check_dangerous_command("/usr/bin/rm -r"), None);
    }

    #[test]
    fn test_check_dangerous_command_extra_spaces() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("rm  -rf"), Some(1));
        assert_eq!(config.check_dangerous_command("rm   -rf"), Some(1));
    }

    #[test]
    fn test_check_dangerous_command_allow_list() {
        let config = AppConfig {
            allow_dangerous_commands: vec![1],
            ..Default::default()
        };
        assert_eq!(config.check_dangerous_command("rm -rf /home"), None);
        assert!(config.is_dangerous_command_allowed(1));
        // Other commands still blocked
        assert_eq!(config.check_dangerous_command("format C:"), Some(3));
    }

    #[test]
    fn test_check_dangerous_command_normal_command_not_blocked() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("git rm file.txt"), None);
        assert_eq!(config.check_dangerous_command("echo hello"), None);
        assert_eq!(config.check_dangerous_command("ls -la"), None);
    }

    #[test]
    fn test_check_dangerous_command_windows_format() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("format C:"), Some(3));
        assert_eq!(config.check_dangerous_command("FORMAT D:"), Some(3));
    }

    #[test]
    fn test_check_dangerous_command_windows_diskpart() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("diskpart"), Some(13));
        assert_eq!(config.check_dangerous_command("diskpart.exe"), Some(13));
        assert_eq!(config.check_dangerous_command("DISKPART"), Some(13));
    }

    /// E-SYS-02: a PowerShell recursive/forced delete must hit the blacklist
    /// exactly like `rm -rf` (the historical gap let
    /// `powershell -Command "Remove-Item -Recurse -Force <dir>"` through).
    #[test]
    fn esys02_powershell_remove_item_intercepted() {
        let config = AppConfig::default();
        assert_eq!(
            config.check_dangerous_command(
                r#"powershell -NoProfile -Command "Remove-Item -Recurse -Force 'C:/tmp/x'""#
            ),
            Some(21)
        );
        // Flag order and case never matter (all-of substring match, lower-cased).
        assert_eq!(
            config.check_dangerous_command(
                r#"PowerShell.exe -Command "Remove-Item -Force -Recurse C:\tmp\x""#
            ),
            Some(21)
        );
        assert_eq!(
            config.check_dangerous_command(r#"pwsh -Command "remove-item -recurse .\d""#),
            Some(21)
        );
        assert_eq!(
            config.check_dangerous_command(r#"pwsh.exe -Command "Remove-Item -force x""#),
            Some(21)
        );
    }

    /// E-SYS-02 anti-false-positive set: read-only recursive listings, copies
    /// and plain single-file deletes keep working without a confirmation prompt.
    #[test]
    fn esys02_powershell_benign_forms_not_flagged() {
        let config = AppConfig::default();
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Get-ChildItem -Recurse""#),
            None
        );
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Copy-Item -Recurse a b""#),
            None
        );
        // Plain single-file delete: no recursive/force flag, same as `del file.txt`.
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Remove-Item file.txt""#),
            None
        );
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Get-Volume""#),
            None
        );
        // The cmdlet name outside a PowerShell prefix is not a command invocation.
        assert_eq!(
            config.check_dangerous_command(r#"echo "Remove-Item -Recurse -Force""#),
            None
        );
    }

    /// E-SYS-02: disk-destruction cmdlets reached through a PowerShell one-liner,
    /// plus `diskpart` called from PowerShell (profile 13 only anchors the bare
    /// command at position 0).
    #[test]
    fn esys02_powershell_disk_destruction_intercepted() {
        let config = AppConfig::default();
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Format-Volume -DriveLetter D""#),
            Some(22)
        );
        assert_eq!(
            config.check_dangerous_command(r#"pwsh -Command "Clear-Disk -Number 1""#),
            Some(22)
        );
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "diskpart /s wipe.txt""#),
            Some(22)
        );
    }

    /// H28 (F5-P1): with an effective PowerShell shell a **bare** cmdlet is a
    /// complete command, so the PowerShell-anchored profiles (21/22) must fire
    /// on the command text alone — the historical prefix form only recognized
    /// the interpreter when the caller spelled it out in the command string,
    /// which let `shell="powershell"` + `Remove-Item -Recurse -Force` through.
    #[test]
    fn h28_bare_cmdlet_under_powershell_shell_intercepted() {
        let config = AppConfig::default();
        // (shell_exec, shell_arg, command, expected id)
        let cases: &[(&str, &str, &str, Option<u8>)] = &[
            // `shell="powershell"` / `shell="pwsh"` resolve to these executables.
            (
                "powershell.exe",
                "-Command",
                "Remove-Item -Recurse -Force 'C:/tmp/x'",
                Some(21),
            ),
            ("pwsh.exe", "-Command", "remove-item -force .\\d", Some(21)),
            // Bare disk-destruction cmdlets (profile 22).
            (
                "powershell.exe",
                "-Command",
                "Format-Volume -DriveLetter D",
                Some(22),
            ),
            ("pwsh.exe", "-Command", "Clear-Disk -Number 1", Some(22)),
            // A custom `shell_path` is recognized by file stem.
            (
                r"C:\Tools\pwsh.exe",
                "-Command",
                "Remove-Item -Recurse C:/tmp/y",
                Some(21),
            ),
            // Anti-false-positive set: read-only recursion, copies and plain
            // single-file deletes stay unflagged.
            ("powershell.exe", "-Command", "Get-ChildItem -Recurse", None),
            ("powershell.exe", "-Command", "Remove-Item file.txt", None),
            ("powershell.exe", "-Command", "Copy-Item -Recurse a b", None),
            ("powershell.exe", "-Command", "Get-Volume", None),
            // A non-PowerShell shell keeps the text-only semantics (cmd and sh
            // do not run cmdlets).
            ("cmd", "/C", "Remove-Item -Recurse -Force x", None),
            ("cmd", "/C", "Format-Volume -DriveLetter D", None),
            ("sh", "-c", "Remove-Item -Recurse -Force x", None),
            // No shell context (the text-only entry point): unchanged.
            ("", "", "Remove-Item -Recurse -Force x", None),
        ];
        for (shell_exec, shell_arg, command, expected) in cases {
            assert_eq!(
                config.check_dangerous_command_in_shell(command, shell_exec, shell_arg),
                *expected,
                "shell_exec={} shell_arg={} command={}",
                shell_exec,
                shell_arg,
                command
            );
        }
    }

    /// H28 ④: the historical wrapped form (`powershell -Command "…"`) keeps
    /// matching by text alone *and* through the shell-aware entry point — the new
    /// detection is additive, not a replacement.
    #[test]
    fn h28_wrapped_powershell_prefix_path_not_regressed() {
        let config = AppConfig::default();
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Remove-Item -Recurse -Force x""#),
            Some(21)
        );
        assert_eq!(
            config.check_dangerous_command_in_shell(
                r#"powershell -Command "Remove-Item -Recurse -Force x""#,
                "powershell.exe",
                "-Command"
            ),
            Some(21)
        );
        assert_eq!(
            config.check_dangerous_command(r#"pwsh -Command "Format-Volume""#),
            Some(22)
        );
        assert_eq!(
            config.check_dangerous_command_in_shell(
                "Format-Volume",
                r"C:\Program Files\PowerShell\7\pwsh.exe",
                "-Command"
            ),
            Some(22)
        );
    }

    /// H28: the shell-aware detection honors `allow_dangerous_commands` exactly
    /// like the text-only check (one toggle covers profiles 21/22), and the
    /// untouched profiles still fire under a PowerShell shell.
    #[test]
    fn h28_shell_aware_detection_is_allow_listable() {
        let config = AppConfig {
            allow_dangerous_commands: vec![21, 22],
            ..Default::default()
        };
        assert_eq!(
            config.check_dangerous_command_in_shell(
                "Remove-Item -Recurse -Force x",
                "powershell.exe",
                "-Command"
            ),
            None
        );
        assert_eq!(
            config.check_dangerous_command_in_shell("Format-Volume", "pwsh.exe", "-Command"),
            None
        );
        assert_eq!(
            config.check_dangerous_command_in_shell("rm -rf /home", "powershell.exe", "-Command"),
            Some(1)
        );
    }

    /// H28 (Windows): an explicit `-Command` argument marks a PowerShell shell
    /// even when the executable stem is not a recognized PowerShell name; `/C`
    /// is the cmd family and must not switch the interpretation.
    #[cfg(windows)]
    #[test]
    fn h28_explicit_command_argument_marks_powershell_shell() {
        let config = AppConfig::default();
        assert_eq!(
            config.check_dangerous_command_in_shell(
                "Initialize-Disk -Number 2",
                r"C:\Tools\myps.exe",
                "-Command"
            ),
            Some(22)
        );
        assert_eq!(
            config.check_dangerous_command_in_shell(
                "Initialize-Disk -Number 2",
                r"C:\Tools\myps.exe",
                "/C"
            ),
            None
        );
    }

    /// E-SYS-02: an explicit `allow_dangerous_commands` entry for the new ids
    /// disables both PowerShell profiles, and the existing ids stay untouched.
    #[test]
    fn esys02_powershell_profiles_are_allow_listable() {
        let config = AppConfig {
            allow_dangerous_commands: vec![21, 22],
            ..Default::default()
        };
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Remove-Item -Recurse -Force x""#),
            None
        );
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Format-Volume""#),
            None
        );
        // Untouched profiles still fire.
        assert_eq!(config.check_dangerous_command("rm -rf /home"), Some(1));
        assert_eq!(
            config.check_dangerous_command(r#"powershell -Command "Get-ChildItem""#),
            None
        );
    }

    /// E-SYS-02 drift guard: the documented valid id range must match the table,
    /// and every id must be nameable (the name is shown in the security warning).
    #[test]
    fn esys02_dangerous_id_range_matches_profiles() {
        let max_id = DANGEROUS_COMMAND_PROFILES
            .iter()
            .map(|entry| entry.0)
            .max()
            .expect("profile table is not empty");
        assert_eq!(max_id, MAX_DANGEROUS_COMMAND_ID);
        for id in 1..=MAX_DANGEROUS_COMMAND_ID {
            assert!(
                AppConfig::get_dangerous_command_name(id).is_some(),
                "missing name for id {}",
                id
            );
            assert!(
                DANGEROUS_COMMAND_PROFILES.iter().any(|entry| entry.0 == id),
                "no profile row for id {}",
                id
            );
        }
        assert!(AppConfig::get_dangerous_command_name(MAX_DANGEROUS_COMMAND_ID + 1).is_none());
        // Validation accepts the new ids and rejects anything above the range.
        let config = AppConfig {
            allow_dangerous_commands: vec![MAX_DANGEROUS_COMMAND_ID],
            ..Default::default()
        };
        assert!(config.validate().is_ok());
        let config = AppConfig {
            allow_dangerous_commands: vec![MAX_DANGEROUS_COMMAND_ID + 1],
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("allow_dangerous_commands"), "{}", err);
    }

    /// E-SYS-02 regression: the historical 20 profiles keep firing unchanged
    /// (prefix anchoring, flag combinations and allow-list behavior).
    #[test]
    fn esys02_existing_profiles_not_regressed() {
        let config = AppConfig::default();
        let cases: &[(&str, Option<u8>)] = &[
            ("rm -rf /home", Some(1)),
            ("rm -r /home", Some(1)),
            ("del /s /q C:\\x", Some(2)),
            ("format C:", Some(3)),
            ("mkfs.ext4 /dev/sda1", Some(4)),
            ("dd if=/dev/zero of=/dev/sda", Some(5)),
            (":(){:|:&};:", Some(6)),
            ("eval $(whoami)", Some(7)),
            ("exec sh", Some(8)),
            ("system(x)", Some(9)),
            ("shred /dev/sda", Some(10)),
            ("rd /s /q C:\\x", Some(11)),
            ("diskpart", Some(13)),
            ("reg delete HKLM\\Software\\X", Some(14)),
            ("net user root /add", Some(15)),
            ("sc delete spooler", Some(16)),
            ("schtasks /create /tn x", Some(17)),
            ("powercfg /h off", Some(18)),
            ("bcdedit /set x", Some(19)),
            ("wevtutil cl System", Some(20)),
            ("echo hello", None),
            ("ls -la", None),
            ("git status", None),
        ];
        for (command, expected) in cases {
            assert_eq!(
                config.check_dangerous_command(command),
                *expected,
                "command: {}",
                command
            );
        }
    }

    #[test]
    fn test_check_dangerous_command_empty_and_whitespace() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command(""), None);
        assert_eq!(config.check_dangerous_command("   "), None);
        assert_eq!(config.check_dangerous_command(" \t\n "), None);
    }

    #[test]
    fn test_check_dangerous_command_pure_numbers() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("12345"), None);
        assert_eq!(config.check_dangerous_command("42"), None);
        assert_eq!(config.check_dangerous_command("0"), None);
    }

    #[test]
    fn test_check_dangerous_command_basic_linux() {
        let config = AppConfig::default();
        assert_eq!(config.check_dangerous_command("rm -rf /"), Some(1));
        assert_eq!(
            config.check_dangerous_command("dd if=/dev/zero of=/dev/sda"),
            Some(5)
        );
        assert_eq!(
            config.check_dangerous_command("mkfs.ext4 /dev/sda1"),
            Some(4)
        );
        assert_eq!(config.check_dangerous_command(":(){:|:&};:"), Some(6));
        assert_eq!(
            config.check_dangerous_command("shred -u secret.txt"),
            Some(10)
        );
    }

    // ------------------------------------------------------------------
    // Config priority tests: CLI > config.json > env > default
    // ------------------------------------------------------------------

    /// Scenario A: CLI explicitly provided + config.json has value → CLI wins
    #[test]
    fn test_priority_cli_over_file() {
        let matches = AppConfig::command()
            .try_get_matches_from(["test", "--preset", "coding"])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let file = Some(AppConfig {
            preset: "minimal".to_string(),
            ..AppConfig::default()
        });
        let file_value = Some(serde_json::json!({"preset": "minimal"}));
        let config = AppConfig::merge_with_file(cli_and_env, &matches, file, file_value.as_ref());
        assert_eq!(config.preset, "coding");
    }

    /// Scenario B: CLI not provided + config.json has value + env has value → file wins
    #[test]
    fn test_priority_file_over_env() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        // Simulate env value by overriding after clap parse
        let cli_and_env = AppConfig {
            preset: "coding".to_string(), // env value
            ..cli_and_env
        };
        let file = Some(AppConfig {
            preset: "minimal".to_string(),
            ..AppConfig::default()
        });
        let file_value = Some(serde_json::json!({"preset": "minimal"}));
        let config = AppConfig::merge_with_file(cli_and_env, &matches, file, file_value.as_ref());
        assert_eq!(config.preset, "minimal");
    }

    /// Scenario C: CLI not provided + config.json missing field + env has value → env wins
    #[test]
    fn test_priority_env_when_file_missing_field() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        // Simulate env value by overriding after clap parse
        let cli_and_env = AppConfig {
            preset: "coding".to_string(), // env value
            ..cli_and_env
        };
        let file = Some(AppConfig::default());
        let file_value = Some(serde_json::json!({})); // missing "preset"
        let config = AppConfig::merge_with_file(cli_and_env, &matches, file, file_value.as_ref());
        assert_eq!(config.preset, "coding");
    }

    /// Scenario D: CLI not provided + config.json missing field + env not set → default wins
    #[test]
    fn test_priority_default_when_file_missing_and_no_env() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let file = Some(AppConfig::default());
        let file_value = Some(serde_json::json!({})); // missing "preset"
        let config = AppConfig::merge_with_file(cli_and_env, &matches, file, file_value.as_ref());
        assert_eq!(config.preset, "minimal"); // default
    }

    /// D-18 regression lock: Office is disabled by default (both the clap
    /// default value and the programmatic Default impl).
    #[test]
    fn test_default_disable_tools_includes_office() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli = AppConfig::from_arg_matches(&matches).unwrap();
        assert!(
            cli.disable_tools.contains(&"Office".to_string()),
            "CLI default --disable-tools must include Office (D-18)"
        );
        assert!(
            AppConfig::default().is_tool_disabled("Office"),
            "AppConfig::default() must disable Office (D-18)"
        );
    }

    // ------------------------------------------------------------------
    // P2-⑦ web search backend configuration
    // ------------------------------------------------------------------

    #[test]
    fn test_web_search_provider_defaults_to_duckduckgo() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli = AppConfig::from_arg_matches(&matches).unwrap();
        assert_eq!(cli.web_search_provider, "duckduckgo");
        assert_eq!(AppConfig::default().web_search_provider, "duckduckgo");
        assert!(AppConfig::default().moonshot_search_url.is_none());
        assert!(AppConfig::default().moonshot_api_key.is_none());
    }

    // r6-pdfium P5: PDFium escape hatch (`auto` default | pdfium | legacy).
    #[test]
    fn test_pdf_render_engine_default_and_validation() {
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli = AppConfig::from_arg_matches(&matches).unwrap();
        assert!(
            cli.pdf_render_engine.is_none(),
            "unset = auto (the default); the chain maps None to auto"
        );
        assert!(AppConfig::default().pdf_render_engine.is_none());

        for valid in ["auto", "pdfium", "legacy"] {
            let config = AppConfig {
                pdf_render_engine: Some(valid.to_string()),
                ..Default::default()
            };
            assert!(config.validate().is_ok(), "{valid} must be accepted");
        }

        let config = AppConfig {
            pdf_render_engine: Some("pdf.js".to_string()),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("pdf_render_engine"), "{err}");
        assert!(err.contains("pdf.js"), "{err}");

        // Persisted like the other config keys (and read back).
        let config = AppConfig {
            pdf_render_engine: Some("legacy".to_string()),
            ..Default::default()
        };
        let value = serde_json::to_value(&config).expect("config serializes");
        assert_eq!(value["pdf_render_engine"], "legacy");
        let back: AppConfig = serde_json::from_value(value).expect("config deserializes");
        assert_eq!(back.pdf_render_engine.as_deref(), Some("legacy"));
    }

    #[test]
    fn test_validate_rejects_unknown_web_search_provider() {
        let config = AppConfig {
            web_search_provider: "bing".to_string(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("web_search_provider"));
        assert!(err.contains("bing"));
    }

    #[test]
    fn test_validate_moonshot_requires_endpoint_and_key() {
        let config = AppConfig {
            web_search_provider: "moonshot".to_string(),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("moonshot_search_url"));

        let config = AppConfig {
            web_search_provider: "moonshot".to_string(),
            moonshot_search_url: Some("https://api.example.com/search".to_string()),
            ..Default::default()
        };
        let err = config.validate().unwrap_err().to_string();
        assert!(err.contains("moonshot_api_key"));

        // Whitespace-only values count as missing.
        let config = AppConfig {
            web_search_provider: "moonshot".to_string(),
            moonshot_search_url: Some("https://api.example.com/search".to_string()),
            moonshot_api_key: Some("   ".to_string()),
            ..Default::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn test_validate_rejects_moonshot_url_scheme_and_credentials() {
        let base = |url: &str| AppConfig {
            web_search_provider: "moonshot".to_string(),
            moonshot_search_url: Some(url.to_string()),
            moonshot_api_key: Some("sk-live-secret-12345".to_string()),
            ..Default::default()
        };

        let err = base("ftp://api.example.com/search")
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("http or https"));
        assert!(!err.contains("sk-live-secret-12345"));

        let err = base("not a url").validate().unwrap_err().to_string();
        assert!(err.contains("not a valid URL"));
        assert!(!err.contains("sk-live-secret-12345"));

        let err = base("https://user:pass@api.example.com/search")
            .validate()
            .unwrap_err()
            .to_string();
        assert!(err.contains("must not embed credentials"));
        // The offending URL (and its embedded credentials) is never echoed.
        assert!(!err.contains("user:pass"));

        // The same URL without userinfo is accepted.
        assert!(base("https://api.example.com/search").validate().is_ok());
    }

    #[test]
    fn test_moonshot_api_key_not_persisted_not_logged() {
        let config = AppConfig {
            web_search_provider: "moonshot".to_string(),
            moonshot_search_url: Some("https://api.example.com/search".to_string()),
            moonshot_api_key: Some("sk-live-secret-12345".to_string()),
            ..Default::default()
        };

        // T1: serialization omits the key entirely (and save_to_file removes it
        // a second time before writing).
        let value = serde_json::to_value(&config).unwrap();
        let obj = value.as_object().unwrap();
        assert!(!obj.contains_key("moonshot_api_key"));
        assert_eq!(
            obj.get("moonshot_search_url").and_then(|v| v.as_str()),
            Some("https://api.example.com/search")
        );

        // T2: the log representation is redacted, never the plaintext key.
        let log = config.to_log_string();
        assert!(log.contains("moonshot_api_key: Some([REDACTED])"));
        assert!(log.contains("web_search_provider: \"moonshot\""));
        assert!(log.contains("moonshot_search_url: Some(\"https://api.example.com/search\")"));
        assert!(!log.contains("sk-live-secret-12345"));
    }

    #[test]
    fn test_merge_with_file_web_search_fields() {
        let file_config = || AppConfig {
            web_search_provider: "moonshot".to_string(),
            moonshot_search_url: Some("https://api.example.com/search".to_string()),
            moonshot_api_key: Some("file-key".to_string()),
            ..AppConfig::default()
        };
        let file_value = serde_json::json!({
            "web_search_provider": "moonshot",
            "moonshot_search_url": "https://api.example.com/search",
            "moonshot_api_key": "file-key",
        });
        let file_value = Some(&file_value);

        // No CLI argument: the config.json value wins over env/default.
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(config.web_search_provider, "moonshot");
        assert_eq!(
            config.moonshot_search_url.as_deref(),
            Some("https://api.example.com/search")
        );
        assert_eq!(config.moonshot_api_key.as_deref(), Some("file-key"));

        // An explicit CLI argument wins over the file.
        let matches = AppConfig::command()
            .try_get_matches_from(["test", "--web-search-provider", "duckduckgo"])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(config.web_search_provider, "duckduckgo");
    }

    #[test]
    fn test_deserialize_config_without_web_search_fields() {
        // A config.json written before this feature has none of the new keys:
        // the Option fields must become None and the provider must default.
        let mut value = serde_json::to_value(AppConfig::default()).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("web_search_provider");
        obj.remove("moonshot_search_url");
        obj.remove("moonshot_api_key");

        let config: AppConfig = serde_json::from_value(value).unwrap();
        assert_eq!(config.web_search_provider, "duckduckgo");
        assert!(config.moonshot_search_url.is_none());
        assert!(config.moonshot_api_key.is_none());
    }

    /// fix2-git batch 5a: the `git_allowed_hosts` key must exist, default to
    /// None (no extra restriction), survive a serde round-trip, be visible in
    /// the log representation, and stay optional for older config.json files.
    #[test]
    fn test_git_allowed_hosts_default_roundtrip_and_log() {
        let config = AppConfig::default();
        assert!(config.git_allowed_hosts.is_none());

        let json = serde_json::to_value(&config).unwrap();
        assert!(
            json.get("git_allowed_hosts").is_some(),
            "git_allowed_hosts must be part of the serialized config"
        );

        let with_hosts = AppConfig {
            git_allowed_hosts: Some(vec!["git.example.com".to_string()]),
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&with_hosts).unwrap();
        let back: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.git_allowed_hosts,
            Some(vec!["git.example.com".to_string()])
        );
        assert!(with_hosts.to_log_string().contains("git.example.com"));

        // Older config.json without the key still loads (None, no restriction).
        let mut value = serde_json::to_value(AppConfig::default()).unwrap();
        value.as_object_mut().unwrap().remove("git_allowed_hosts");
        let legacy: AppConfig = serde_json::from_value(value).unwrap();
        assert!(legacy.git_allowed_hosts.is_none());
    }

    /// fix2-git batch 5a: CLI and config.json both feed the key; CLI wins.
    #[test]
    fn test_merge_with_file_git_allowed_hosts() {
        let _env = env_lock();
        let file_config = || AppConfig {
            git_allowed_hosts: Some(vec!["file.example.com".to_string()]),
            ..AppConfig::default()
        };
        let file_value = serde_json::json!({"git_allowed_hosts": ["file.example.com"]});
        let file_value = Some(&file_value);

        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(
            config.git_allowed_hosts,
            Some(vec!["file.example.com".to_string()])
        );

        let matches = AppConfig::command()
            .try_get_matches_from([
                "test",
                "--git-allowed-hosts",
                "cli.example.com,cli2.example.com",
            ])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(
            config.git_allowed_hosts,
            Some(vec![
                "cli.example.com".to_string(),
                "cli2.example.com".to_string()
            ])
        );
    }

    /// fix2-git batch 5a: the env binding (MCP_GIT_ALLOWED_HOSTS) feeds the key
    /// and honors the comma delimiter.
    #[test]
    fn test_git_allowed_hosts_env_binding() {
        let _env = env_lock();
        std::env::set_var("MCP_GIT_ALLOWED_HOSTS", "env1.example.com,env2.example.com");
        let parsed = AppConfig::command()
            .try_get_matches_from(["test"])
            .ok()
            .and_then(|matches| AppConfig::from_arg_matches(&matches).ok());
        std::env::remove_var("MCP_GIT_ALLOWED_HOSTS");

        let config = parsed.expect("env-bound parse");
        assert_eq!(
            config.git_allowed_hosts,
            Some(vec![
                "env1.example.com".to_string(),
                "env2.example.com".to_string()
            ])
        );
    }

    /// cors-null batch: the `allowed_origins` key must exist, default to None
    /// (default list only), survive a serde round-trip, be visible in the log
    /// representation, and stay optional for older config.json files.
    #[test]
    fn test_allowed_origins_default_roundtrip_and_log() {
        let config = AppConfig::default();
        assert!(config.allowed_origins.is_none());

        let json = serde_json::to_value(&config).unwrap();
        assert!(
            json.get("allowed_origins").is_some(),
            "allowed_origins must be part of the serialized config"
        );

        let with_origins = AppConfig {
            allowed_origins: Some(vec!["http://127.0.0.1:9000".to_string()]),
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&with_origins).unwrap();
        let back: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.allowed_origins,
            Some(vec!["http://127.0.0.1:9000".to_string()])
        );
        assert!(with_origins.to_log_string().contains("127.0.0.1:9000"));

        // Older config.json without the key still loads (None, defaults only).
        let mut value = serde_json::to_value(AppConfig::default()).unwrap();
        value.as_object_mut().unwrap().remove("allowed_origins");
        let legacy: AppConfig = serde_json::from_value(value).unwrap();
        assert!(legacy.allowed_origins.is_none());
    }

    /// cors-null batch: CLI and config.json both feed the key; CLI wins.
    #[test]
    fn test_merge_with_file_allowed_origins() {
        let _env = env_lock();
        let file_config = || AppConfig {
            allowed_origins: Some(vec!["http://127.0.0.1:9000".to_string()]),
            ..AppConfig::default()
        };
        let file_value = serde_json::json!({"allowed_origins": ["http://127.0.0.1:9000"]});
        let file_value = Some(&file_value);

        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(
            config.allowed_origins,
            Some(vec!["http://127.0.0.1:9000".to_string()])
        );

        let matches = AppConfig::command()
            .try_get_matches_from([
                "test",
                "--allowed-origins",
                "http://127.0.0.1:9001,http://localhost:9002",
            ])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config()), file_value);
        assert_eq!(
            config.allowed_origins,
            Some(vec![
                "http://127.0.0.1:9001".to_string(),
                "http://localhost:9002".to_string()
            ])
        );
    }

    /// cors-null batch: the env binding (MCP_ALLOWED_ORIGINS) feeds the key and
    /// honors the comma delimiter.
    #[test]
    fn test_allowed_origins_env_binding() {
        let _env = env_lock();
        std::env::set_var(
            "MCP_ALLOWED_ORIGINS",
            "http://127.0.0.1:9000,http://localhost:9001",
        );
        let parsed = AppConfig::command()
            .try_get_matches_from(["test"])
            .ok()
            .and_then(|matches| AppConfig::from_arg_matches(&matches).ok());
        std::env::remove_var("MCP_ALLOWED_ORIGINS");

        let config = parsed.expect("env-bound parse");
        assert_eq!(
            config.allowed_origins,
            Some(vec![
                "http://127.0.0.1:9000".to_string(),
                "http://localhost:9001".to_string()
            ])
        );
    }

    /// fix2-git batch 3 (D2): `git_allow_write` / `git_allow_network` default to
    /// false, survive a serde round-trip, appear in the log representation and
    /// stay optional for older config.json files.
    #[test]
    fn test_git_allow_gates_default_roundtrip_and_log() {
        let config = AppConfig::default();
        assert!(!config.git_allow_write);
        assert!(!config.git_allow_network);

        let json = serde_json::to_value(&config).unwrap();
        assert!(
            json.get("git_allow_write").is_some(),
            "git_allow_write must be part of the serialized config"
        );
        assert!(
            json.get("git_allow_network").is_some(),
            "git_allow_network must be part of the serialized config"
        );

        let enabled = AppConfig {
            git_allow_write: true,
            git_allow_network: true,
            ..AppConfig::default()
        };
        let json = serde_json::to_string(&enabled).unwrap();
        let back: AppConfig = serde_json::from_str(&json).unwrap();
        assert!(back.git_allow_write);
        assert!(back.git_allow_network);
        assert!(enabled.to_log_string().contains("git_allow_write: true"));
        assert!(enabled.to_log_string().contains("git_allow_network: true"));

        // Older config.json without the keys still loads (both false).
        let mut value = serde_json::to_value(AppConfig::default()).unwrap();
        let obj = value.as_object_mut().unwrap();
        obj.remove("git_allow_write");
        obj.remove("git_allow_network");
        let legacy: AppConfig = serde_json::from_value(value).unwrap();
        assert!(!legacy.git_allow_write);
        assert!(!legacy.git_allow_network);
    }

    /// fix2-git batch 3 (D2): CLI and config.json both feed the gates; CLI wins.
    #[test]
    fn test_merge_with_file_git_allow_gates() {
        let _env = env_lock();
        let file_value = serde_json::json!({"git_allow_write": true});
        let file_value = Some(&file_value);

        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config = AppConfig::merge_with_file(
            cli_and_env,
            &matches,
            Some(AppConfig {
                git_allow_write: true,
                ..AppConfig::default()
            }),
            file_value,
        );
        assert!(config.git_allow_write);
        assert!(!config.git_allow_network);

        // CLI --git-allow-network is honored on its own.
        let matches = AppConfig::command()
            .try_get_matches_from(["test", "--git-allow-network"])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        let config = AppConfig::merge_with_file(cli_and_env, &matches, None, None);
        assert!(config.git_allow_network);
        assert!(!config.git_allow_write);
    }

    /// fix2-git batch 3 (D2): the MCP_GIT_ALLOW_WRITE binding parses as a bool.
    #[test]
    fn test_git_allow_write_env_binding() {
        let _env = env_lock();
        std::env::set_var("MCP_GIT_ALLOW_WRITE", "true");
        let parsed = AppConfig::command()
            .try_get_matches_from(["test"])
            .ok()
            .and_then(|matches| AppConfig::from_arg_matches(&matches).ok());
        std::env::remove_var("MCP_GIT_ALLOW_WRITE");

        let config = parsed.expect("env-bound parse");
        assert!(config.git_allow_write);
        assert!(!config.git_allow_network);
    }

    /// cors-null P3 closure: the startup write-back materializes unset `Option`
    /// keys as `null`, so a key holding `null` must count as "not set" — the
    /// environment variable must not be silently shadowed by config.json.
    #[test]
    fn test_merge_with_file_null_key_keeps_env_allowed_origins() {
        let _env = env_lock();
        std::env::set_var("MCP_ALLOWED_ORIGINS", "http://127.0.0.1:9000");
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        std::env::remove_var("MCP_ALLOWED_ORIGINS");

        let file_value = serde_json::json!({"allowed_origins": null});
        let file_value = Some(&file_value);
        let config = AppConfig::merge_with_file(
            cli_and_env,
            &matches,
            Some(AppConfig::default()),
            file_value,
        );

        assert_eq!(
            config.allowed_origins,
            Some(vec!["http://127.0.0.1:9000".to_string()]),
            "a `null` file entry must not shadow MCP_ALLOWED_ORIGINS"
        );
    }

    /// Same `null`-means-unset semantics for another `Option` field.
    #[test]
    fn test_merge_with_file_null_key_keeps_env_pdf_render_engine() {
        let _env = env_lock();
        std::env::set_var("MCP_PDF_RENDER_ENGINE", "legacy");
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        std::env::remove_var("MCP_PDF_RENDER_ENGINE");

        let file_value = serde_json::json!({"pdf_render_engine": null});
        let file_value = Some(&file_value);
        let config = AppConfig::merge_with_file(
            cli_and_env,
            &matches,
            Some(AppConfig::default()),
            file_value,
        );

        assert_eq!(
            config.pdf_render_engine.as_deref(),
            Some("legacy"),
            "a `null` file entry must not shadow MCP_PDF_RENDER_ENGINE"
        );
    }

    /// Priority regression: a concrete file value still outranks the environment.
    #[test]
    fn test_merge_with_file_concrete_value_beats_env() {
        let _env = env_lock();
        std::env::set_var("MCP_ALLOWED_ORIGINS", "http://127.0.0.1:9000");
        let matches = AppConfig::command().try_get_matches_from(["test"]).unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        std::env::remove_var("MCP_ALLOWED_ORIGINS");

        let file_config = AppConfig {
            allowed_origins: Some(vec!["http://127.0.0.1:9001".to_string()]),
            ..AppConfig::default()
        };
        let file_value = serde_json::json!({"allowed_origins": ["http://127.0.0.1:9001"]});
        let file_value = Some(&file_value);
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config), file_value);

        assert_eq!(
            config.allowed_origins,
            Some(vec!["http://127.0.0.1:9001".to_string()]),
            "a concrete file value must outrank MCP_ALLOWED_ORIGINS"
        );
    }

    /// Priority regression: the CLI value still outranks both the concrete file
    /// value and the environment variable.
    #[test]
    fn test_merge_with_file_cli_beats_file_and_env() {
        let _env = env_lock();
        std::env::set_var("MCP_ALLOWED_ORIGINS", "http://127.0.0.1:9000");
        let matches = AppConfig::command()
            .try_get_matches_from(["test", "--allowed-origins", "http://127.0.0.1:9002"])
            .unwrap();
        let cli_and_env = AppConfig::from_arg_matches(&matches).unwrap();
        std::env::remove_var("MCP_ALLOWED_ORIGINS");

        let file_config = AppConfig {
            allowed_origins: Some(vec!["http://127.0.0.1:9001".to_string()]),
            ..AppConfig::default()
        };
        let file_value = serde_json::json!({"allowed_origins": ["http://127.0.0.1:9001"]});
        let file_value = Some(&file_value);
        let config =
            AppConfig::merge_with_file(cli_and_env, &matches, Some(file_config), file_value);

        assert_eq!(
            config.allowed_origins,
            Some(vec!["http://127.0.0.1:9002".to_string()]),
            "the CLI value must outrank config.json and the environment"
        );
    }
}
