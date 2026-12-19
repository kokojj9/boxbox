//! 수정 절차의 단계가 하는 일과 주고받는 값.
//!
//! - 저장할 때는 JSON으로 바꾼다(journal). 고치기, 검토, 지적 확인의 형식은 session이 Claude에 준 답의 형식이고,
//!   앱 실행 확인의 형식은 app_check 첫머리다
//! - 판정에 쓰는 값이 없거나 형식이 다르면 오류다. 통과로 치지 않는다. Claude의 답이나 앱 실행 확인의 결과 파일이면 환경 문제다
//! - 보여 주기만 하는 값(고친 까닭, 지적의 글)은 없으면 빈 값이다. 비용은 없어도 된다
//! - 앱 실행 확인 결과에서 이 프로그램이 읽지 않는 항목은 저장할 때 그대로 둔다
use crate::fault::{Fault, Res, environment};
use serde_json::{Map, Number, Value, json};

/// 단계마다 하는 일. 문제의 목록을 주는 단계는 비어 있으면 통과다.
pub trait Work {
    fn fix(&mut self, attempt: usize, problems: &[String]) -> Res<Fixed>;
    fn new_tests(&mut self) -> Res<Vec<String>>;
    fn app_before(&mut self) -> Res<AppResult>;
    fn app_after(&mut self) -> Res<AppResult>;
    fn review(&mut self) -> Res<Reviewed>;
    fn confirm(&mut self, findings: &[Finding]) -> Res<Confirmed>;
    fn full_tests(&mut self) -> Res<Vec<String>>;
    fn grade(&mut self) -> Res<Option<bool>>;
    /// 이 프로젝트가 화면을 찍는지(project.json의 screens).
    fn takes_screens(&self) -> bool;
    /// 받아들인 수정의 고치기 전후 화면. before는 고치기 전 앱 실행 확인의 결과다.
    fn screens(&mut self, before: &AppResult) -> Res<Screens>;
}

/// 고치기의 답. forbidden, changed, digest는 이 프로그램이 더한다.
#[derive(Debug, Clone, PartialEq)]
pub struct Fixed {
    /// 고치지 않은 까닭. 고쳤으면 빈 글자다.
    pub blocked: String,
    pub cause: String,
    pub change: String,
    pub tests: Vec<String>,
    pub cost_usd: Option<f64>,
    /// 허용하지 않은 파일 변경.
    pub forbidden: Vec<String>,
    pub changed: bool,
    /// 고친 직후 변경의 지문(publish의 digest). 이 뒤의 검사는 모두 이 변경을 본 것이다. 올리기가 생기기 전의 기록에는 없다.
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reviewed {
    pub findings: Vec<Finding>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Finding {
    pub file: String,
    pub problem: String,
    pub scenario: String,
}

/// 지적 확인의 답.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirmed {
    pub verdicts: Vec<Verdict>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub problem: String,
    pub verdict: Judgment,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Judgment {
    Real,
    NotReal,
    Unsure,
}

/// 앱 실행 확인의 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct AppResult {
    pub verdict: AppVerdict,
    pub passed: u64,
    pub failed: Vec<Check>,
    /// 환경 문제의 내용.
    pub problem: Option<String>,
    /// 요청마다의 측정. 결과 파일의 순서를 지킨다.
    pub metrics: Vec<(String, Metric)>,
    /// 끝까지 돌았는지. 없으면 끝까지 돌지 않은 것이다.
    pub completed: bool,
    /// 돌린 속도(machine의 Pace). 수정 절차에서만 적는다.
    pub pace: Option<String>,
    /// 이 프로그램이 읽지 않는 항목(source, seconds, notes 등).
    pub rest: Map<String, Value>,
    /// 결과 파일의 항목 순서. 저장할 때 지킨다.
    order: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AppVerdict {
    Pass,
    Fail,
    EnvError,
}

/// 실패한 항목 하나. AI에 넘길 때 뒤부터 잘리므로 id 뒤의 항목은 결과 파일의 순서를 지킨다.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub id: String,
    pub rest: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    /// DB 조회 수.
    pub queries: Number,
    /// 응답 시간의 중앙값(밀리초).
    pub ms: Number,
    pub rest: Map<String, Value>,
}

/// 문제의 목록을 주는 단계(새 테스트, 전체 테스트)의 결과.
#[derive(Debug, Clone, PartialEq)]
pub struct Problems(pub Vec<String>);

/// 받아들인 수정의 고치기 전후 화면(화면 캡처 단계의 값). 판정에 쓰지 않는다.
/// 이 프로그램이 받아 적은 값이라 읽을 때 없는 칸은 빈 값이고 모르는 칸은 버린다. 예전 기록에는 이 단계가 없다.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screens {
    pub screens: Vec<Screen>,
    /// 상한을 넘어 받지 않은 화면의 수.
    pub more: u64,
    /// 찍지 못했거나 받지 않은 까닭.
    pub problem: Option<String>,
}

