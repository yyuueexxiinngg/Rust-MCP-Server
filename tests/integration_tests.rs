use rust_mcp_server::config::AppConfig;
use rust_mcp_server::mcp::handler::McpHandler;
use rust_mcp_server::mcp::state::ServerState;
use rust_mcp_server::mcp::tools::get_all_tools;

use base64::Engine;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, GetPromptRequestParams,
        GetPromptResponse, InitializeRequestParams, NumberOrString, ProtocolVersion,
        ReadResourceRequestParams, ReadResourceResponse,
    },
    service::RequestContext,
    ServerHandler,
};

fn create_test_config() -> AppConfig {
    AppConfig {
        webui_host: "127.0.0.1".to_string(),
        webui_port: 2233,
        mcp_host: "127.0.0.1".to_string(),
        mcp_port: 8080,
        max_concurrency: 10,
        disable_tools: vec![],
        working_dir: std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")),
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
        system_prompt: Some("Test system prompt".to_string()),
        webui_token: Some("test-token".to_string()),
        custom_shell_enabled: false,
        force_cli_config: false,
        web_search_provider: "duckduckgo".to_string(),
        moonshot_search_url: None,
        moonshot_api_key: None,
        pdf_render_engine: None,
    }
}

async fn make_handler() -> McpHandler {
    let config = create_test_config();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    McpHandler::new(state, &config)
}

async fn make_context() -> RequestContext<rmcp::RoleServer> {
    let (server_transport, _client_transport) = tokio::io::duplex(4096);
    let dummy_handler = make_handler().await;
    let running: rmcp::service::RunningService<rmcp::RoleServer, McpHandler> =
        rmcp::service::serve_directly(dummy_handler, server_transport, None);
    let peer = running.peer().clone();
    RequestContext::new(NumberOrString::Number(1), peer)
}

/// Unwrap the MRTR "complete" variant of a tool response. This server never
/// returns `InputRequired` / `Task`, so tests only exercise the synchronous path.
fn complete(resp: CallToolResponse) -> CallToolResult {
    match resp {
        CallToolResponse::Complete(result) => result,
        other => panic!("expected CallToolResponse::Complete, got {:?}", other),
    }
}

#[tokio::test]
async fn test_mcp_initialize() {
    let handler = make_handler().await;
    let info = handler.get_info();
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.resources.is_some());
    assert!(info.capabilities.prompts.is_some());
    assert!(info
        .instructions
        .as_ref()
        .unwrap()
        .contains("Test system prompt"));

    // Test initialize handshake
    let init_req: InitializeRequestParams = serde_json::from_value(serde_json::json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {},
        "clientInfo": { "name": "test-client", "version": "1.0.0" }
    }))
    .unwrap();
    let ctx = make_context().await;
    let result = handler.initialize(init_req, ctx).await;
    assert!(result.is_ok());
    let init_result = result.unwrap();
    assert_eq!(init_result.protocol_version, ProtocolVersion::V_2024_11_05);
}

#[tokio::test]
async fn test_mcp_list_tools() {
    let handler = make_handler().await;
    let ctx = make_context().await;
    let result = handler.list_tools(None, ctx).await;
    assert!(result.is_ok());
    let tools = result.unwrap().tools;
    assert!(
        !tools.is_empty(),
        "list_tools should return non-empty tool list"
    );
    // Verify known tools are present
    let tool_names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    assert!(tool_names.contains(&"Glob".to_string()));
    assert!(tool_names.contains(&"Read".to_string()));
    // Tool surface is 20 tools after FileStat was removed (no replacement).
    assert_eq!(
        tool_names.len(),
        20,
        "tool surface must be 20: {tool_names:?}"
    );
    assert!(
        !tool_names.contains(&"FileStat".to_string()),
        "FileStat must be gone: {tool_names:?}"
    );
}

#[tokio::test]
async fn test_mcp_call_tool_glob() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    tokio::fs::write(dir.join("test.txt"), "hello integration")
        .await
        .unwrap();

    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Glob",
        "arguments": {
            "path": dir.to_string_lossy().to_string(),
            "max_depth": 1,
            "brief": true
        }
    }))
    .unwrap();

    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Glob tool call failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Glob tool returned error"
    );
    let content_text = call_result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(
        content_text.contains("test.txt"),
        "Glob result should contain test.txt"
    );
}

