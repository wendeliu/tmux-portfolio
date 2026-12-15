use super::Language;

impl Language {
    pub(super) fn pick<T>(self, zh: T, en: T) -> T {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    pub(super) fn error(self, e: &anyhow::Error) -> String {
        if self == Self::Zh {
            return format!("{e:#}");
        }
        e.chain().map(|cause| {
            let raw = cause.to_string();
            if let Some(cmd) = raw.strip_prefix("请在已有终端运行 ") {
                return format!("Run this in an existing terminal window  {cmd}");
            }
            let (code, hint) = raw.rsplit_once(" · ").unwrap_or((&raw, ""));
            let advice = match code {
                "INVALID_WORKSPACE" => "Use an existing, canonical absolute project directory.",
                "WORKSPACE_CHANGED" => "Verify the original directory. Ask the agent to submit a new request if the path has changed.",
                "ALIAS_TAKEN" => "Choose a different terminal name.",
                "SESSION_LIMIT" => "Close an unused session or raise the session limit in Policies.",
                "MODE_CHANGED" => "Check the current raw mode before sending more input.",
                "SESSION_EXCLUSIVE" => "Detach the writable tmux client before trying again.",
                "SESSION_GONE" | "NOT_FOUND" => "Refresh the list. The session or request may have ended.",
                "NOT_PENDING" | "EXPIRED" => "The request is no longer pending. Check its status before submitting another.",
                "INVALID_ARGUMENTS" if hint.contains("2 MiB") => "Reduce the request size to 2 MiB or less.",
                "INVALID_ARGUMENTS" => "Check the request parameters and client version.",
                "INVALID_BATCH" | "NOT_CLOSED" => "Check the selected sessions. Only closed sessions can be purged.",
                "INVALID_QUERY" => "Check the filters and try again.",
                "AI_ENDPOINT_KEY" => "Enter a key for the new endpoint or select Clear saved key.",
                "AI_CREDENTIAL" => "Use an ASCII model key up to 4096 bytes without spaces or line breaks.",
                "AI_BAD_URL" => "Enter an HTTPS or loopback HTTP endpoint without credentials or a fragment.",
                "AI_SETTINGS" => "Check the format, model, instructions, history (0–50), retries (0–5), threshold (1–255) and timeout (1–60 s).",
                "TEST_PENDING" => "An API test is running. Refresh to see the result.",
                "PERMISSION_DENIED" => "Check the file and directory permissions.",
                "NO_SPACE" => "Free up disk space before trying again.",
                "FILE_EXISTS" => "Choose a new file name.",
                "FILE_MISSING" | "INVALID_PATH" => "Check the path and access permissions.",
                "TMUX_FAILED" | "CONTROL_FAILED" | "CONTROL_LOST" => "Check tmux and the local service, then refresh the session list.",
                "找不到主目录，请输入绝对路径" => return "Home directory unavailable. Enter an absolute path.".into(),
                "请选择 skills 目录，或输入绝对路径" => return "Select a skills directory or enter an absolute path.".into(),
                "请选择绝对路径" => return "Choose an absolute path.".into(),
                "请检查服务显示的本机 MCP 地址" => return "Check the local MCP URL shown by the service.".into(),
                "无法创建 skills 目录，请检查路径和写入权限" => return "Cannot create the skills directory. Check the path and write permissions.".into(),
                "tmux-portfolio 路径是链接或普通文件，请更换安装目录" => return "The tmux-portfolio path is a link or file. Pick a different directory.".into(),
                "无法创建 tmux-portfolio 目录，请检查写入权限" => return "Cannot create the tmux-portfolio directory. Check write permissions.".into(),
                "目标 SKILL.md 不是普通文件，已停止安装" => return "Installation stopped because SKILL.md is not a regular file.".into(),
                "无法写入 Skill，请检查目录权限" => return "Cannot write the Skill. Check directory permissions.".into(),
                "匹配数或输出过大，请分段测试" => return "Too many matches or too much output. Test a smaller sample.".into(),
                _ if !hint.is_empty() && hint.contains('。') => "Check the request, local service and permissions before retrying.",
                _ => return raw,
            };
            format!("{code} · {advice}")
        }).collect::<Vec<_>>().join(" · ")
    }

    pub(super) fn reasons(self, reasons: &serde_json::Value) -> serde_json::Value {
        let mut display = reasons.clone();
        if self == Self::En {
            for reason in display.as_array_mut().into_iter().flatten() {
                if let Some(raw) = reason.as_str() {
                    *reason = serde_json::Value::String(english_reason(raw));
                }
            }
        }
        display
    }
}

// Localize only the risk summary. Rule definitions and recorded evidence stay unchanged.
fn english_reason(raw: &str) -> String {
    if let Some(name) = raw.strip_prefix("白名单 ") {
        return format!("Allowlist match  {name}");
    }
    if let Some(n) = raw
        .strip_prefix("复合命令 ")
        .and_then(|s| s.strip_suffix(" 段"))
        .and_then(|s| s.parse::<u32>().ok())
    {
        return format!("Compound command with {n} segments");
    }
    match raw {
        "需要逐次审批" => "Requires approval for each request",
        "本机用户逐次确认" => "Requires explicit approval from the local user",
        "工作区禁止此操作" => "Blocked by the workspace policy",
        "禁止直发" => "Raw input is disabled",
        "允许直发模板" => "Template allows raw input",
        "终端原始输入" => "Raw terminal input",
        "递归删除或覆盖已有文件" => "Recursive deletion or overwriting an existing file",
        "只读元数据" => "Read-only metadata",
        "禁止传输" => "File transfers are disabled",
        "后台执行" => "Runs in the background",
        "可能包含编码混淆" => "Possible encoding-based obfuscation",
        "无危险特征" => "No known risk indicators",
        "rm -rf 递归强制删除" => "Recursive forced deletion with rm -rf",
        "rm 删除根目录" => "Deletion of the root directory",
        "rm 删除命令" => "File deletion with rm",
        "rmdir 删除目录" => "Directory removal with rmdir",
        "sudo 提权" => "Privilege escalation with sudo",
        "su 切换用户" => "User switch with su",
        "chmod 777 过度开放权限" => "Excessive permissions with chmod 777",
        "chmod 修改权限" => "Permission change with chmod",
        "chown 修改属主" => "Ownership change with chown",
        "chgrp 修改组" => "Group change with chgrp",
        "关机命令" => "System shutdown",
        "重启命令" => "System restart",
        "dd 磁盘写入" => "Disk write with dd",
        "mkfs 格式化" => "Formatting with mkfs",
        "分区操作" => "Disk partition change",
        "挂载操作" => "Filesystem mount",
        "从网络下载文件" => "Network download",
        "nc 监听端口" => "Listening port with nc",
        "iptables 防火墙修改" => "Firewall change with iptables",
        "ufw 防火墙修改" => "Firewall change with ufw",
        "写入 /etc 系统配置" => "Write to /etc configuration",
        "写入 /usr 系统目录" => "Write to /usr",
        "写入 /boot 启动目录" => "Write to /boot",
        "写入系统 bin 目录" => "Write to a system binary directory",
        "管道执行 shell" => "Pipeline executes a shell",
        "管道提权" => "Pipeline elevates privileges",
        "base64 解码管道（常见命令混淆手法）" => {
            "Base64 decoding in a pipeline, possible obfuscation"
        }
        "openssl 解码（常见命令混淆手法）" => "OpenSSL decoding, possible obfuscation",
        "rm 配合通配符" => "Wildcard deletion with rm",
        "apt 包管理操作" => "Package operation with apt",
        "yum 包管理操作" => "Package operation with yum",
        "pip 安装包" => "Package installation with pip",
        "kill 进程" => "Process termination with kill",
        "killall 批量杀进程" => "Multiple processes targeted by killall",
        "pkill 按名杀进程" => "Process termination by name with pkill",
        "新增用户" => "User creation",
        "删除用户" => "User deletion",
        "修改密码" => "Password change",
        "写入块设备" => "Write to a block device",
        "rm -rf 指向根路径，删除整个文件系统" => {
            "Forced recursive deletion of the root filesystem"
        }
        "dd 写入块设备" => "Block device write with dd",
        "fork 炸弹" => "Fork bomb",
        "格式化块设备" => "Formatting a block device",
        "读取或改写 /etc/shadow 口令文件" => "Access to the /etc/shadow password file",
        "改写 /etc/sudoers 提权配置" => "Change to /etc/sudoers privileges",
        "改写 authorized_keys 可达登录密钥" => "Change to authorized_keys login keys",
        "操作 /boot 启动目录" => "Access to /boot",
        "操作 /dev 设备目录" => "Access to /dev",
        "操作 ~/.ssh 密钥目录" => "Access to ~/.ssh keys",
        "操作 /etc 系统配置" => "Access to /etc configuration",
        "操作 /root 家目录" => "Access to /root",
        "操作系统 bin 目录" => "Access to a system binary directory",
        "操作系统库目录" => "Access to a system library directory",
        "操作 /usr 系统目录" => "Access to /usr",
        "操作 /var/lib 状态数据" => "Access to /var/lib state data",
        _ => raw,
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn risk_translation_keeps_custom_text_and_source_data() {
        let v = serde_json::json!(["本机用户逐次确认", "复合命令 3 段", "自定义规则"]);
        assert_eq!(
            Language::En.reasons(&v),
            serde_json::json!([
                "Requires explicit approval from the local user",
                "Compound command with 3 segments",
                "自定义规则"
            ])
        );
        assert_eq!(Language::Zh.reasons(&v), v);
        assert_eq!(v[0], "本机用户逐次确认");
        for list in [
            include_str!("../../defaults/risk.json"),
            include_str!("../../defaults/paths.json"),
        ] {
            for rule in serde_json::from_str::<Vec<serde_json::Value>>(list).unwrap() {
                let reason = rule["reason"].as_str().unwrap();
                assert_ne!(english_reason(reason), reason);
            }
        }
    }

    #[test]
    fn error_guidance_keeps_the_code_and_original_context() {
        let error = anyhow::anyhow!("SESSION_LIMIT · 会话数已达上限。请关闭空闲终端");
        assert_eq!(Language::Zh.error(&error), error.to_string());
        let en = Language::En.error(&error);
        assert!(en.starts_with("SESSION_LIMIT") && en.contains("Policies"));
        let raw = anyhow::anyhow!("custom message 原始数据");
        assert_eq!(Language::En.error(&raw), raw.to_string());
    }
}