/// 화면 하나. 고치기 전과 고친 뒤를 id로 짝짓는다.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Screen {
    pub id: String,
    pub name: String,
    pub before: Option<Shot>,
    pub after: Option<Shot>,
    pub note: Option<String>,
}

/// 한쪽 화면. file은 이 프로그램이 정한 이름(01-before.png)이고, 찍지 못했거나 받지 않았으면 없다. code는 응답 코드다.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Shot {
    pub file: Option<String>,
    pub code: Option<i64>,
}

/// 올리기의 결과. 올리지 않았으면 까닭(problem)만 있다.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Published {
    /// 올린 GitHub의 저장소("owner/repo"). 다른 원격이면 없다.
    pub repository: Option<String>,
    pub branch: String,
    pub commit: String,
    pub target: String,
    /// 올릴 때 대상 브랜치가 원본 커밋보다 앞선 커밋의 수.
    pub behind: u64,
    /// PR 본문.
    pub body: String,
    pub problem: Option<String>,
}

/// PR 만들기의 결과. 만들지 못했으면 까닭(problem)만 있다.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// 초안인지. 저장소가 초안을 받지 않으면 보통 PR이다.
    pub draft: bool,
    pub problem: Option<String>,
}

words!(Judgment, Real = "real", NotReal = "not_real", Unsure = "unsure");
words!(AppVerdict, Pass = "pass", Fail = "fail", EnvError = "env_error");

/// 단계 결과의 칸을 읽는다. what은 오류의 글에 쓰는 이름이다.
struct Reader<'a> {
    what: &'static str,
    items: &'a Map<String, Value>,
}