#[tokio::test]
async fn test_mcp_call_tool_archive_multi_format_roundtrip() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    tokio::fs::write(dir.join("hello.txt"), "multi format roundtrip")
        .await
        .unwrap();

    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let archive_path = dir.join("backup.tar.gz").to_string_lossy().to_string();
    let source_path = dir.join("hello.txt").to_string_lossy().to_string();

    // create tar.gz
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Archive",
        "arguments": {
            "operation": "create",
            "archive_path": archive_path,
            "format": "tar.gz",
            "source_paths": [source_path]
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Archive create failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Archive create returned error: {:?}",
        call_result
    );

    // extract into out/
    let out = dir.join("out");
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Archive",
        "arguments": {
            "operation": "extract",
            "archive_path": archive_path,
            "destination": out.to_string_lossy(),
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Archive extract failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Archive extract returned error: {:?}",
        call_result
    );
    assert_eq!(
        std::fs::read_to_string(out.join("hello.txt")).unwrap(),
        "multi format roundtrip"
    );
}

/// TD-3 regression: extracting into a destination whose parent directories do
/// not exist yet (`destination = "out/sub"`, both levels missing) must succeed.
/// Before the fix, `ensure_path_within_working_dir` rejected every write path
/// below a missing parent with `Access denied`. Faithful reproduction of the
/// original archive batch-3b P2-2 report.
#[tokio::test]
async fn test_mcp_call_tool_archive_extract_nested_missing_destination() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    tokio::fs::write(dir.join("hello.txt"), "nested destination")
        .await
        .unwrap();

    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let archive_path = dir.join("backup.zip").to_string_lossy().to_string();
    let source_path = dir.join("hello.txt").to_string_lossy().to_string();

    // create (zip)
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Archive",
        "arguments": {
            "operation": "create",
            "archive_path": archive_path,
            "format": "zip",
            "source_paths": [source_path]
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Archive create failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Archive create returned error: {:?}",
        call_result
    );

    // extract into a destination whose two directory levels do not exist yet
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Archive",
        "arguments": {
            "operation": "extract",
            "archive_path": archive_path,
            "destination": "out/sub"
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Archive extract failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Archive extract returned error: {:?}",
        call_result
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("out").join("sub").join("hello.txt")).unwrap(),
        "nested destination"
    );
}

/// P3-5 regression: through the real Write entry point a relative path resolves
/// against `working_dir`, never the process CWD. Cargo runs tests with CWD =
/// crate root, where `Cargo.toml` really exists, so before the fix this call was
/// rejected as outside the working directory; the crate-root file must stay
/// untouched.
#[tokio::test]
async fn test_mcp_call_tool_write_relative_path_uses_working_dir() {
    if !std::path::Path::new("Cargo.toml").exists() {
        return; // Test CWD is normally the crate root.
    }
    let crate_root_manifest = std::fs::read("Cargo.toml").unwrap();

    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Write",
        "arguments": {
            "files": [{
                "path": "Cargo.toml",
                "content": "[package]\nname = \"wd-side\"\n",
                "mode": "overwrite"
            }]
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Write failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Write returned error: {:?}",
        call_result
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("Cargo.toml")).unwrap(),
        "[package]\nname = \"wd-side\"\n"
    );
    assert_eq!(
        std::fs::read("Cargo.toml").unwrap(),
        crate_root_manifest,
        "the crate-root Cargo.toml must not be modified"
    );
}

#[tokio::test]
async fn test_mcp_read_resource() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    tokio::fs::write(dir.join("resource.txt"), "resource content")
        .await
        .unwrap();

    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    let handler = McpHandler::new(state, &config);

    // Read root resource (directory listing)
    let ctx = make_context().await;
    let request: ReadResourceRequestParams = serde_json::from_value(serde_json::json!({
        "uri": "file:///"
    }))
    .unwrap();
    let result = handler.read_resource(request, ctx).await;
    assert!(result.is_ok(), "read_resource failed: {:?}", result);

    // Read specific file resource
    let ctx = make_context().await;
    let request: ReadResourceRequestParams = serde_json::from_value(serde_json::json!({
        "uri": "file:///resource.txt"
    }))
    .unwrap();
    let result = handler.read_resource(request, ctx).await;
    assert!(result.is_ok(), "read_resource file failed: {:?}", result);
    let contents = match result.unwrap() {
        ReadResourceResponse::Complete(resource) => resource.contents,
        other => panic!("expected ReadResourceResponse::Complete, got {:?}", other),
    };
    let text = match &contents[0] {
        rmcp::model::ResourceContents::TextResourceContents { text, .. } => text.clone(),
        rmcp::model::ResourceContents::BlobResourceContents { blob, .. } => String::from_utf8(
            base64::engine::general_purpose::STANDARD
                .decode(blob)
                .unwrap_or_default(),
        )
        .unwrap_or_default(),
        other => panic!("unexpected ResourceContents variant: {:?}", other),
    };
    assert!(text.contains("resource content"));
}

