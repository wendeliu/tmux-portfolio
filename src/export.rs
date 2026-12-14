use crate::{core::Admin, local::request, storage::Query};
use anyhow::{ensure, Result};
use serde_json::Value;
use std::{io::Write, path::Path};

fn csv(v: &str) -> String {
    let prefix =
        if v.trim_start().starts_with(['=', '+', '-', '@']) || v.starts_with(['\r', '\n', '\t']) {
            "'"
        } else {
            ""
        };
    format!("\"{prefix}{}\"", v.replace('"', "\"\""))
}
pub fn save(path: &Path, v: &Value) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    if path.extension().is_some_and(|e| e == "csv") {
        let rows = v["items"]
            .as_array()
            .or_else(|| v["timeline"].as_array())
            .or(v.as_array())
            .ok_or_else(|| anyhow::anyhow!("CSV requires a table"))?;
        let keys: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(Value::as_object)
            .flat_map(|o| o.keys())
            .collect();
        writeln!(
            tmp,
            "{}",
            keys.iter().map(|k| csv(k)).collect::<Vec<_>>().join(",")
        )?;
        for row in rows {
            let line = keys
                .iter()
                .map(|k| match &row[*k] {
                    Value::String(s) => csv(s),
                    Value::Null => String::new(),
                    v => csv(&v.to_string()),
                })
                .collect::<Vec<_>>()
                .join(",");
            writeln!(tmp, "{line}")?;
        }
    } else {
        serde_json::to_writer_pretty(&mut tmp, v)?;
    }
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    Ok(())
}
pub fn all(mut query: Query, path: &Path) -> Result<usize> {
    query.limit = 500;
    let mut rows = vec![];
    loop {
        let mut page = request(Admin::Query {
            query: query.clone(),
        })?;
        let more = page["more"] == true;
        query.cursor = page["cursor"].as_i64();
        query.ceiling = page["ceiling"].as_i64();
        let values = page["items"]
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("invalid response"))?;
        ensure!(!more || !values.is_empty(), "invalid page");
        query.offset = 0;
        rows.append(values);
        if !more {
            break;
        }
    }
    let count = rows.len();
    save(path, &Value::Array(rows))?;
    Ok(count)
}
#[cfg(test)]
mod tests {
    #[test]
    fn safe_csv() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit.csv");
        super::save(&path, &serde_json::json!([{"command":"=sheet,\"line\""}])).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "\"command\"\n\"'=sheet,\"\"line\"\"\"\n"
        );
        assert!(super::save(&path, &serde_json::json!([])).is_err());
    }
}
