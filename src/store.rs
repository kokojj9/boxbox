//! 작업과 단계의 저장. 맥이 꺼져도 남는 파일 하나(SQLite)에 둔다.
//!
//! 예외 원문, 로그, 개인정보를 넣지 않는다. 글은 넣기 전에 가린다(privacy의 masked).
use crate::fault::{Res, other};
use crate::journal::{Journal, Key};
use crate::privacy::{masked, masked_text};
use crate::project::home;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA: &str = "
create table if not exists project (name text primary key, file text not null);
create table if not exists job (
    id integer primary key,
    project text not null references project (name),
    kind text not null,
    title text not null,
    detail text not null,
    status text not null,
    reasons text not null default '[]',
    diff text not null default '',
    stopping integer not null default 0,
    restarts integer not null default 0,
    created integer not null,
    started integer,
    finished integer
);
create table if not exists step (
    job integer not null references job (id),
    attempt integer not null,
    name text not null,
    started integer not null,
    finished integer,
    value text,
    primary key (job, attempt, name)
);";

/// 처음 만든 뒤에 더한 칸.
const ADDED: [(&str, &str); 4] = [("watch", "text"), ("seen", "text"), ("checked", "integer"), ("trouble", "text")];

/// 새 커밋을 지켜보는 프로젝트.
#[derive(Debug, Clone)]
pub struct Watched {
    pub name: String,
    pub file: PathBuf,
    pub branch: String,
    /// 마지막으로 본 커밋.
    pub seen: Option<String>,
    /// 마지막으로 조회한 시각.
    pub checked: Option<i64>,
    /// 마지막 조회가 실패한 까닭.
    pub trouble: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// 증상을 주고 고치게 한다.
    Fix,
    /// 커밋 하나를 띄워 검사한다.
    Check,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Waiting,
    Running,
    /// 통과했다.
    Done,
    /// 사람의 결정이 필요하다.
    Stopped,
    /// 환경 문제나 사용자의 멈춤. 이어서 할 수 있다.
    Paused,
}

words!(Kind, Fix = "fix", Check = "check");
words!(Status, Waiting = "waiting", Running = "running", Done = "done", Stopped = "stopped", Paused = "paused");

#[derive(Debug, Clone)]
pub struct Job {
    pub id: i64,
    pub project: String,
    pub project_file: PathBuf,
    pub kind: Kind,
    pub title: String,
    /// {sha, revision, symptom, auto, commits, more_commits, origin, received}
    ///
    /// origin은 들어온 경로다. received와 함께, 시작한 뒤에는 바꾸지 않는다.
    /// - route: watch(새 커밋 자동 확인. branch, commit), screen(사람이 화면에서 등록), check(확인 작업의 실패에서 넘김. job은 그 작업)
    /// - again: 다시 실행했으면 바로 앞 작업. 나머지는 처음 들어온 경로 그대로다
    ///
    /// received는 그 경로에서 받은 내용 그대로다. 모양은 경로마다 다르다.
    pub detail: Value,
    pub status: Status,
    pub reasons: Value,
    pub stopping: bool,
    pub restarts: i64,
    pub created: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
}

impl Job {
    /// 새 커밋을 보고 스스로 더한 작업인지.
    pub fn is_auto(&self) -> bool {
        self.detail["auto"] == true
    }

    /// 들어온 경로. 적지 않던 때의 작업은 스스로 더한 것인지 사람이 등록한 것(person)인지만 안다.
    pub fn origin(&self) -> Value {
        match &self.detail["origin"] {
            Value::Null if self.is_auto() => json!({"route": "watch", "branch": self.detail["revision"]}),
            Value::Null => json!({"route": "person"}),
            origin => origin.clone(),
        }
    }