#[tokio::test]
async fn test_mcp_get_prompt() {
    let handler = make_handler().await;
    let ctx = make_context().await;
    let request: GetPromptRequestParams = serde_json::from_value(serde_json::json!({
        "name": "system_diagnosis"
    }))
    .unwrap();
    let result = handler.get_prompt(request, ctx).await;
    assert!(result.is_ok(), "get_prompt failed: {:?}", result);
    let prompt_result = match result.unwrap() {
        GetPromptResponse::Complete(prompt) => prompt,
        other => panic!("expected GetPromptResponse::Complete, got {:?}", other),
    };
    assert!(prompt_result
        .description
        .unwrap_or_default()
        .contains("system information"));
}

/// T13a (§9.2): Grep keeps searching Office documents. The fixture DOCX is
/// created through the Office tool (the only Office writer after ⑤-6), then
/// searched by text content.
#[tokio::test]
async fn test_mcp_grep_searches_office_docx() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let docx_path = dir.join("grep_fixture.docx").to_string_lossy().to_string();
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Office",
        "arguments": {
            "operation": "create",
            "file_type": "docx",
            "path": docx_path.clone(),
            "markdown": "# Grep fixture\n\nunique-grep-needle-9f2c"
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Office create failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Office create returned error: {:?}",
        call_result
    );

    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Grep",
        "arguments": {
            "path": dir.to_string_lossy(),
            "pattern": "unique-grep-needle-9f2c"
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Grep failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Grep returned error: {:?}",
        call_result
    );
    let content_text = call_result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    assert!(
        content_text.contains("grep_fixture.docx"),
        "Grep should report the DOCX file, got: {content_text}"
    );
    assert!(
        content_text.contains("unique-grep-needle-9f2c"),
        "Grep should match text inside the DOCX, got: {content_text}"
    );
}

/// Package E (base-tools §2.1.1) replacement for the removed T13b:
/// `document_stats` is now carried by Office `read_mode="info"`. The payload
/// follows the F-O6 contract (`format:"info"` + `properties` +
/// `stats{document_type,pages,words,characters,images,sheets}`, fields that do
/// not apply are null).
#[tokio::test]
async fn test_mcp_office_read_mode_info_stats() {
    let temp_dir = tempfile::tempdir().unwrap();
    let dir = temp_dir.path();
    let mut config = create_test_config();
    config.working_dir = dir.to_path_buf();
    let state = ServerState::new(config.clone());
    state.init_tools(get_all_tools()).await;
    let handler = McpHandler::new(state, &config);

    let docx_path = dir.join("info_fixture.docx").to_string_lossy().to_string();
    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Office",
        "arguments": {
            "operation": "create",
            "file_type": "docx",
            "path": docx_path.clone(),
            "markdown": "# Info fixture\n\nbody text for read_mode=info stats"
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Office create failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Office create returned error: {:?}",
        call_result
    );

    let ctx = make_context().await;
    let request: CallToolRequestParams = serde_json::from_value(serde_json::json!({
        "name": "Office",
        "arguments": {
            "operation": "read",
            "file_type": "docx",
            "path": docx_path,
            "read_mode": "info"
        }
    }))
    .unwrap();
    let result = handler.call_tool(request, ctx).await;
    assert!(result.is_ok(), "Office read failed: {:?}", result);
    let call_result = complete(result.unwrap());
    assert!(
        !call_result.is_error.unwrap_or(false),
        "Office read returned error: {:?}",
        call_result
    );
    let content_text = call_result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_default();
    let parsed: serde_json::Value =
        serde_json::from_str(&content_text).expect("read_mode=info should return JSON");
    assert_eq!(parsed["success"], true, "{content_text}");
    assert_eq!(parsed["format"], "info", "{content_text}");
    assert!(parsed["properties"].is_object(), "{content_text}");
    let stats = &parsed["stats"];
    assert_eq!(stats["document_type"], "docx", "{content_text}");
    assert!(
        stats["characters"].as_u64().unwrap_or(0) > 0,
        "stats.characters should be > 0: {content_text}"
    );
    assert_eq!(stats["pages"], serde_json::Value::Null, "{content_text}");
    // D14: `docProps/app.xml` statistics are optional (the generator writes an
    // empty `<Properties/>`), so the DOCX word count comes from the text.
    assert!(
        stats["words"].as_u64().unwrap_or(0) > 0,
        "stats.words should be > 0: {content_text}"
    );
    assert_eq!(stats["sheets"], serde_json::Value::Null, "{content_text}");
    assert!(stats["images"].is_number(), "{content_text}");
}
