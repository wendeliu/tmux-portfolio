// Only publish fixed, reviewed text. Underlying errors may include paths or inputs.
use serde_json::{json, Value};

const CATALOG: &[(&str, &str, &str)] = &[
    (
        "TIMEOUT",
        "等待命令结果超时，命令可能仍在运行",
        "用原 requestId 继续轮询，勿重复执行",
    ),
    (
        "TRACKING_ERROR",
        "无法确认命令退出状态",
        "查看 shell.capture 和 relay.history，先核对副作用",
    ),
    (
        "DENIED",
        "本次申请未获批准",
        "停止操作并向用户确认，不要自动重提",
    ),
    (
        "TAKEN_OVER",
        "人工接管已取消原申请",
        "等待用户分离后确认任务仍有必要再申请",
    ),
    (
        "REVOKED",
        "原终端授权已撤销",
        "停止操作，需要恢复时请用户重新批准",
    ),
    (
        "INVALID_ARGUMENTS",
        "调用参数不符合工具定义",
        "按字段提示修正参数，用 relay.help 查询必填项和示例",
    ),
    (
        "MISSING_ARGUMENT",
        "必要参数缺失或为空",
        "检查当前操作阶段的必填参数，字符串不能全为空白",
    ),
    (
        "UNKNOWN_TOOL",
        "工具未注册",
        "通过 tools/list 或 relay.help 获取当前工具清单",
    ),
    (
        "UNKNOWN_TOPIC",
        "帮助主题不存在",
        "调用 relay.help 并传入空对象，查看主题、工具和错误码入口",
    ),
    (
        "INVALID_PURPOSE",
        "用途包含控制字符或超过 500 字符",
        "用单行文字简述本次操作目的",
    ),
    (
        "INVALID_ALIAS",
        "别名无效",
        "使用 1–48 字节的字母、数字、短横线、下划线或点",
    ),
    (
        "ALIAS_TAKEN",
        "别名已被占用",
        "检查 shell.list_sessions，复用自己的终端或另取别名",
    ),
    (
        "INVALID_DIMENSIONS",
        "终端尺寸超出范围",
        "cols 和 rows 使用 2–1000 的整数或省略",
    ),
    (
        "INVALID_WORKSPACE",
        "工作区路径无效或不可用",
        "使用存在的规范绝对目录，或省略 workspace 由审批人选择",
    ),
    (
        "SELECT_WORKSPACE",
        "尚未指定工作区",
        "在审批窗口选择本机目录后再批准",
    ),
    (
        "AMBIGUOUS_WORKSPACE",
        "同时指定了 target 和 workspace",
        "仅保留其中一个",
    ),
    (
        "WORKSPACE_CHANGED",
        "工作区目录身份已改变",
        "暂停文件操作，请用户核实目录并重新批准终端",
    ),
    (
        "SESSION_LIMIT",
        "已达终端配额",
        "复用已有终端或请用户检查空闲终端和配额",
    ),
    (
        "SESSION_BUSY",
        "终端正忙或处于直发模式",
        "查询 relay.status，等待当前任务完成或在合适时退出 raw 模式",
    ),
    (
        "SESSION_EXCLUSIVE",
        "人工可写连接正在接管终端",
        "暂停写入，等待所有可写客户端分离后核实状态",
    ),
    (
        "SESSION_GONE",
        "原终端已退出或无法确认",
        "刷新 shell.list_sessions，确需新终端时提交 shell.open",
    ),
    (
        "NOT_AUTHORIZED",
        "当前 MCP 接入没有获批终端",
        "调用 shell.open 提交 purpose，等待人工批准后再操作",
    ),
    (
        "NOT_OWNED",
        "当前接入未持有该终端",
        "仅使用 shell.list_sessions 返回的 sessionId",
    ),
    (
        "NOT_AVAILABLE",
        "终端不可重新绑定",
        "请用户确认终端是否存活且可授权，个人终端不可认领",
    ),
    (
        "NOT_FOUND",
        "编号不存在、已失效或当前接入不可见",
        "核对 requestId、sessionId 或 taskId，使用原 MCP 连接查询",
    ),
    (
        "AGENT_DISCONNECTED",
        "MCP 逻辑接入已失效",
        "重新初始化 MCP，需要恢复时用 shell.attach 申请人工授权",
    ),
    (
        "HUMAN_REQUIRED",
        "此操作需要人工授权",
        "等待本机用户审批，保持原连接并轮询 relay.status",
    ),
    (
        "NOT_PENDING",
        "请求已处理或不能取消",
        "不带 cancel 查询 relay.status，勿重复审批或重发",
    ),
    (
        "EXPIRED",
        "请求已过期",
        "先确认执行状态，仍有需要时重新申请",
    ),
    (
        "QUEUE_FULL",
        "当前接入或服务的请求数量已达上限",
        "停止新提交，查询已有请求，等待完成或过期",
    ),
    (
        "REQUEST_CONFLICT",
        "同一请求编号对应不同参数",
        "重试需保持原参数，新任务使用新编号",
    ),
    (
        "BLACKLISTED",
        "操作命中拒绝规则",
        "停止执行，请用户检查工作区策略或模拟风险，勿变形重试",
    ),
    (
        "DISABLED",
        "工作区或操作已停用",
        "请用户检查工作区启用状态与禁用工具",
    ),
    (
        "POLICY_CHANGED",
        "审批期间策略已更新",
        "核对最新策略和原请求结果，必要时重新申请",
    ),
    (
        "MODE_CHANGED",
        "终端输入模式已改变",
        "确认当前模式，重新核实输入内容后再提交",
    ),
    (
        "INVALID_COMMAND",
        "命令超过 16384 字节或包含非法控制字符",
        "缩短脚本，仅保留换行及制表符等允许的字符",
    ),
    (
        "INVALID_INPUT",
        "输入为空、过长或含不支持的控制字符",
        "send 每次最多 4096 字节，普通模式仅允许换行控制符，总长不超过 16384 字节",
    ),
    (
        "LINE_TOO_LONG",
        "未提交的输入累计超过 16384 字节",
        "检查已有缓冲，避免继续追加，改用较短的独立命令",
    ),
    (
        "INVALID_TIMEOUT",
        "命令等待时间无效",
        "timeout 采用 1–600 的整数秒，waitMs 使用毫秒",
    ),
    (
        "INVALID_MODE",
        "终端模式或文件权限无效",
        "shell.open 仅支持 normal，shell.raw 传布尔值 on，文件 mode 使用整数 0–511",
    ),
    (
        "UNSUPPORTED_SIGNAL",
        "信号不受支持",
        "仅使用 SIGINT、EOF、SIGTERM 或 SIGHUP，后两种会结束会话",
    ),
    (
        "INVALID_PATH",
        "路径越界、含链接、跨挂载点或目标类型不允许",
        "使用工作区内的真实相对路径，避免 .. 和符号链接",
    ),
    (
        "NOT_REGULAR",
        "目标不是普通文件",
        "用 fs.stat 检查类型，目录使用 fs.list",
    ),
    (
        "FILE_MISSING",
        "目标或上级目录不存在",
        "用 fs.list 检查路径和文件名",
    ),
    (
        "FILE_EXISTS",
        "目标文件已存在",
        "另选文件名，确需覆盖时明确传 overwrite 为 true 并申请批准",
    ),
    (
        "PERMISSION_DENIED",
        "本机系统拒绝访问",
        "请用户检查文件和父目录权限",
    ),
    (
        "DIR_NOT_EMPTY",
        "目录包含其他文件",
        "先列出并核实内容，确需递归删除时单独申请批准",
    ),
    (
        "NO_SPACE",
        "磁盘空间不足",
        "请用户检查可用空间后核实传输状态",
    ),
    (
        "INVALID_BASE64",
        "文件内容不是有效 Base64",
        "用标准 Base64 编码原始字节，保留填充，去掉前缀和换行",
    ),
    (
        "TOO_LARGE",
        "文件超过读取上限",
        "核对 maxBytes，超过 8 MiB 时申请 fs.download 原始文件传输",
    ),
    (
        "CHUNK_TOO_LARGE",
        "解码后数据过大",
        "fs.put 限 8 MiB，upload 分块最多 128 KiB",
    ),
    (
        "TASK_LIMIT",
        "传输任务数达到上限",
        "完成或取消已有任务，等待空闲任务释放",
    ),
    (
        "INVALID_PHASE",
        "传输阶段无效",
        "phase 使用 begin、chunk、status 或 abort",
    ),
    (
        "INVALID_SIZE",
        "上传大小无效",
        "size 填写文件的实际字节数，使用非负整数",
    ),
    ("INVALID_STREAMS", "传输窗口无效", "streams 使用 1–8 的整数"),
    (
        "INVALID_HASH",
        "SHA-256 格式无效",
        "上传 begin 需传原始文件的 64 位十六进制 sha256",
    ),
    (
        "SIZE_MISMATCH",
        "分片为空或超出声明的总大小",
        "重新核对原始字节数、offset 和剩余长度",
    ),
    (
        "OFFSET_MISMATCH",
        "分片偏移量缺失或超出范围",
        "用同一工具的 status 查询 offset，以字节为单位续传",
    ),
    (
        "WINDOW_FULL",
        "乱序分片超出窗口",
        "先查询 status，优先传输从 offset 开始的缺口",
    ),
    (
        "CHUNK_CONFLICT",
        "分片重叠或重试内容不一致",
        "检查 ranges，重试相同区间需保持相同字节",
    ),
    (
        "CHECKSUM_MISMATCH",
        "上传内容校验失败，未提交目标",
        "重新计算原文件 SHA-256，核实源文件后重新申请传输",
    ),
    (
        "SOURCE_CHANGED",
        "下载期间源文件已变化",
        "丢弃不完整副本，确认文件稳定后重新申请下载",
    ),
    (
        "STAGING_CHANGED",
        "上传临时文件发生变化",
        "停止传输并请用户检查工作区",
    ),
    (
        "SOCKET_CHANGED",
        "tmux 套接字身份改变",
        "停止操作，请用户执行 tmux-portfolio health 核实实例",
    ),
    (
        "CONTROL_FAILED",
        "tmux 控制通道启动失败",
        "检查 tmux 版本和服务健康状态",
    ),
    (
        "CONTROL_LOST",
        "控制通道已断开",
        "用 shell.capture 检查快照，请用户核实会话状态",
    ),
    (
        "CLIENT_UNKNOWN",
        "无法确认 tmux 客户端状态",
        "暂停写入，请用户检查客户端和 tmux 版本",
    ),
    (
        "TMUX_FAILED",
        "tmux 操作失败",
        "请用户执行 tmux-portfolio health 并核实终端是否存在",
    ),
    (
        "ROLLBACK_FAILED",
        "创建失败且未能完成清理",
        "暂停重试，请用户检查私有 tmux 实例和审计",
    ),
    ("STOPPING", "服务正在停止", "等待服务恢复后重新初始化 MCP"),
    (
        "INVALID_QUERY",
        "查询类型无效",
        "使用 commands、sessions、audit、frames 或 ai",
    ),
    (
        "INVALID_BATCH",
        "批量操作或数量无效",
        "检查操作名称和编号列表，分批提交",
    ),
    (
        "NOT_CLOSED",
        "会话仍在运行或没有可清理的历史",
        "只清理已经关闭的会话",
    ),
    (
        "TEST_PENDING",
        "已有模型测试等待处理",
        "等待测试完成并查看 ai status",
    ),
    (
        "UNKNOWN_ACTION",
        "管理操作不存在",
        "用 tmux-portfolio --help 查看管理命令",
    ),
    (
        "OPERATION_FAILED",
        "本机执行失败，详细原因未公开",
        "先核实是否产生副作用，请用户查看管理端错误、审计和 tmux-portfolio health",
    ),
];
pub fn codes() -> Vec<&'static str> {
    CATALOG.iter().map(|r| r.0).collect()
}
pub fn lookup(code: &str) -> Option<Value> {
    CATALOG.iter().find(|r| r.0 == code).map(
        |(code, message, solution)| json!({"error":code,"message":message,"solution":solution}),
    )
}
pub fn failure(e: &anyhow::Error) -> Value {
    if let Some(v) = lookup(&e.to_string()) {
        return v;
    }
    let errno = e
        .downcast_ref::<rustix::io::Errno>()
        .map(|n| n.raw_os_error())
        .or_else(|| {
            e.downcast_ref::<std::io::Error>()
                .and_then(|n| n.raw_os_error())
        });
    let code = match errno {
        Some(2 | 20) => "FILE_MISSING",
        Some(17) => "FILE_EXISTS",
        Some(1 | 13) => "PERMISSION_DENIED",
        Some(18 | 40 | 21) => "INVALID_PATH",
        Some(39) => "DIR_NOT_EMPTY",
        Some(28) => "NO_SPACE",
        _ => "OPERATION_FAILED",
    };
    lookup(code).unwrap()
}

pub fn failed(e: &anyhow::Error) -> Value {
    let mut v = failure(e);
    v["status"] = json!("failed");
    v
}
pub fn explain_status(v: &mut Value) {
    if v.get("message").is_some() {
        return;
    }
    let code = match v["status"].as_str() {
        Some("timeout") => "TIMEOUT",
        Some("tracking_error") => "TRACKING_ERROR",
        Some("denied") => "DENIED",
        Some("expired") => "EXPIRED",
        Some("policy_changed") => "POLICY_CHANGED",
        Some("taken_over") => "TAKEN_OVER",
        Some("unavailable") => "NOT_AVAILABLE",
        Some("revoked") => "REVOKED",
        Some("failed") => "OPERATION_FAILED",
        _ => return,
    };
    let d = lookup(code).unwrap();
    v["message"] = d["message"].clone();
    v["solution"] = d["solution"].clone();
}
