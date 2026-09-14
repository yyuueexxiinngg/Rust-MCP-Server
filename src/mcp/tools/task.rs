use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TaskParams {
    #[schemars(description = "Operation: create, list, get, update, delete")]
    pub operation: String,
    #[schemars(description = "Task title (required for create, max 200 chars)")]
    pub title: Option<String>,
    #[schemars(description = "Task description (optional, max 5000 chars)")]
    pub description: Option<String>,
    #[schemars(description = "Task priority: low, medium, high (default: medium)")]
    pub priority: Option<String>,
    #[schemars(description = "Tags for the task (optional, max 5 tags, each max 50 chars)")]
    pub tags: Option<Vec<String>>,
    #[schemars(description = "Task ID (required for get, update, delete)")]
    pub id: Option<u64>,
    #[schemars(description = "Filter by status: pending, in_progress, completed")]
    pub status: Option<String>,
    #[schemars(description = "Filter by priority: low, medium, high")]
    pub priority_filter: Option<String>,
    #[schemars(description = "Filter by tag")]
    pub tag_filter: Option<String>,
    #[schemars(description = "Maximum number of tasks to return")]
    pub limit: Option<usize>,
    #[schemars(description = "New status: pending, in_progress, completed")]
    pub new_status: Option<String>,
    #[schemars(description = "New title (max 200 chars)")]
    pub new_title: Option<String>,
    #[schemars(description = "New description (max 5000 chars)")]
    pub new_description: Option<String>,
    #[schemars(description = "New priority: low, medium, high")]
    pub new_priority: Option<String>,
    #[schemars(description = "Tags to add to the task")]
    pub add_tags: Option<Vec<String>>,
    #[schemars(description = "Tags to remove from the task")]
    pub remove_tags: Option<Vec<String>>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TaskListOutput {
    tasks: Vec<crate::mcp::state::Task>,
    total_count: usize,
}

#[derive(Debug, Serialize, Deserialize)]
struct TaskDeleteOutput {
    deleted: bool,
    id: u64,
}

/// Validate a tag list against the documented limits (max 5 tags, each max 50
/// characters).
///
/// D-05: the storage layer used to silently drop the overflow (a 6th tag, a tag
/// longer than 50 characters, an empty tag), so `create` returned fewer tags
/// than the caller asked for with no warning. Validation now happens before the
/// write, right next to the title/description checks.
fn validate_tags(tags: &[String], field: &str) -> Result<(), String> {
    use crate::mcp::state::ServerState;
    if tags.len() > ServerState::TASK_MAX_TAGS {
        return Err(format!(
            "{} must contain at most {} tags (got {}).",
            field,
            ServerState::TASK_MAX_TAGS,
            tags.len()
        ));
    }
    for (idx, tag) in tags.iter().enumerate() {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            return Err(format!("{}[{}] must not be empty.", field, idx));
        }
        if trimmed.chars().count() > ServerState::TASK_MAX_TAG_LEN {
            return Err(format!(
                "{}[{}] exceeds the maximum tag length of {} characters.",
                field,
                idx,
                ServerState::TASK_MAX_TAG_LEN
            ));
        }
    }
    Ok(())
}

