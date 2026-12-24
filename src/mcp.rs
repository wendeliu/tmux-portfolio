mod help;
use crate::core::{uid, Shared};
use crate::diagnostics::{failure, lookup};
use axum::Router;
use rmcp::{
    model::*,
    service::RequestContext,
    transport::streamable_http_server::{
        session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ErrorData, RoleServer, ServerHandler,
};
use serde_json::{json, Value};
// 2026-12-22 目的 显式设置 Agent 逻辑会话的空闲期限。
// 思路 用 Duration 传入 rmcp 会话管理器，沿用其管理会话和检测空闲的流程。
use std::{sync::Arc, time::Duration};

// rmcp creates one handler per logical MCP session, independent of TCP connections.
struct Handler {
    core: Shared,
    id: String,
    life: Arc<()>,
}

pub fn router(core: Shared, port: u16) -> Router {
    // 2026-12-22 目的 让发现接口读取同一个后台的 S-RPC 状态。
    // 思路 在构造 MCP Handler 工厂前保留一份共享 Core 引用，供 Linux 发现路由使用。
    #[cfg(target_os = "linux")]
    let discovery_core = core.clone();
    let config = StreamableHttpServerConfig::default()
        .with_stateful_mode(true)
        .with_allowed_hosts([format!("127.0.0.1:{port}"), format!("localhost:{port}")])
        .with_allowed_origins([
            format!("http://127.0.0.1:{port}"),
            format!("http://localhost:{port}"),
        ]);
    // 2026-12-22 目的 给 Agent 留出等待长任务和用户回复的时间。
    // 思路 从 rmcp 默认 LocalSessionManager 开始，只把连续空闲期限设为 3600 秒。
    // 随后把该实例传给实际的 Streamable HTTP 服务，使此路由新建的逻辑会话都使用这一期限。
    // 这个期限控制 MCP 是否还有效，终端闲置关闭和待批请求到期由各自的规则处理。
    let mut sessions = LocalSessionManager::default();
    sessions.session_config.keep_alive = Some(Duration::from_secs(3600));
    let service: StreamableHttpService<Handler, LocalSessionManager> = StreamableHttpService::new(
        move || {
            Ok(Handler {
                core: core.clone(),
                id: uid(),
                life: Arc::new(()),
            })
        },
        Arc::new(sessions),
        config,
    );
    let router = Router::new().nest_service("/api/mcp", service);
    // 2026-12-22 目的 保留应用对 S-RPC 套接字的发现方式。
    // 思路 路由从本服务的 Manager 查找有效监听地址；监听未建立时仍按原响应格式返回空 socket。
    // 应用使用该地址走 Unix 申请协议，HTTP 响应只提供协议版本和套接字位置。
    #[cfg(target_os = "linux")]
    let router = router.route(
        "/api/mcp/srpc",
        axum::routing::get(move || {
            let core = discovery_core.clone();
            async move {
                let socket =
                    core.lock().await.srpc.as_ref().and_then(|manager| {
                        manager.listening_socket().map(std::path::Path::to_owned)
                    });
                axum::Json(json!({"version": 1, "socket": socket}))
            }
        }),
    );
    router
}

const TOOLS:&[(&str,&str,&str)]=&[
    ("relay.help","Agent manual available before approval. Pass {} for quick start or set exactly one field: topic (approval, terminal, files, errors), tool (e.g. shell.exec), error (e.g. SESSION_EXCLUSIVE).","topic? tool? error?"),
    ("shell.open","Request a Bash terminal with purpose and an absolute workspace path. Reuse only matches this workspace. New terminals require approval by a human or the configured AI reviewer. Poll relay.status.","purpose workspace alias? reuse? requestId? cols? rows? mode?"),
    ("shell.attach","Reconnect an owned terminal by alias or sessionId. Set recover=true with sessionId and purpose to request reassignment.","sessionId? alias? recover? purpose?"),
    ("shell.list_sessions","List owned terminals.",""),
    ("shell.close","End an owned terminal and its tasks.","sessionId"),
    ("shell.exec","Submit command text and Enter to the terminal after review. Approval confirms input only. Read shell.capture or shell.recv to determine the result.","sessionId command purpose requestId?"),
    ("shell.send","Request reviewed literal input. Include newline to submit a line.","sessionId data purpose requestId?"),
    ("shell.raw","Request raw input mode with on=true and purpose, or leave with on=false.","sessionId on purpose?"),
    ("shell.signal","Request SIGINT or EOF. SIGTERM and SIGHUP end the terminal.","sessionId signal purpose?"),
    ("shell.recv","Consume complete lines from the control stream.","sessionId waitMs?"),
    ("shell.capture","Read a snapshot of up to 100 lines without advancing recv.","sessionId lines?"),
    ("relay.status","Query own requestId, cancel pending requests, or show connection status including command trust.","requestId? cancel?"),
    ("relay.history","Review this connection's history for a terminal.","sessionId? limit?"),
    ("relay.templates","List active approval exemptions.",""),
    ("relay.targets","List approved workspaces.",""),
    ("relay.redaction","List redaction labels.","target?"),
    ("fs.list","List a workspace directory.","sessionId path offset?"),
    ("fs.stat","Read metadata within a workspace.","sessionId path"),
    ("fs.get","Request a redacted file, up to 8 MiB.","sessionId path purpose maxBytes?"),
    ("fs.put","Request an atomic write up to 8 MiB. Overwrite requires explicit approval.","sessionId path purpose contentBase64 mode? overwrite?"),
    ("fs.mkdir","Request a new directory.","sessionId path purpose"),
    ("fs.rm","Request removal of a file or directory.","sessionId path purpose recursive?"),
    ("fs.upload","Request a new binary file using begin (size, sha256, purpose, path). Then chunk, status or abort with taskId.","sessionId phase path? purpose? size? sha256? taskId? offset? contentBase64? streams? mode? overwrite?"),
    ("fs.download","Request an unredacted file using begin (purpose, path). Then chunk, status or abort with taskId.","sessionId phase path? purpose? taskId? offset? streams?"),
];
fn tools() -> Vec<Tool> {
    TOOLS.iter().map(|&(name,desc,fields)|{
        let mut props=json!({});let mut required=vec![];
        for field in fields.split_whitespace(){
            let key=field.trim_end_matches('?');
            if key==field{required.push(key)}
            props[key]=match key{
                "workspace"=>json!({"type":"string","minLength":1,"pattern":"^/","description":"Canonical absolute project directory on the server. Use the actual project path, not . or ~."}),
                "mode" if name.starts_with("fs.")=>json!({"type":"integer","minimum":0,"maximum":511}),
                "reuse"|"recursive"|"overwrite"|"cancel"|"recover"|"on"=>json!({"type":"boolean"}),
                "waitMs"|"limit"|"cols"|"rows"|"maxBytes"|"streams"|"lines"|"size"|"offset"=>json!({"type":"integer","minimum":0}),
                _=>json!({"type":"string"}),
            }
        }
        let schema=json!({"type":"object","properties":props,"required":required,"additionalProperties":false});
        Tool::new(name,desc,schema.as_object().unwrap().clone())
    }).collect()
}
fn validate(tool: &str, v: &Value) -> Result<(), Value> {
    let t = tools()
        .into_iter()
        .find(|t| t.name == tool)
        .ok_or_else(|| lookup("UNKNOWN_TOOL").unwrap())?;
    let schema = &t.input_schema;
    let invalid = |field: &str, reason: String| {
        let mut err = lookup("INVALID_ARGUMENTS").unwrap();
        if tool == "shell.open" && matches!(field, "workspace" | "target") {
            err["solution"] = json!("shell.open 必须传 workspace，填写服务器上项目目录的规范绝对路径。无法确定时先询问用户。");
        }
        err["field"] = json!(field);
        err["message"] = json!(reason);
        err["help"] = json!({"name":"relay.help","arguments":{"tool":tool}});
        err
    };
    if v.to_string().len() > 12 * 1024 * 1024 {
        return Err(invalid(
            "arguments",
            "参数总量超过 12 MiB，文件请使用 fs.upload 分片传输".into(),
        ));
    }
    for k in schema["required"].as_array().unwrap() {
        let key = k.as_str().unwrap();
        if v[key].is_null()
            || v[key]
                .as_str()
                .is_some_and(|s| s.trim().is_empty() && !matches!(key, "data" | "contentBase64"))
        {
            return Err(invalid(key, format!("缺少必填参数 {key} 或值为空")));
        }
    }
    for (k, value) in v.as_object().unwrap() {
        let expected = schema["properties"][k]["type"].as_str();
        let ty = match expected {
            Some("boolean") if !value.is_boolean() => "布尔值 true 或 false",
            Some("integer") if !value.is_u64() => "非负整数",
            Some("string") if !value.is_string() => "字符串",
            None if tool == "shell.exec" && matches!(k.as_str(), "timeout" | "waitMs") => {
                let mut err = invalid(
                    k,
                    format!("shell.exec 不支持 {k}，命令批准后直接发送到终端"),
                );
                err["solution"]=json!("移除 timeout 和 waitMs。批准后用 shell.capture 或 shell.recv 读取终端并判断结果。");
                return Err(err);
            }
            None if tool == "shell.open" && k == "target" => {
                return Err(invalid(
                    "target",
                    "shell.open 不支持 target，请使用 workspace".into(),
                ))
            }
            None => {
                return Err(invalid(
                    "arguments",
                    "包含未定义的参数，请仅使用 inputSchema.properties 列出的字段".into(),
                ))
            }
            _ => continue,
        };
        return Err(invalid(k, format!("参数 {k} 应为{ty}")));
    }
    let mut required = Vec::new();
    match tool {
        "shell.attach" if v["recover"] == true => required.extend(["sessionId", "purpose"]),
        "shell.attach" if v["alias"].is_null() => required.push("sessionId"),
        "relay.status" if v["cancel"] == true => required.push("requestId"),
        "shell.raw" if v["on"] == true => required.push("purpose"),
        "fs.upload" | "fs.download" => match v["phase"].as_str() {
            Some("begin") => {
                required.extend(["path", "purpose"]);
                if tool == "fs.upload" {
                    required.extend(["size", "sha256"])
                }
            }
            Some("chunk") => {
                required.extend(["taskId", "offset"]);
                if tool == "fs.upload" {
                    required.push("contentBase64")
                }
            }
            Some("abort" | "status") => required.push("taskId"),
            _ => return Err(lookup("INVALID_PHASE").unwrap()),
        },
        _ => {}
    }
    for key in required {
        if v[key].is_null()
            || v[key]
                .as_str()
                .is_some_and(|s| s.trim().is_empty() && key != "contentBase64")
        {
            return Err(invalid(key, format!("当前操作需要参数 {key}")));
        }
    }
    Ok(())
}
impl ServerHandler for Handler {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")).with_title(crate::NAME))
            .with_instructions(r#"Call relay.help with {} anytime for the Agent manual, {"tool":"shell.exec"} for examples or {"error":"SESSION_EXCLUSIVE"} for fixes. Local tmux. shell.open requires purpose and workspace (absolute project directory on the server). Ask the user if the project path is unknown. Every creation requires approval. The configured AI reviewer can decide any pending request. Blocked requests are never sent for approval. Commands follow the configured policy. For pending results call relay.status with requestId on this same MCP session. After approval read shell.capture or shell.recv to determine command results. Never resubmit to poll."#)
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        if let Err(err) = validate(&request.name, &args) {
            return Ok(CallToolResult::structured_error(err));
        }
        if request.name == "relay.help" {
            return Ok(match help::query(&args) {
                Ok(v) => CallToolResult::structured(v),
                Err(e) => CallToolResult::structured_error(e),
            });
        }
        let peer = context.peer.peer_info();
        let name = peer
            .as_ref()
            .map(|p| p.client_info.name.as_str())
            .unwrap_or("unknown");
        let mut core = self.core.lock().await;
        let wait = args["waitMs"].as_u64().unwrap_or(0).min(60000);
        let mut result = match core.register(&self.id, name, Arc::downgrade(&self.life)) {
            Ok(()) => core.call(&self.id, &request.name, args.clone()).await,
            Err(e) => Err(e),
        };
        drop(core);
        let until = std::time::Instant::now() + std::time::Duration::from_millis(wait);
        while std::time::Instant::now() < until {
            let Ok(ref value) = result else { break };
            if request.name != "shell.recv" || value["output"] != "" || value["truncated"] == true {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            result = self
                .core
                .lock()
                .await
                .call(&self.id, "shell.recv", args.clone())
                .await;
        }
        Ok(match result {
            Ok(v) => CallToolResult::structured(v),
            Err(e) => CallToolResult::structured_error(failure(&e)),
        })
    }
}
