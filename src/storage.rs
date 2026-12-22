use crate::terminal::Record;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::path::Path;

pub struct Store(Connection);
impl Store {
    #[cfg(target_os = "linux")]
    pub fn open_srpc_audit(path: &Path) -> Result<Self> {
        // The service owns schema initialization and startup recovery.
        Ok(Self(Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?))
    }

    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        let version: i32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= 2, "database newer than this program");
        if version == 1 && path.is_file() {
            let backup = path.with_file_name(format!("state-v1-{}.sqlite3", crate::core::uid()));
            db.execute("VACUUM INTO ?", [backup.to_string_lossy()])?;
        }
        db.execute_batch("BEGIN;
        CREATE TABLE IF NOT EXISTS terminals(id TEXT PRIMARY KEY, record TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS workspaces(path TEXT PRIMARY KEY, used INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS audit(at INTEGER DEFAULT(unixepoch()), event TEXT, agent TEXT, terminal TEXT, detail TEXT);
        CREATE TABLE IF NOT EXISTS config(id INTEGER PRIMARY KEY, data TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY, alias TEXT, workspace TEXT, personal INTEGER, created INTEGER DEFAULT(unixepoch()), closed INTEGER);
        CREATE TABLE IF NOT EXISTS commands(id TEXT PRIMARY KEY,agent TEXT NOT NULL,terminal TEXT NOT NULL,at INTEGER DEFAULT(unixepoch()),data TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS commands_owner ON commands(agent,terminal,at);
        CREATE TABLE IF NOT EXISTS frames(terminal TEXT,at INTEGER,data TEXT,gap INTEGER);
        CREATE INDEX IF NOT EXISTS frames_session ON frames(terminal,at);
        CREATE INDEX IF NOT EXISTS audit_terminal ON audit(terminal,at);
        INSERT OR IGNORE INTO sessions(id,alias,workspace,personal,created,closed)
            SELECT terminal,json_extract(detail,'$.alias'),json_extract(detail,'$.workspace'),agent='',at,
            CASE WHEN terminal IN (SELECT id FROM terminals) THEN NULL ELSE at END FROM audit WHERE event='created';
        UPDATE commands SET data=json_set(data,'$.status','interrupted') WHERE json_extract(data,'$.status') IN ('pending','running','queued','executing');
        PRAGMA user_version=2;
        COMMIT;")?;
        Ok(Self(db))
    }
    pub fn save(&mut self, r: &Record, owner: &str, request: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT INTO terminals VALUES(?,?)",
            params![r.info.terminal_id, serde_json::to_string(r)?],
        )?;
        tx.execute("INSERT INTO workspaces VALUES(?,unixepoch()) ON CONFLICT(path) DO UPDATE SET used=excluded.used",[&r.info.cwd])?;
        tx.execute(
            "INSERT INTO audit(event,agent,terminal,detail) VALUES('created',?,?,?)",
            params![
                owner,
                r.info.terminal_id,
                json!({"requestId":request,"workspace":r.info.cwd,"alias":r.info.title})
                    .to_string()
            ],
        )?;
        tx.execute(
            "INSERT INTO sessions(id,alias,workspace,personal) VALUES(?,?,?,?)",
            params![r.info.terminal_id, r.info.title, r.info.cwd, r.personal],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn forget(&self, id: &str) -> Result<()> {
        let tx = self.0.unchecked_transaction()?;
        tx.execute("DELETE FROM terminals WHERE id=?", [id])?;
        tx.execute("UPDATE sessions SET closed=unixepoch() WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }
    pub fn records(&self) -> Result<Vec<Record>> {
        let mut q = self.0.prepare("SELECT record FROM terminals")?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }
    pub fn workspaces(&self) -> Result<Vec<String>> {
        let mut q = self
            .0
            .prepare("SELECT path FROM workspaces ORDER BY used DESC LIMIT 20")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub fn audit(&self, event: &str, agent: &str, id: &str, detail: Value) -> Result<()> {
        self.0.execute(
            "INSERT INTO audit(event,agent,terminal,detail) VALUES(?,?,?,?)",
            params![event, agent, id, detail.to_string()],
        )?;
        Ok(())
    }
    pub fn history(&self, agent: Option<&str>, id: Option<&str>) -> Result<Value> {
        let mut q=self.0.prepare("SELECT at,event,agent,terminal,detail FROM audit WHERE (?1 IS NULL OR agent=?1) AND (?2 IS NULL OR terminal=?2) ORDER BY rowid DESC LIMIT 100")?;
        let rows=q.query_map(params![agent,id],|r|Ok(json!({"at":r.get::<_,i64>(0)?,"event":r.get::<_,String>(1)?,"agent":r.get::<_,String>(2)?,"sessionId":r.get::<_,String>(3)?,"detail":serde_json::from_str::<Value>(&r.get::<_,String>(4)?).unwrap_or_default()})))?;
        Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, Default)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Query {
    pub kind: String,
    pub id: Option<String>,
    pub session_id: Option<String>,
    pub agent: Option<String>,
    pub search: Option<String>,
    pub status: Option<String>,
    pub risk: Option<String>,
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub offset: usize,
    pub limit: usize,
    pub cursor: Option<i64>,
    pub ceiling: Option<i64>,
}
impl Store {
    pub fn config(&self) -> Result<crate::policy::Config> {
        let data = self
            .0
            .query_row("SELECT data FROM config WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?;
        Ok(data
            .map(|v| serde_json::from_str(&v))
            .transpose()?
            .unwrap_or_default())
    }
    pub fn configure(
        &mut self,
        c: &crate::policy::Config,
        settings: &crate::settings::Settings,
        model_api_key: &str,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO config VALUES(1,?)",
            [serde_json::to_string(c)?],
        )?;
        tx.execute("INSERT INTO audit(event,agent,terminal,detail) VALUES('settings_changed','','',?)",
            [json!({"reviewMode":c.review_mode,"rules":c.rules.len(),"templates":c.templates.len(),"redaction":c.redaction.len()}).to_string()])?;
        // Keep the database recovery snapshot and audit in a transaction until
        // the authoritative JSON file has been atomically replaced.
        settings.save_policy(c, model_api_key)?;
        tx.commit()?;
        Ok(())
    }
    pub fn backup(&self) -> Result<Value> {
        let path = Path::new(self.0.path().context("missing database path")?)
            .with_file_name(format!("backup-{}.sqlite3", crate::core::uid()));
        self.0.execute("VACUUM INTO ?", [path.to_string_lossy()])?;
        let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let ok: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        ensure!(ok == "ok", "backup integrity check failed");
        Ok(json!({"path":path,"integrity":ok}))
    }
    pub fn command(&self, id: &str, agent: &str, terminal: &str, mut data: Value) -> Result<()> {
        data["id"] = json!(id);
        data["sessionId"] = json!(terminal);
        data["agent"] = json!(agent);
        data["createdAt"] = json!(chrono::Utc::now().to_rfc3339());
        self.0.execute(
            "INSERT INTO commands(id,agent,terminal,data) VALUES(?,?,?,?)",
            params![id, agent, terminal, data.to_string()],
        )?;
        Ok(())
    }
    pub fn update(&self, id: &str, fields: Value) -> Result<()> {
        self.0.execute(
            "UPDATE commands SET data=json_patch(data,?) WHERE id=?",
            params![fields.to_string(), id],
        )?;
        Ok(())
    }
    pub fn frame(&self, id: &str, output: &str, gap: bool) -> Result<()> {
        if !output.is_empty() || gap {
            self.0.execute(
                "INSERT INTO frames VALUES(?,?,?,?)",
                params![id, chrono::Utc::now().timestamp_millis(), output, gap],
            )?;
        }
        Ok(())
    }
    pub fn purge(&mut self, id: &str) -> Result<()> {
        let tx = self.0.transaction()?;
        ensure!(
            tx.execute(
                "DELETE FROM sessions WHERE id=? AND closed IS NOT NULL",
                [id]
            )? == 1,
            "NOT_CLOSED"
        );
        tx.execute("DELETE FROM frames WHERE terminal=?", [id])?;
        tx.execute("DELETE FROM commands WHERE terminal=?", [id])?;
        tx.execute(
            "INSERT INTO audit(event,agent,terminal,detail) VALUES('purged','',?,'{}')",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn review_context(&self, session: &str, agent: &str, limit: usize) -> Result<Vec<Value>> {
        let mut stmt = self.0.prepare(
            "SELECT json_object('command',json_extract(data,'$.command'),'purpose',json_extract(data,'$.purpose'),
                'status',json_extract(data,'$.status'),'riskLevel',json_extract(data,'$.riskLevel'))
             FROM commands WHERE terminal=?1 AND agent=?2
             AND json_extract(data,'$.status') NOT IN ('pending','executing','denied')
             AND json_extract(data,'$.command') <> ''
             ORDER BY rowid DESC LIMIT ?3",
        )?;
        let mut rows: Vec<Value> = stmt
            .query_map(params![session, agent, limit], |r| r.get::<_, String>(0))?
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect::<Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }
    pub fn query(&self, q: &Query) -> Result<Value> {
        let sql=match q.kind.as_str(){
            "commands"=>"SELECT rowid seq,id,agent,terminal,at,data FROM commands",
            "sessions"=>"SELECT rowid seq,id,'' agent,id terminal,created at,json_object('id',id,'alias',alias,'workspace',workspace,'personal',personal,'createdAt',created,'closedAt',closed,'status',iif(closed IS NULL,'active','closed')) data FROM sessions",
            "audit"=>"SELECT rowid seq,CAST(rowid AS TEXT) id,agent,terminal,at,json_object('id',rowid,'agent',agent,'sessionId',terminal,'at',at,'event',event,'detail',json(detail)) data FROM audit",
            "ai"=>"SELECT rowid seq,CAST(rowid AS TEXT) id,agent,terminal,at,json_object('id',rowid,'agent',agent,'sessionId',terminal,'at',at,'event',event,'detail',json(detail)) data FROM audit WHERE event GLOB 'ai_*'",
            "frames"=>"SELECT rowid seq,CAST(rowid AS TEXT) id,'' agent,terminal,at/1000 at,json_object('sessionId',terminal,'atMs',at,'output',data,'truncated',gap) data FROM frames",
            _=>anyhow::bail!("INVALID_QUERY"),
        };
        let order = if q.kind == "frames" { "ASC" } else { "DESC" };
        let cmp = if order == "ASC" { ">" } else { "<" };
        let ceiling = match q.ceiling {
            Some(c) => c,
            None => self.0.query_row(
                &format!("SELECT coalesce(max(seq),0) FROM ({sql})"),
                [],
                |r| r.get::<_, i64>(0),
            )?,
        };
        let sql=format!("SELECT data,seq FROM ({sql}) WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR terminal=?2)
            AND (?3 IS NULL OR agent=?3) AND (?4 IS NULL OR instr(lower(data),lower(?4))>0)
            AND (?5 IS NULL OR json_extract(data,'$.status')=?5 OR json_extract(data,'$.event')=?5 OR json_extract(data,'$.detail.decision')=?5)
            AND (?6 IS NULL OR coalesce(json_extract(data,'$.riskLevel'),json_extract(data,'$.detail.riskLevel'))=?6) AND (?7 IS NULL OR at>=?7) AND (?8 IS NULL OR at<=?8)
            AND (?11 IS NULL OR seq {cmp} ?11) AND seq<=?12 ORDER BY seq {order} LIMIT ?9 OFFSET ?10");
        let mut stmt = self.0.prepare(&sql)?;
        let limit = if q.limit == 0 { 100 } else { q.limit.min(1000) };
        let rows = stmt.query_map(
            params![
                q.id,
                q.session_id,
                q.agent,
                q.search,
                q.status,
                q.risk,
                q.since,
                q.until,
                limit + 1,
                q.offset,
                q.cursor,
                ceiling
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )?;
        let mut size = 0;
        let mut records = vec![];
        let mut more = false;
        let mut cursor = q.cursor;
        for data in rows {
            let (data, seq) = data?;
            if records.len() == limit || size > 8 * 1024 * 1024 {
                more = true;
                break;
            }
            cursor = Some(seq);
            size += data.len();
            records.push(serde_json::from_str::<Value>(&data)?);
        }
        Ok(
            json!({"items":records,"count":records.len(),"more":more,"offset":q.offset,"cursor":cursor,"ceiling":ceiling}),
        )
    }
    pub fn recording(&self, id: &str) -> Result<Value> {
        let session = self.query(&Query {
            kind: "sessions".into(),
            id: Some(id.into()),
            ..Default::default()
        })?["items"][0]
            .clone();
        ensure!(!session.is_null(), "NOT_FOUND");
        let mut stmt = self
            .0
            .prepare("SELECT data FROM commands WHERE terminal=? ORDER BY rowid")?;
        let mut timeline = vec![];
        let mut risk = json!({});
        let mut status = json!({});
        for row in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            let mut cmd: Value = serde_json::from_str(&row?)?;
            cmd["seq"] = json!(timeline.len() + 1);
            for (field, totals) in [("riskLevel", &mut risk), ("status", &mut status)] {
                let k = cmd[field].as_str().unwrap_or("unknown");
                totals[k] = json!(totals[k].as_u64().unwrap_or(0) + 1);
            }
            timeline.push(cmd);
        }
        Ok(
            json!({"session":session,"meta":{"exportedAt":chrono::Utc::now().to_rfc3339(),"commandCount":timeline.len(),"riskSummary":risk,"statusSummary":status},"timeline":timeline}),
        )
    }
    pub fn stats(&self) -> Result<Value> {
        let mut result=self.0.query_row("WITH c AS (SELECT json_extract(data,'$.status') status, date(at,'unixepoch','localtime')=date('now','localtime') today FROM commands)
            SELECT count(*),total(today),total(today AND status IN ('approved','completed')),total(today AND status IN ('denied','rejected')),total(today AND status='expired') FROM c",
            [],|r|Ok(json!({"commandCount":r.get::<_,u64>(0)?,"todayCommandCount":r.get::<_,f64>(1)? as u64,"todayApproved":r.get::<_,f64>(2)? as u64,"todayRejected":r.get::<_,f64>(3)? as u64,"todayTimeout":r.get::<_,f64>(4)? as u64})))?;
        for (key, group, filter) in [
            ("riskDistribution", "json_extract(data,'$.riskLevel')", "1"),
            (
                "daily",
                "date(at,'unixepoch','localtime')",
                "at >= unixepoch('now','localtime','start of day','-6 days','utc')
                 AND at < unixepoch('now','localtime','start of day','+1 day','utc')",
            ),
            (
                "hourly",
                "strftime('%Y-%m-%d %H',at,'unixepoch','localtime')",
                "at>=unixepoch()-86400",
            ),
        ] {
            let mut stmt = self.0.prepare(&format!(
                "SELECT {group},count(*) FROM commands WHERE {filter} GROUP BY 1"
            ))?;
            result[key] = json!({});
            for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))? {
                let (k, n) = row?;
                result[key][k] = json!(n);
            }
        }
        result["recentCommands"] = self.query(&Query {
            kind: "commands".into(),
            limit: 20,
            ..Default::default()
        })?["items"]
            .clone();
        #[cfg(target_os = "linux")]
        {
            result["loadAverage"] = json!(std::fs::read_to_string("/proc/loadavg")
                .unwrap_or_default()
                .trim());
            result["network"] = json!(std::fs::read_to_string("/proc/net/dev").unwrap_or_default());
        }
        #[cfg(target_os = "macos")]
        {
            let read_stat = |program, args: &[&str]| {
                std::process::Command::new(program)
                    .args(args)
                    .output()
                    .ok()
                    .filter(|output| output.status.success())
                    .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
                    .unwrap_or_default()
            };
            result["loadAverage"] = json!(read_stat("/usr/sbin/sysctl", &["-n", "vm.loadavg"]));
            result["network"] = json!(read_stat("/usr/sbin/netstat", &["-ibn"]));
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_stats_cover_seven_local_calendar_days() -> Result<()> {
        let db = Store::open(Path::new(":memory:"))?;
        let today = chrono::Local::now().date_naive();
        let mut expected = json!({});
        for days in -7..=1 {
            let day = today + chrono::Duration::days(days);
            for time in ["00:00:00", "23:59:59"] {
                let timestamp = format!("{day} {time}");
                db.0.execute(
                    "INSERT INTO commands(id,agent,terminal,at,data)
                     VALUES(?1,'demo','session',unixepoch(?1,'utc'),'{\"riskLevel\":\"low\"}')",
                    [&timestamp],
                )?;
            }
            if (-6..=0).contains(&days) {
                expected[day.to_string()] = json!(2);
            }
        }
        let stats = db.stats()?;
        assert_eq!(stats["daily"], expected);
        assert_eq!(stats["commandCount"], 18);
        Ok(())
    }

    #[test]
    fn cursor_skips_new_rows_between_pages() -> Result<()> {
        let db = Store::open(Path::new(":memory:"))?;
        let mut q = Query {
            kind: "commands".into(),
            limit: 1,
            ..Default::default()
        };
        db.command("first", "a", "s", json!({}))?;
        db.command("second", "a", "s", json!({}))?;
        let page = db.query(&q)?;
        assert_eq!(page["items"][0]["id"], "second");
        q.ceiling = page["ceiling"].as_i64();
        q.cursor = page["cursor"].as_i64();
        db.command("third", "a", "s", json!({}))?;
        let last = db.query(&q)?;
        assert_eq!(last["items"][0]["id"], "first");
        assert_eq!(last["more"], false);
        Ok(())
    }
    #[test]
    fn upgrade_keeps_v1_backup_and_history() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("state.sqlite3");
        Connection::open(&path)?.execute_batch(
            r#"CREATE TABLE audit(at INTEGER,event TEXT,agent TEXT,terminal TEXT,detail TEXT);
        INSERT INTO audit VALUES(1,'created','','term','{"alias":"old","workspace":"/tmp"}');
        PRAGMA user_version=1;"#,
        )?;
        let db = Store::open(&path)?;
        assert_eq!(
            db.0.query_row("SELECT alias FROM sessions", [], |r| r.get::<_, String>(0))?,
            "old"
        );
        let backup = std::fs::read_dir(tmp.path())?
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("state-v1-"))
            .unwrap();
        assert_eq!(
            Connection::open(backup.path())?
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            1
        );
        Ok(())
    }
}