pub async fn task(
    params: Parameters<TaskParams>,
    state: Arc<crate::mcp::state::ServerState>,
) -> Result<CallToolResult, String> {
    let p = params.0;
    let operation = p.operation.to_lowercase();

    match operation.as_str() {
        "create" => {
            let title = p.title.ok_or("title is required for create operation")?;
            if title.chars().count() > 200 {
                return Err("title exceeds maximum length of 200 characters".to_string());
            }
            let description = p.description.unwrap_or_default();
            if description.chars().count() > 5000 {
                return Err("description exceeds maximum length of 5000 characters".to_string());
            }
            let priority = p.priority.unwrap_or_else(|| "medium".to_string());
            let tags = p.tags.unwrap_or_default();
            validate_tags(&tags, "tags")?;
            let task = state
                .task_create(title, description, priority, tags)
                .await?;
            let json = serde_json::to_string_pretty(&task).map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(json),
            ]))
        }
        "list" => {
            let status_filter = p.status;
            let priority_filter = p.priority_filter;
            let tag_filter = p.tag_filter;
            let (mut tasks, total) = state
                .task_list(status_filter, priority_filter, tag_filter, None)
                .await;
            if let Some(lim) = p.limit {
                tasks.truncate(lim);
            }
            let output = TaskListOutput {
                tasks,
                total_count: total,
            };
            let json = serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(json),
            ]))
        }
        "get" => {
            let id = p.id.ok_or("id is required for get operation")?;
            let task = state
                .task_read(id)
                .await
                .ok_or_else(|| format!("Task {} not found", id))?;
            let json = serde_json::to_string_pretty(&task).map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(json),
            ]))
        }
        "update" => {
            let id = p.id.ok_or("id is required for update operation")?;
            if let Some(ref t) = p.new_title {
                if t.chars().count() > 200 {
                    return Err("new_title exceeds maximum length of 200 characters".to_string());
                }
            }
            if let Some(ref d) = p.new_description {
                if d.chars().count() > 5000 {
                    return Err(
                        "new_description exceeds maximum length of 5000 characters".to_string()
                    );
                }
            }
            // Compute merged tags from current task + add_tags - remove_tags.
            //
            // D-04: removals are applied **first**. The historical order
            // (add while the list was full, then remove) dropped every tag added
            // in the same call once the task already held 5 tags.
            let mut tags = p.tags;
            if tags.is_none() && (p.add_tags.is_some() || p.remove_tags.is_some()) {
                let current = state
                    .task_read(id)
                    .await
                    .ok_or_else(|| format!("Task {} not found", id))?;
                let mut merged = current.tags;
                if let Some(remove) = p.remove_tags {
                    merged.retain(|t| !remove.iter().any(|r| r == t));
                }
                if let Some(add) = p.add_tags {
                    for tag in add {
                        let tag = tag.trim().to_string();
                        if tag.is_empty() {
                            return Err("add_tags entries must not be empty.".to_string());
                        }
                        if tag.chars().count() > crate::mcp::state::ServerState::TASK_MAX_TAG_LEN {
                            return Err(format!(
                                "add_tags entry '{}' exceeds the maximum tag length of {} characters.",
                                tag,
                                crate::mcp::state::ServerState::TASK_MAX_TAG_LEN
                            ));
                        }
                        if merged.iter().any(|t| t == &tag) {
                            continue;
                        }
                        // D-04: an overflow is reported instead of dropped.
                        if merged.len() >= crate::mcp::state::ServerState::TASK_MAX_TAGS {
                            return Err(format!(
                                "Cannot add tag '{}': the task already has the maximum of {} tags. Remove a tag first.",
                                tag,
                                crate::mcp::state::ServerState::TASK_MAX_TAGS
                            ));
                        }
                        merged.push(tag);
                    }
                }
                tags = Some(merged);
            } else if let Some(full) = tags.as_ref() {
                validate_tags(full, "tags")?;
            }
            let req = crate::mcp::state::TaskUpdateRequest {
                title: p.new_title,
                description: p.new_description,
                status: p.new_status,
                priority: p.new_priority,
                due_date: None,
                assignee: None,
                tags,
            };
            let task = state.task_update(id, req).await?;
            let json = serde_json::to_string_pretty(&task).map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(json),
            ]))
        }
        "delete" => {
            let id = p.id.ok_or("id is required for delete operation")?;
            state.task_delete(id).await?;
            let output = TaskDeleteOutput { deleted: true, id };
            let json = serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?;
            Ok(CallToolResult::success(vec![
                rmcp::model::ContentBlock::text(json),
            ]))
        }
        _ => Err(format!(
            "Unknown operation: '{}'. Must be one of: create, list, get, update, delete",
            p.operation
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::mcp::state::ServerState;
    use rmcp::handler::server::wrapper::Parameters;

    #[tokio::test]
    async fn test_task_create() {
        let state = ServerState::new(AppConfig::create_test_config());

        let params = TaskParams {
            operation: "create".to_string(),
            title: Some("Test Task".to_string()),
            description: Some("A test description".to_string()),
            priority: Some("high".to_string()),
            tags: Some(vec!["rust".to_string(), "testing".to_string()]),
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };

        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());

        let call_result = result.unwrap();
        let json = call_result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap();
        let created: crate::mcp::state::Task = serde_json::from_str(&json.text).unwrap();
        assert!(created.id > 0);
        assert_eq!(created.title, "Test Task");
        assert_eq!(created.description, "A test description");
        assert_eq!(created.priority, "high");
        assert_eq!(created.status, "pending");
        assert!(created.tags.contains(&"rust".to_string()));
        assert!(created.tags.contains(&"testing".to_string()));
    }

    #[tokio::test]
    async fn test_task_get() {
        let state = ServerState::new(AppConfig::create_test_config());
        let created = state
            .task_create(
                "Get Test".to_string(),
                "Description for get".to_string(),
                "low".to_string(),
                vec!["backend".to_string()],
            )
            .await
            .unwrap();

        let params = TaskParams {
            operation: "get".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: Some(created.id),
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };

        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());

        let call_result = result.unwrap();
        let json = call_result
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap();
        let fetched: crate::mcp::state::Task = serde_json::from_str(&json.text).unwrap();
        assert_eq!(fetched.id, created.id);
        assert_eq!(fetched.title, "Get Test");
        assert_eq!(fetched.description, "Description for get");
        assert_eq!(fetched.priority, "low");
        assert_eq!(fetched.status, "pending");
        assert!(fetched.tags.contains(&"backend".to_string()));
    }

    #[tokio::test]
    async fn test_task_list() {
        let state = ServerState::new(AppConfig::create_test_config());

        let t1 = state
            .task_create(
                "Task 1".to_string(),
                "Desc 1".to_string(),
                "medium".to_string(),
                vec![],
            )
            .await
            .unwrap();
        let t2 = state
            .task_create(
                "Task 2".to_string(),
                "Desc 2".to_string(),
                "high".to_string(),
                vec![],
            )
            .await
            .unwrap();
        let t3 = state
            .task_create(
                "Task 3".to_string(),
                "Desc 3".to_string(),
                "low".to_string(),
                vec![],
            )
            .await
            .unwrap();
        state
            .task_update(
                t2.id,
                crate::mcp::state::TaskUpdateRequest {
                    title: None,
                    description: None,
                    status: Some("in_progress".to_string()),
                    priority: None,
                    due_date: None,
                    assignee: None,
                    tags: None,
                },
            )
            .await
            .unwrap();
        state
            .task_update(
                t3.id,
                crate::mcp::state::TaskUpdateRequest {
                    title: None,
                    description: None,
                    status: Some("completed".to_string()),
                    priority: None,
                    due_date: None,
                    assignee: None,
                    tags: None,
                },
            )
            .await
            .unwrap();

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 3);
        assert_eq!(output.tasks.len(), 3);

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: Some("pending".to_string()),
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 1);
        assert_eq!(output.tasks[0].status, "pending");
        assert_eq!(output.tasks[0].id, t1.id);

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: Some("completed".to_string()),
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 1);
        assert_eq!(output.tasks[0].status, "completed");
    }

    #[tokio::test]
    async fn test_task_list_filters() {
        let state = ServerState::new(AppConfig::create_test_config());

        state
            .task_create(
                "High Task".to_string(),
                "Desc".to_string(),
                "high".to_string(),
                vec!["urgent".to_string()],
            )
            .await
            .unwrap();
        state
            .task_create(
                "Low Task".to_string(),
                "Desc".to_string(),
                "low".to_string(),
                vec!["backlog".to_string()],
            )
            .await
            .unwrap();
        state
            .task_create(
                "Rust Task".to_string(),
                "Desc".to_string(),
                "medium".to_string(),
                vec!["rust".to_string()],
            )
            .await
            .unwrap();

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: Some("high".to_string()),
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 1);
        assert_eq!(output.tasks[0].priority, "high");
        assert_eq!(output.tasks[0].title, "High Task");

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: Some("rust".to_string()),
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 1);
        assert_eq!(output.tasks[0].title, "Rust Task");

        let params = TaskParams {
            operation: "list".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: Some("nonexistent".to_string()),
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let output: super::TaskListOutput = serde_json::from_str(&json).unwrap();
        assert_eq!(output.total_count, 0);
    }

    #[tokio::test]
    async fn test_task_update() {
        let state = ServerState::new(AppConfig::create_test_config());
        let created = state
            .task_create(
                "Original".to_string(),
                "Original desc".to_string(),
                "low".to_string(),
                vec!["tag1".to_string()],
            )
            .await
            .unwrap();

        let params = TaskParams {
            operation: "update".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: Some(created.id),
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: Some("in_progress".to_string()),
            new_title: Some("Updated Title".to_string()),
            new_description: None,
            new_priority: Some("high".to_string()),
            add_tags: Some(vec!["tag2".to_string()]),
            remove_tags: None,
        };

        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let updated: crate::mcp::state::Task = serde_json::from_str(&json).unwrap();
        assert_eq!(updated.id, created.id);
        assert_eq!(updated.title, "Updated Title");
        assert_eq!(updated.status, "in_progress");
        assert_eq!(updated.priority, "high");
        assert!(updated.tags.contains(&"tag1".to_string()));
        assert!(updated.tags.contains(&"tag2".to_string()));

        let fetched = state.tasks.get(&created.id).unwrap().clone();
        assert_eq!(fetched.title, "Updated Title");
        assert_eq!(fetched.status, "in_progress");
    }

    #[tokio::test]
    async fn test_task_delete() {
        let state = ServerState::new(AppConfig::create_test_config());
        let created = state
            .task_create(
                "Delete Me".to_string(),
                "To be deleted".to_string(),
                "medium".to_string(),
                vec![],
            )
            .await
            .unwrap();

        let params = TaskParams {
            operation: "delete".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: Some(created.id),
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_ok());
        let json = result
            .unwrap()
            .content
            .first()
            .and_then(|c| c.as_text())
            .unwrap()
            .text
            .clone();
        let del_output: super::TaskDeleteOutput = serde_json::from_str(&json).unwrap();
        assert!(del_output.deleted);
        assert_eq!(del_output.id, created.id);

        let params = TaskParams {
            operation: "get".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: Some(created.id),
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state.clone()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    #[tokio::test]
    async fn test_task_invalid_operation() {
        let state = ServerState::new(AppConfig::create_test_config());

        let params = TaskParams {
            operation: "invalid_op".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state).await;
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.contains("Unknown operation"));
        assert!(err.contains("invalid_op"));
    }

    #[tokio::test]
    async fn test_task_get_nonexistent() {
        let state = ServerState::new(AppConfig::create_test_config());

        let params = TaskParams {
            operation: "get".to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: Some(99999),
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        };
        let result = task(Parameters(params), state).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not found"));
    }

    /// Build params with only the fields a test cares about set.
    fn params(operation: &str) -> TaskParams {
        TaskParams {
            operation: operation.to_string(),
            title: None,
            description: None,
            priority: None,
            tags: None,
            id: None,
            status: None,
            priority_filter: None,
            tag_filter: None,
            limit: None,
            new_status: None,
            new_title: None,
            new_description: None,
            new_priority: None,
            add_tags: None,
            remove_tags: None,
        }
    }

    async fn task_json(state: &Arc<ServerState>, params: TaskParams) -> serde_json::Value {
        let result = task(Parameters(params), state.clone())
            .await
            .expect("task call must succeed");
        let text = result.content[0].as_text().unwrap().text.clone();
        serde_json::from_str(&text).expect("task JSON")
    }

    /// D-05: an over-limit tag list is an explicit error instead of a silent
    /// truncation, and the storage layer keeps every accepted tag.
    #[tokio::test]
    async fn d05_task_create_over_limit_tags_error() {
        let state = ServerState::new(AppConfig::create_test_config());

        // 6 tags: explicit error naming the limit.
        let mut p = params("create");
        p.title = Some("six tags".to_string());
        p.tags = Some(vec![
            "t1".to_string(),
            "t2".to_string(),
            "t3".to_string(),
            "t4".to_string(),
            "t5".to_string(),
            "t6".to_string(),
        ]);
        let err = task(Parameters(p), state.clone()).await.unwrap_err();
        assert!(err.contains("at most 5 tags"), "{}", err);
        assert!(err.contains("got 6"), "{}", err);

        // A 51-character tag: explicit error.
        let mut p = params("create");
        p.title = Some("long tag".to_string());
        p.tags = Some(vec!["a".repeat(51)]);
        let err = task(Parameters(p), state.clone()).await.unwrap_err();
        assert!(err.contains("maximum tag length of 50"), "{}", err);

        // An empty tag: explicit error.
        let mut p = params("create");
        p.title = Some("empty tag".to_string());
        p.tags = Some(vec!["ok".to_string(), "  ".to_string()]);
        let err = task(Parameters(p), state.clone()).await.unwrap_err();
        assert!(err.contains("must not be empty"), "{}", err);

        // The exactly-at-limit list is accepted intact (5 tags, 50 chars each).
        let mut p = params("create");
        p.title = Some("at limit".to_string());
        p.tags = Some(vec![
            "b".repeat(50),
            "tag2".to_string(),
            "tag3".to_string(),
            "tag4".to_string(),
            "tag5".to_string(),
        ]);
        let created = task_json(&state, p).await;
        assert_eq!(created["tags"].as_array().unwrap().len(), 5, "{}", created);
        assert_eq!(created["tags"][0].as_str().unwrap().len(), 50);
    }

    /// D-04: `add_tags` + `remove_tags` in one call must apply the removal
    /// first (swapping a tag on a full task kept the new tag), and a genuine
    /// overflow is reported instead of dropped.
    #[tokio::test]
    async fn d04_task_update_add_remove_tags_order_and_overflow() {
        let state = ServerState::new(AppConfig::create_test_config());

        let mut p = params("create");
        p.title = Some("full tag task".to_string());
        p.tags = Some(vec![
            "alpha".to_string(),
            "beta".to_string(),
            "gamma".to_string(),
            "delta".to_string(),
            "epsilon".to_string(),
        ]);
        let created = task_json(&state, p).await;
        let id = created["id"].as_u64().unwrap();

        // Swap: 5 tags + add "zeta" - remove "alpha" → 5 tags including zeta.
        let mut p = params("update");
        p.id = Some(id);
        p.add_tags = Some(vec!["zeta".to_string()]);
        p.remove_tags = Some(vec!["alpha".to_string()]);
        let updated = task_json(&state, p).await;
        let tags: Vec<String> = updated["tags"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        assert_eq!(tags.len(), 5, "{:?}", tags);
        assert!(tags.contains(&"zeta".to_string()), "{:?}", tags);
        assert!(!tags.contains(&"alpha".to_string()), "{:?}", tags);

        // Adding without room: explicit error, tags unchanged.
        let mut p = params("update");
        p.id = Some(id);
        p.add_tags = Some(vec!["omega".to_string()]);
        let err = task(Parameters(p), state.clone()).await.unwrap_err();
        assert!(err.contains("maximum of 5 tags"), "{}", err);

        let mut p = params("get");
        p.id = Some(id);
        let after = task_json(&state, p).await;
        assert_eq!(after["tags"].as_array().unwrap().len(), 5, "{}", after);
        assert!(!after["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t == "omega"));

        // Full replacement is validated too.
        let mut p = params("update");
        p.id = Some(id);
        p.tags = Some(vec!["x".repeat(51)]);
        let err = task(Parameters(p), state.clone()).await.unwrap_err();
        assert!(err.contains("maximum tag length of 50"), "{}", err);
    }
}