    /// 받은 내용. 따로 남기지 않았으면 자동 확인은 커밋 목록, 사람이 등록한 것은 적은 글이다. 없으면 null.
    pub fn received(&self) -> Value {
        let detail = &self.detail;
        if !detail["received"].is_null() {
            return detail["received"].clone();
        }
        if detail["commits"].as_array().is_some_and(|commits| !commits.is_empty()) {
            return json!({"commits": detail["commits"], "more_commits": detail["more_commits"]});
        }
        if detail["symptom"] == "" { Value::Null } else { detail["symptom"].clone() }
    }
}

pub struct Store {
    db: Connection,
}

pub fn folder() -> PathBuf {
    home().join("Library/Application Support/boxbox")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs() as i64)
}

const COLUMNS: &str =
    "select job.id, job.project, project.file, kind, title, detail, status, reasons, stopping, restarts, created, started, finished
    from job join project on project.name = job.project";

fn job(row: &Row) -> rusqlite::Result<Job> {
    let parsed = |index: usize| -> rusqlite::Result<Value> { Ok(serde_json::from_str(&row.get::<_, String>(index)?).unwrap_or_default()) };
    Ok(Job {
        id: row.get(0)?,
        project: row.get(1)?,
        project_file: PathBuf::from(row.get::<_, String>(2)?),
        kind: Kind::parse(&row.get::<_, String>(3)?).unwrap_or(Kind::Check),
        title: row.get(4)?,
        detail: parsed(5)?,
        status: Status::parse(&row.get::<_, String>(6)?).unwrap_or(Status::Paused),
        reasons: parsed(7)?,
        stopping: row.get(8)?,
        restarts: row.get(9)?,
        created: row.get(10)?,
        started: row.get(11)?,
        finished: row.get(12)?,
    })
}

impl Store {
    pub fn open(folder: &Path) -> Res<Store> {
        std::fs::create_dir_all(folder)?;
        let db = Connection::open(folder.join("state.db"))?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        db.execute_batch("pragma journal_mode = wal; pragma foreign_keys = on;")?;
        db.execute_batch(SCHEMA)?;
        for (name, kind) in ADDED {
            let known: bool =
                db.query_row("select count(*) > 0 from pragma_table_info('project') where name = ?1", [name], |row| row.get(0))?;
            if !known {
                db.execute_batch(&format!("alter table project add column {name} {kind}"))?;
            }
        }
        Ok(Store { db })
    }

    pub fn add_project(&self, name: &str, file: &Path) -> Res<()> {
        let sql = "insert into project (name, file) values (?1, ?2) on conflict (name) do update set file = excluded.file";
        self.db.execute(sql, params![name, file.display().to_string()])?;
        Ok(())
    }