impl<'a> Reader<'a> {
    fn new(what: &'static str, value: &'a Value) -> Res<Reader<'a>> {
        value.as_object().map(|items| Reader { what, items }).map_or_else(|| environment(format!("{what}: JSON 객체가 아님")), Ok)
    }

    /// 없거나 null이면 None. 있으면 형식이 맞아야 한다.
    fn optional<T>(&self, key: &str, read: impl FnOnce(&'a Value) -> Option<T>) -> Res<Option<T>> {
        match self.items.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => read(value).map_or_else(|| environment(format!("{}: {key}의 형식이 다름", self.what)), |found| Ok(Some(found))),
        }
    }

    /// 판정에 쓰는 값.
    fn needed<T>(&self, key: &str, read: impl FnOnce(&'a Value) -> Option<T>) -> Res<T> {
        self.optional(key, read)?.map_or_else(|| environment(format!("{}: {key} 없음", self.what)), Ok)
    }

    /// 보여 주기만 하는 값.
    fn shown<T: Default>(&self, key: &str, read: impl FnOnce(&'a Value) -> Option<T>) -> Res<T> {
        Ok(self.optional(key, read)?.unwrap_or_default())
    }

    /// 판정에 쓰는 목록. 항목마다 parse로 읽는다.
    fn list<T>(&self, key: &str, parse: impl Fn(&'a Value) -> Res<T>) -> Res<Vec<T>> {
        self.needed(key, Value::as_array)?.iter().map(parse).collect()
    }

    /// 읽은 칸을 뺀 나머지. 순서를 지킨다.
    fn rest(&self, known: &[&str]) -> Map<String, Value> {
        self.items.iter().filter(|(key, _)| !known.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect()
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(String::from)
}

fn texts(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(text).collect()
}

/// 앞에 둘 칸 뒤에 나머지를 붙인다.
fn with_rest(mut front: Value, rest: Map<String, Value>) -> Value {
    if let Some(items) = front.as_object_mut() {
        items.extend(rest);
    }
    front
}

impl TryFrom<Value> for Fixed {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Fixed> {
        let read = Reader::new("고치기 결과", &value)?;
        Ok(Fixed {
            blocked: read.needed("blocked", text)?,
            cause: read.shown("cause", text)?,
            change: read.shown("change", text)?,
            tests: read.shown("tests", texts)?,
            cost_usd: read.optional("cost_usd", Value::as_f64)?,
            forbidden: read.needed("forbidden", texts)?,
            changed: read.needed("changed", Value::as_bool)?,
            digest: read.optional("digest", text)?,
        })
    }
}

impl From<Fixed> for Value {
    fn from(fixed: Fixed) -> Value {
        let mut value = json!({"blocked": fixed.blocked, "cause": fixed.cause, "change": fixed.change, "tests": fixed.tests,
            "cost_usd": fixed.cost_usd, "forbidden": fixed.forbidden, "changed": fixed.changed});
        if let Some(digest) = fixed.digest {
            value["digest"] = json!(digest);
        }
        value
    }
}

impl TryFrom<&Value> for Finding {
    type Error = Fault;
    fn try_from(value: &Value) -> Res<Finding> {
        let read = Reader::new("지적", value)?;
        Ok(Finding { file: read.shown("file", text)?, problem: read.shown("problem", text)?, scenario: read.shown("scenario", text)? })
    }
}

impl From<Finding> for Value {
    fn from(finding: Finding) -> Value {
        json!({"file": finding.file, "problem": finding.problem, "scenario": finding.scenario})
    }
}

impl TryFrom<Value> for Reviewed {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Reviewed> {
        let read = Reader::new("검토 결과", &value)?;
        Ok(Reviewed { findings: read.list("findings", Finding::try_from)?, cost_usd: read.optional("cost_usd", Value::as_f64)? })
    }
}

impl From<Reviewed> for Value {
    fn from(reviewed: Reviewed) -> Value {
        let findings: Vec<Value> = reviewed.findings.into_iter().map(Value::from).collect();
        json!({"findings": findings, "cost_usd": reviewed.cost_usd})
    }
}

impl TryFrom<&Value> for Verdict {
    type Error = Fault;
    fn try_from(value: &Value) -> Res<Verdict> {
        let read = Reader::new("지적 확인의 판정", value)?;
        Ok(Verdict {
            problem: read.shown("problem", text)?,
            verdict: read.needed("verdict", |value| value.as_str().and_then(Judgment::parse))?,
            reason: read.shown("reason", text)?,
        })
    }
}

impl From<Verdict> for Value {
    fn from(verdict: Verdict) -> Value {
        json!({"problem": verdict.problem, "verdict": verdict.verdict.text(), "reason": verdict.reason})
    }
}

impl TryFrom<Value> for Confirmed {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Confirmed> {
        let read = Reader::new("지적 확인 결과", &value)?;
        Ok(Confirmed { verdicts: read.list("verdicts", Verdict::try_from)?, cost_usd: read.optional("cost_usd", Value::as_f64)? })
    }
}

impl From<Confirmed> for Value {
    fn from(confirmed: Confirmed) -> Value {
        let verdicts: Vec<Value> = confirmed.verdicts.into_iter().map(Value::from).collect();
        json!({"verdicts": verdicts, "cost_usd": confirmed.cost_usd})
    }
}

impl TryFrom<&Value> for Check {
    type Error = Fault;
    fn try_from(value: &Value) -> Res<Check> {
        let read = Reader::new("앱 실행 확인의 실패 항목", value)?;
        Ok(Check { id: read.needed("id", text)?, rest: read.rest(&["id"]) })
    }
}

impl From<Check> for Value {
    fn from(check: Check) -> Value {
        with_rest(json!({"id": check.id}), check.rest)
    }
}

impl TryFrom<&Value> for Metric {
    type Error = Fault;
    fn try_from(value: &Value) -> Res<Metric> {
        let read = Reader::new("앱 실행 확인의 요청 측정", value)?;
        let number = |value: &Value| value.as_number().cloned();
        Ok(Metric { queries: read.needed("queries", number)?, ms: read.needed("ms", number)?, rest: read.rest(&["queries", "ms"]) })
    }
}

impl From<Metric> for Value {
    fn from(metric: Metric) -> Value {
        with_rest(json!({"queries": metric.queries, "ms": metric.ms}), metric.rest)
    }
}

impl From<Shot> for Value {
    fn from(shot: Shot) -> Value {
        json!({"file": shot.file, "code": shot.code})
    }
}

fn shot(value: &Value) -> Option<Shot> {
    value.is_object().then(|| Shot { file: text(&value["file"]), code: value["code"].as_i64() })
}

impl TryFrom<Value> for Screens {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Screens> {
        let screen = |item: &Value| Screen {
            id: text(&item["id"]).unwrap_or_default(),
            name: text(&item["name"]).unwrap_or_default(),
            before: shot(&item["before"]),
            after: shot(&item["after"]),
            note: text(&item["note"]),
        };
        Ok(Screens {
            screens: value["screens"].as_array().into_iter().flatten().map(screen).collect(),
            more: value["more"].as_u64().unwrap_or(0),
            problem: text(&value["problem"]),
        })
    }
}

impl From<Screens> for Value {
    fn from(taken: Screens) -> Value {
        let screen = |screen: Screen| {
            json!({"id": screen.id, "name": screen.name, "before": screen.before.map(Value::from), "after": screen.after.map(Value::from),
                "note": screen.note})
        };
        let screens: Vec<Value> = taken.screens.into_iter().map(screen).collect();
        json!({"screens": screens, "more": taken.more, "problem": taken.problem})
    }
}

impl TryFrom<Value> for Published {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Published> {
        let read = Reader::new("올리기 결과", &value)?;
        if let Some(problem) = read.optional("problem", text)? {
            return Ok(Published { problem: Some(problem), ..Default::default() });
        }
        Ok(Published {
            repository: read.optional("repository", text)?,
            branch: read.needed("branch", text)?,
            commit: read.needed("commit", text)?,
            target: read.needed("target", text)?,
            behind: read.needed("behind", Value::as_u64)?,
            body: read.needed("body", text)?,
            problem: None,
        })
    }
}

impl From<Published> for Value {
    fn from(done: Published) -> Value {
        if let Some(problem) = done.problem {
            return json!({"problem": problem});
        }
        let mut value =
            json!({"branch": done.branch, "commit": done.commit, "target": done.target, "behind": done.behind, "body": done.body});
        if let Some(repository) = done.repository {
            value["repository"] = json!(repository);
        }
        value
    }
}

impl TryFrom<Value> for PullRequest {
    type Error = Fault;
    fn try_from(value: Value) -> Res<PullRequest> {
        let read = Reader::new("PR 만들기 결과", &value)?;
        if let Some(problem) = read.optional("problem", text)? {
            return Ok(PullRequest { problem: Some(problem), ..Default::default() });
        }
        Ok(PullRequest {
            number: read.needed("number", Value::as_u64)?,
            url: read.needed("url", text)?,
            draft: read.needed("draft", Value::as_bool)?,
            problem: None,
        })
    }
}

impl From<PullRequest> for Value {
    fn from(made: PullRequest) -> Value {
        match made.problem {
            Some(problem) => json!({"problem": problem}),
            None => json!({"number": made.number, "url": made.url, "draft": made.draft}),
        }
    }
}

const APP_FIELDS: [&str; 7] = ["verdict", "passed", "failed", "problem", "metrics", "completed", "pace"];

impl TryFrom<Value> for AppResult {
    type Error = Fault;
    fn try_from(value: Value) -> Res<AppResult> {
        let read = Reader::new("앱 실행 확인 결과", &value)?;
        let metrics = read.optional("metrics", Value::as_object)?.into_iter().flatten();
        let result = AppResult {
            verdict: read.needed("verdict", |value| value.as_str().and_then(AppVerdict::parse))?,
            passed: read.needed("passed", Value::as_u64)?,
            failed: read.list("failed", Check::try_from)?,
            problem: read.optional("problem", text)?,
            metrics: metrics.map(|(name, metric)| Ok((name.clone(), Metric::try_from(metric)?))).collect::<Res<_>>()?,
            completed: read.optional("completed", Value::as_bool)?.unwrap_or(false),
            pace: read.optional("pace", text)?,
            rest: read.rest(&APP_FIELDS),
            order: read.items.keys().cloned().collect(),
        };
        if result.verdict == AppVerdict::Fail && result.failed.is_empty() {
            return environment("앱 실행 확인 결과: verdict가 fail인데 failed가 비어 있음");
        }
        Ok(result)
    }
}

impl From<AppResult> for Value {
    fn from(result: AppResult) -> Value {
        let failed: Vec<Value> = result.failed.into_iter().map(Value::from).collect();
        let metrics: Map<String, Value> = result.metrics.into_iter().map(|(name, metric)| (name, Value::from(metric))).collect();
        let mut items: Map<String, Value> = [
            ("verdict", json!(result.verdict.text())),
            ("passed", json!(result.passed)),
            ("failed", json!(failed)),
            ("problem", json!(result.problem)),
            ("metrics", json!(metrics)),
            ("completed", json!(result.completed)),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        if let Some(pace) = result.pace {
            items.insert("pace".into(), json!(pace));
        }
        items.extend(result.rest);
        // 결과 파일의 순서로 놓는다. 원래 없던 칸(이 프로그램이 더한 pace 등)은 뒤에 붙는다.
        let mut sorted: Map<String, Value> = result.order.iter().filter_map(|key| Some((key.clone(), items.shift_remove(key)?))).collect();
        sorted.append(&mut items);
        Value::Object(sorted)
    }
}

impl AppResult {
    pub fn metric(&self, name: &str) -> Option<&Metric> {
        self.metrics.iter().find(|(known, _)| known == name).map(|(_, metric)| metric)
    }
}

impl TryFrom<Value> for Problems {
    type Error = Fault;
    fn try_from(value: Value) -> Res<Problems> {
        texts(&value).map(Problems).map_or_else(|| environment("문제 목록: 글자의 목록이 아님"), Ok)
    }
}

impl From<Problems> for Value {
    fn from(problems: Problems) -> Value {
        json!(problems.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 화면 캡처의 값은 판정에 쓰지 않아, 칸이 없거나 모르는 칸이 있어도 읽는다.
    #[test]
    fn screens_are_read_back_and_missing_fields_are_empty() {
        let after = Shot { file: Some("01-after.png".into()), code: Some(200) };
        let screen = Screen {
            id: "a".into(),
            name: "가".into(),
            before: Some(Shot { file: None, code: Some(500) }),
            after: Some(after),
            note: None,
        };
        let taken = Screens { screens: vec![screen], more: 2, problem: Some("p".into()) };
        assert_eq!(Screens::try_from(Value::from(taken.clone())).unwrap(), taken);
        assert_eq!(Screens::try_from(json!({})).unwrap(), Screens::default());
        let odd = Screens::try_from(json!({"screens": [{"id": "a", "before": "x", "extra": 1}], "more": "많음"})).unwrap();
        assert_eq!((odd.screens, odd.more), (vec![Screen { id: "a".into(), ..Default::default() }], 0));
    }

    fn fixed() -> Value {
        json!({"blocked": "", "cause": "c", "change": "d", "tests": ["T.a"], "cost_usd": 0.25, "forbidden": [], "changed": true})
    }

    fn app() -> Value {
        json!({"verdict": "fail", "source": "/tmp/s", "seconds": 61.5, "passed": 12,
            "failed": [{"id": "GET /a", "expected": 200, "actual": 500, "reproduce": "curl /a"}], "problem": null,
            "metrics": {"list": {"queries": 8, "ms": 10.0}, "search": {"queries": 3, "ms": 12.5}}, "completed": true, "notes": ["n"]})
    }

    fn without(mut value: Value, key: &str) -> Value {
        value.as_object_mut().unwrap().shift_remove(key);
        value
    }

    #[test]
    fn missing_needed_value_is_an_environment_error() {
        for key in ["blocked", "forbidden", "changed"] {
            assert!(matches!(Fixed::try_from(without(fixed(), key)), Err(Fault::Environment(_))), "{key}");
        }
        for key in ["verdict", "passed", "failed"] {
            assert!(matches!(AppResult::try_from(without(app(), key)), Err(Fault::Environment(_))), "{key}");
        }
        assert!(Reviewed::try_from(json!({"cost_usd": 0.1})).is_err() && Confirmed::try_from(json!({"cost_usd": 0.1})).is_err());
        assert!(Confirmed::try_from(json!({"verdicts": [{"problem": "p", "reason": "r"}]})).is_err());
        assert!(AppResult::try_from(json!({"verdict": "fail", "passed": 1, "failed": [{"actual": 1}]})).is_err());
        assert!(Problems::try_from(json!({"a": 1})).is_err());
    }

    #[test]
    fn failing_verdict_needs_failed_items() {
        let empty = json!({"verdict": "fail", "passed": 3, "failed": [], "completed": true});
        assert!(matches!(AppResult::try_from(empty), Err(Fault::Environment(_))));
        assert!(AppResult::try_from(app()).is_ok());
    }

    #[test]
    fn wrong_kind_of_value_is_refused() {
        let mut changed = fixed();
        changed["changed"] = json!("yes");
        assert!(Fixed::try_from(changed).is_err());
        let mut verdict = app();
        verdict["verdict"] = json!("ok");
        assert!(AppResult::try_from(verdict).is_err());
        let mut metric = app();
        metric["metrics"]["list"]["queries"] = json!("8");
        assert!(AppResult::try_from(metric).is_err());
        assert!(Fixed::try_from(json!([])).is_err());
    }

    #[test]
    fn values_only_shown_or_counted_may_be_missing() {
        let found = Fixed::try_from(json!({"blocked": "", "forbidden": [], "changed": false})).unwrap();
        assert_eq!((found.cause.as_str(), found.tests.len(), found.cost_usd), ("", 0, None));
        let found = AppResult::try_from(json!({"verdict": "pass", "passed": 0, "failed": []})).unwrap();
        assert!(!found.completed && found.metrics.is_empty() && found.problem.is_none() && found.pace.is_none());
    }

    #[test]
    fn saving_keeps_every_item() {
        assert_eq!(Value::from(Fixed::try_from(fixed()).unwrap()), fixed());
        let mut with_digest = fixed();
        with_digest["digest"] = json!("abc");
        assert_eq!(Value::from(Fixed::try_from(with_digest.clone()).unwrap()), with_digest);
        let mut result = AppResult::try_from(app()).unwrap();
        assert_eq!(Value::from(result.clone()).to_string(), app().to_string());
        result.pace = Some("quiet".into());
        let saved = Value::from(result);
        assert_eq!(saved.as_object().unwrap().keys().next_back().unwrap(), "pace");
        assert_eq!(AppResult::try_from(saved.clone()).map(Value::from).unwrap().to_string(), saved.to_string());
        let review = json!({"findings": [{"file": "A.java", "problem": "p", "scenario": "s"}], "cost_usd": null});
        assert_eq!(Value::from(Reviewed::try_from(review.clone()).unwrap()), review);
        let confirmed = json!({"verdicts": [{"problem": "p", "verdict": "not_real", "reason": "r"}], "cost_usd": 0.5});
        assert_eq!(Value::from(Confirmed::try_from(confirmed.clone()).unwrap()), confirmed);
    }

    #[test]
    fn failed_item_keeps_its_order() {
        let check =
            json!({"id": "GET /a", "expected": 200, "actual": 500, "error": {"origin": "app-log"}, "reproduce": "r", "evidence": []});
        let saved = Value::from(Check::try_from(&check).unwrap());
        assert_eq!(saved.to_string(), check.to_string());
    }
}
