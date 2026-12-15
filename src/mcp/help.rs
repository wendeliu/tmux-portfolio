use super::{tools, TOOLS};
use crate::diagnostics::{codes, lookup};
use serde_json::{json, Value};

const GUIDE: &str = include_str!("../../MCP.md");
fn example(name: &str) -> Value {
    match name {
        "relay.help" => json!({"topic":"shell.exec"}),
        "shell.open" => json!({"purpose":"检查项目","workspace":"/work/demo","alias":"build"}),
        "shell.attach" => json!({"sessionId":"S","recover":true,"purpose":"继续工作"}),
        "shell.exec" => json!({"sessionId":"S","purpose":"检查目录","command":"pwd"}),
        "shell.send" => json!({"sessionId":"S","data":"pwd\n","purpose":"查看当前目录"}),
        "shell.raw" => json!({"sessionId":"S","on":true,"purpose":"操作交互程序"}),
        "shell.signal" => json!({"sessionId":"S","signal":"SIGINT","purpose":"中断当前任务"}),
        "shell.recv" => json!({"sessionId":"S","waitMs":1000}),
        "shell.capture" => json!({"sessionId":"S","lines":30}),
        "shell.close" => json!({"sessionId":"S"}),
        "relay.status" => json!({"requestId":"R"}),
        "relay.history" => json!({"sessionId":"S","limit":10}),
        "fs.list" => json!({"sessionId":"S","path":".","offset":0}),
        "fs.stat" => json!({"sessionId":"S","path":"README.md"}),
        "fs.get" => json!({"sessionId":"S","path":"README.md","purpose":"阅读项目说明"}),
        "fs.put" => {
            json!({"sessionId":"S","path":"note.txt","contentBase64":"aGk=","purpose":"新建笔记"})
        }
        "fs.mkdir" => json!({"sessionId":"S","path":"output","purpose":"创建输出目录"}),
        "fs.rm" => json!({"sessionId":"S","path":"note.txt","purpose":"清理临时笔记"}),
        "fs.upload" => {
            json!({"sessionId":"S","phase":"begin","path":"note.txt","size":2,"sha256":"8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4","purpose":"上传文件"})
        }
        "fs.download" => {
            json!({"sessionId":"S","phase":"begin","path":"output/result.bin","purpose":"下载原始文件"})
        }
        _ => json!({}),
    }
}
fn section(topic: &str) -> Option<&'static str> {
    GUIDE
        .split("\n## ")
        .skip(1)
        .filter_map(|s| s.split_once('\n'))
        .find(|(name, _)| *name == topic)
        .map(|(_, s)| s.trim())
}
pub(super) fn query(args: &Value) -> Result<Value, Value> {
    let fields: Vec<_> = ["topic", "tool", "error"]
        .into_iter()
        .filter_map(|k| args[k].as_str())
        .collect();
    if fields.len() > 1 {
        let mut v = lookup("INVALID_ARGUMENTS").unwrap();
        v["solution"] = json!("topic、tool、error 只传其中一个，或传空对象查看目录");
        return Err(v);
    }
    let topic = fields
        .first()
        .copied()
        .unwrap_or("overview")
        .trim()
        .to_ascii_lowercase();
    if let Some(content) = section(&topic) {
        let mut v = json!({"topic":topic,"content":content});
        if topic == "overview" {
            v["topics"] = json!(["overview", "approval", "terminal", "files", "errors"]);
            v["tools"] = json!(TOOLS.iter().map(|r| r.0).collect::<Vec<_>>());
        }
        if topic == "errors" {
            v["codes"] = json!(codes());
        }
        return Ok(v);
    }
    if let Some(info) = lookup(&topic.to_ascii_uppercase()) {
        return Ok(json!({"topic":"errors","diagnostic":info}));
    }
    if let Some(t) = tools().into_iter().find(|t| t.name == topic) {
        let group = match topic.as_str() {
            "relay.help" => "overview",
            "shell.open"
            | "shell.attach"
            | "shell.list_sessions"
            | "shell.close"
            | "relay.status"
            | "relay.history" => "approval",
            s if s.starts_with("fs.") => "files",
            _ => "terminal",
        };
        return Ok(
            json!({"tool":topic,"description":t.description,"inputSchema":t.input_schema,
            "example":{"name":topic,"arguments":example(&topic)},"placeholders":"S = sessionId，R = requestId，T = taskId，均使用服务返回的值",
            "guide":section(group)}),
        );
    }
    Err(lookup("UNKNOWN_TOPIC").unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn examples_match_live_schema() {
        for (name, _, _) in TOOLS {
            let v = query(&json!({"tool":name})).unwrap();
            super::super::validate(name, &v["example"]["arguments"]).unwrap();
            assert!(v["guide"].is_string());
        }
        for code in codes() {
            let d = query(&json!({"error":code})).unwrap();
            assert_eq!(d["diagnostic"]["error"], code);
            assert!(d["diagnostic"]["solution"].is_string());
        }
    }
}