    pub fn projects(&self) -> Res<Vec<(String, PathBuf)>> {
        let mut query = self.db.prepare("select name, file from project order by name")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, PathBuf::from(row.get::<_, String>(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// 지켜볼 원격 브랜치. 빈 글자면 지켜보지 않는다.
    pub fn watch(&self, name: &str, branch: &str) -> Res<()> {
        let sql = "update project set watch = nullif(?2, ''), seen = null, checked = null, trouble = null where name = ?1";
        self.db.execute(sql, params![name, branch])?;
        Ok(())
    }

    pub fn watched(&self) -> Res<Vec<Watched>> {
        let mut query =
            self.db.prepare("select name, file, watch, seen, checked, trouble from project where watch is not null order by name")?;
        let rows = query.query_map([], |row| {
            Ok(Watched {
                name: row.get(0)?,
                file: PathBuf::from(row.get::<_, String>(1)?),
                branch: row.get(2)?,
                seen: row.get(3)?,
                checked: row.get(4)?,
                trouble: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn saw(&self, name: &str, sha: &str) -> Res<()> {
        self.db.execute("update project set seen = ?2 where name = ?1", params![name, sha])?;
        Ok(())
    }

    pub fn looked(&self, name: &str, at: i64, trouble: Option<&str>) -> Res<()> {
        self.db.execute("update project set checked = ?2, trouble = ?3 where name = ?1", params![name, at, trouble.map(masked_text)])?;
        Ok(())
    }

    /// 이 커밋을 확인했거나 확인하고 있는지. 환경 문제로 멈춘 것은 확인한 것이 아니다.
    pub fn is_checked(&self, project: &str, sha: &str) -> Res<bool> {
        let sql = "select count(*) > 0 from job where project = ?1 and kind = 'check' and status <> 'paused' and json_extract(detail, '$.sha') = ?2";
        Ok(self.db.query_row(sql, params![project, sha], |row| row.get(0))?)
    }

    /// 마지막으로 확인을 통과한 커밋.
    pub fn passed_check(&self, project: &str) -> Res<Option<String>> {
        let sql = "select json_extract(detail, '$.sha') from job where project = ?1 and kind = 'check' and status = 'done' order by id desc limit 1";
        Ok(self.db.query_row(sql, [project], |row| row.get(0)).optional()?)
    }

    /// 자동 확인을 더한다. 아직 시작하지 않은 것이 있으면 그것을 바꾼다.
    pub fn queue_check(&self, project: &str, title: &str, detail: &Value) -> Res<i64> {
        let sql = "select id from job where project = ?1 and kind = 'check' and status = 'waiting' and json_extract(detail, '$.auto') = 1";
        let waiting: Option<i64> = self.db.query_row(sql, [project], |row| row.get(0)).optional()?;
        let Some(id) = waiting else { return self.add_job(project, Kind::Check, title, detail) };
        let sql = "update job set title = ?2, detail = ?3, created = ?4 where id = ?1 and status = 'waiting'";
        self.db.execute(sql, params![id, masked_text(title), masked(detail).to_string(), now()])?;
        Ok(id)
    }

    pub fn add_job(&self, project: &str, kind: Kind, title: &str, detail: &Value) -> Res<i64> {
        let sql = "insert into job (project, kind, title, detail, status, created) values (?1, ?2, ?3, ?4, 'waiting', ?5)";
        self.db.execute(sql, params![project, kind.text(), masked_text(title), masked(detail).to_string(), now()])?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn job(&self, id: i64) -> Res<Job> {
        let found = self.db.query_row(&format!("{COLUMNS} where job.id = ?1"), [id], job).optional()?;
        found.map_or_else(|| other(format!("{id}번 작업이 없습니다")), Ok)
    }

    /// 새것부터.
    pub fn jobs(&self, limit: i64) -> Res<Vec<Job>> {
        let mut query = self.db.prepare(&format!("{COLUMNS} order by job.id desc limit ?1"))?;
        let rows = query.query_map([limit], job)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn with_status(&self, status: Status) -> Res<Vec<Job>> {
        let mut query = self.db.prepare(&format!("{COLUMNS} where status = ?1 order by job.id"))?;
        let rows = query.query_map([status.text()], job)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn start(&self, id: i64) -> Res<()> {
        let sql = "update job set status = 'running', stopping = 0, reasons = '[]', started = coalesce(started, ?2), finished = null where id = ?1";
        self.db.execute(sql, params![id, now()])?;
        Ok(())
    }

    pub fn finish(&self, id: i64, status: Status, reasons: &[String], diff: Option<&str>) -> Res<()> {
        let sql = "update job set status = ?2, reasons = ?3, diff = coalesce(?4, diff), stopping = 0, finished = ?5 where id = ?1";
        let reasons = masked(&json!(reasons)).to_string();
        self.db.execute(sql, params![id, status.text(), reasons, diff.map(masked_text), now()])?;
        Ok(())
    }

    /// 다시 기다리게 한다. crashed면 저절로 다시 시작한 횟수를 센다.
    pub fn wait_again(&self, id: i64, crashed: bool) -> Res<()> {
        let sql = "update job set status = 'waiting', stopping = 0, reasons = '[]', finished = null, restarts = case when ?2 then restarts + 1 else 0 end where id = ?1";
        self.db.execute(sql, params![id, crashed])?;
        Ok(())
    }

    pub fn ask_to_stop(&self, id: i64) -> Res<()> {
        self.db.execute("update job set stopping = 1 where id = ?1", [id])?;
        Ok(())
    }

    pub fn diff(&self, id: i64) -> Res<String> {
        Ok(self.db.query_row("select diff from job where id = ?1", [id], |row| row.get(0))?)
    }

    /// 시작한 순서의 단계. 끝나지 않은 단계의 finished와 value는 null이다.
    pub fn steps(&self, id: i64) -> Res<Vec<Value>> {
        let mut query =
            self.db.prepare("select attempt, name, started, finished, value from step where job = ?1 order by started, rowid")?;
        let rows = query.query_map([id], |row| {
            let value: Option<String> = row.get(4)?;
            Ok(json!({"attempt": row.get::<_, i64>(0)?, "name": row.get::<_, String>(1)?, "started": row.get::<_, i64>(2)?,
                "finished": row.get::<_, Option<i64>>(3)?, "value": value.and_then(|value| serde_json::from_str::<Value>(&value).ok())}))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn journal(&self, job: i64) -> JobJournal<'_> {
        JobJournal { store: self, job }
    }
}

/// 작업 하나의 단계 기록.
pub struct JobJournal<'a> {
    store: &'a Store,
    job: i64,
}

impl Journal for JobJournal<'_> {
    fn recall(&self, Key(attempt, step): Key) -> Res<Option<Value>> {
        let sql = "select value from step where job = ?1 and attempt = ?2 and name = ?3 and finished is not null";
        let found: Option<String> = self.store.db.query_row(sql, params![self.job, attempt as i64, step], |row| row.get(0)).optional()?;
        Ok(found.map(|value| serde_json::from_str(&value)).transpose()?)
    }

    fn begin(&mut self, Key(attempt, step): Key) -> Res<()> {
        let sql = "insert into step (job, attempt, name, started) values (?1, ?2, ?3, ?4)
            on conflict (job, attempt, name) do update set started = excluded.started, finished = null, value = null";
        self.store.db.execute(sql, params![self.job, attempt as i64, step, now()])?;
        Ok(())
    }

    fn record(&mut self, Key(attempt, step): Key, value: &Value) -> Res<()> {
        let sql = "update step set finished = ?4, value = ?5 where job = ?1 and attempt = ?2 and name = ?3";
        self.store.db.execute(sql, params![self.job, attempt as i64, step, now(), masked(value).to_string()])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::once;
    use crate::steps::AppResult;

    fn store() -> (PathBuf, Store) {
        let folder = crate::testing::folder("store-test");
        let store = Store::open(&folder).unwrap();
        store.add_project("shop", Path::new("/shop/project.json")).unwrap();
        (folder, store)
    }

    #[test]
    fn job_goes_through_its_life() {
        let (_, store) = store();
        let id = store.add_job("shop", Kind::Fix, "검색 오류", &json!({"sha": "abc", "symptom": "s"})).unwrap();
        let job = store.job(id).unwrap();
        assert_eq!((job.status, job.kind, job.project_file), (Status::Waiting, Kind::Fix, PathBuf::from("/shop/project.json")));
        store.start(id).unwrap();
        assert_eq!(store.with_status(Status::Running).unwrap().len(), 1);
        store.finish(id, Status::Stopped, &["까닭".into()], Some("+a")).unwrap();
        let job = store.job(id).unwrap();
        assert_eq!((job.status, &job.reasons, store.diff(id).unwrap().as_str()), (Status::Stopped, &json!(["까닭"]), "+a"));
        assert!(job.started.is_some() && job.finished.is_some());
        assert!(store.job(99).is_err());
        assert!(store.add_job("unknown", Kind::Fix, "", &json!({})).is_err());
    }

    #[test]
    fn steps_survive_reopening_and_unfinished_ones_are_done_again() {
        let (folder, store) = store();
        let id = store.add_job("shop", Kind::Fix, "t", &json!({})).unwrap();
        once(&mut store.journal(id), Key(1, "고치기"), || Ok(json!({"cause": "a"}))).unwrap();
        assert!(once(&mut store.journal(id), Key(1, "검토"), || other::<Value>("끊김")).is_err());
        drop(store);
        let store = Store::open(&folder).unwrap();
        let again = once(&mut store.journal(id), Key(1, "고치기"), || -> Res<Value> { panic!("다시 하지 않는다") });
        assert_eq!(again.unwrap(), json!({"cause": "a"}));
        assert_eq!(store.steps(id).unwrap()[1]["finished"], Value::Null);
        assert_eq!(once(&mut store.journal(id), Key(1, "검토"), || Ok(json!(2))).unwrap(), json!(2));
        assert_eq!(store.steps(id).unwrap().len(), 2);
    }

    /// 확인 작업이 남기는 것과 같은 모양(요청 측정이 없고 notes가 있다). 값은 지어낸 것이다.
    #[test]
    fn app_result_is_read_back_the_same_after_reopening() {
        let (folder, store) = store();
        let id = store.add_job("shop", Kind::Check, "t", &json!({})).unwrap();
        let saved = json!({"verdict": "pass", "source": "/work/source", "seconds": 95.3, "passed": 31, "failed": [], "problem": null,
            "metrics": {}, "completed": true, "notes": ["빌드: 격리"]});
        let result = AppResult::try_from(saved).unwrap();
        once(&mut store.journal(id), Key(0, "앱 확인"), || Ok(result.clone())).unwrap();
        drop(store);
        let store = Store::open(&folder).unwrap();
        let again = once(&mut store.journal(id), Key(0, "앱 확인"), || -> Res<AppResult> { panic!("다시 하지 않는다") });
        assert_eq!(again.unwrap(), result);
        let bad = Store::open(&folder).unwrap();
        bad.db.execute("update step set value = '{\"verdict\": \"pass\"}' where job = ?1", [id]).unwrap();
        assert!(once(&mut bad.journal(id), Key(0, "앱 확인"), || -> Res<AppResult> { panic!("다시 하지 않는다") }).is_err());
    }

    #[test]
    fn personal_values_are_masked_before_saving() {
        let (_, store) = store();
        let id = store.add_job("shop", Kind::Fix, "kim@example.com 오류", &json!({"symptom": "010-1234-5678"})).unwrap();
        once(&mut store.journal(id), Key(1, "고치기"), || Ok(json!({"cause": "lee@example.com"}))).unwrap();
        let job = store.job(id).unwrap();
        let saved = format!("{} {} {:?}", job.title, job.detail, store.steps(id).unwrap());
        assert!(!saved.contains("example.com") && !saved.contains("1234"), "{saved}");
    }

    #[test]
    fn personal_values_inside_what_was_received_are_masked() {
        let (_, store) = store();
        let failed = json!([{"id": "join", "error": {"message": "kim@example.com 중복", "request": {"path": "/members/010-1234-5678"}}}]);
        let id = store.add_job("shop", Kind::Fix, "t", &json!({"received": {"failed": failed}})).unwrap();
        let expected = json!([{"id": "join", "error": {"message": "(이메일) 중복", "request": {"path": "/members/(전화번호)"}}}]);
        assert_eq!(store.job(id).unwrap().detail["received"]["failed"], expected);
    }

    #[test]
    fn automatic_restarts_are_counted_and_a_person_resets_them() {
        let (_, store) = store();
        let id = store.add_job("shop", Kind::Check, "t", &json!({})).unwrap();
        store.wait_again(id, true).unwrap();
        store.wait_again(id, true).unwrap();
        assert_eq!(store.job(id).unwrap().restarts, 2);
        store.wait_again(id, false).unwrap();
        assert_eq!(store.job(id).unwrap().restarts, 0);
        store.finish(id, Status::Paused, &["사용자가 멈춤".into()], None).unwrap();
        store.wait_again(id, false).unwrap();
        assert_eq!(store.job(id).unwrap().reasons, json!([]));
    }
}
