//! 작업 목록에서 메뉴 막대에 보일 것과 알릴 것을 정한다.
//!
//! - 결정 필요는 상태가 stopped나 paused인 작업이다.
//! - 처음 읽은 목록은 알리지 않고 기준으로 삼는다. 그 뒤로는 상태가 바뀐 작업만 한 번 알린다.
//! - 서버가 꺼진 동안에는 기준을 그대로 둔다. 그사이 바뀐 것은 다시 켜졌을 때 알린다.
use serde_json::Value;
use std::collections::HashMap;

/// 메뉴 한 줄에 보이는 제목의 글자 수.
const LABEL: usize = 40;

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    id: i64,
    kind: String,
    title: String,
    status: String,
    reasons: Vec<String>,
}

/// 메뉴 막대에 보일 것. pending은 결정 필요 작업의 번호와 제목이다.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub online: bool,
    pub pending: Vec<(i64, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub job: i64,
    pub title: String,
    pub body: String,
}

/// 앞서 본 작업마다의 알릴 만한 상태. 아직 목록을 읽지 못했으면 None이다.
#[derive(Default)]
pub struct Monitor {
    known: Option<HashMap<i64, Option<&'static str>>>,
}

pub fn parse(body: &str) -> Result<Vec<Job>, String> {
    let value: Value = serde_json::from_str(body).map_err(|error| error.to_string())?;
    let rows = value["jobs"].as_array().ok_or("작업 목록이 아닙니다")?;
    rows.iter()
        .map(|row| {
            let text = |key: &str| row[key].as_str().unwrap_or_default().to_string();
            let reasons = row["reasons"].as_array().into_iter().flatten().filter_map(|reason| reason.as_str().map(String::from)).collect();
            let id = row["id"].as_i64().ok_or("작업 번호가 없습니다")?;
            Ok(Job { id, kind: text("kind"), title: text("title"), status: text("status"), reasons })
        })
        .collect()
}

impl Job {
    fn is_pending(&self) -> bool {
        matches!(self.status.as_str(), "stopped" | "paused")
    }

    /// 알릴 만한 상태의 이름. 확인 작업의 통과는 알리지 않는다.
    fn news(&self) -> Option<&'static str> {
        match (self.status.as_str(), self.kind.as_str()) {
            _ if self.is_pending() => Some("결정 필요"),
            ("done", "fix") => Some("수정 통과"),
            _ => None,
        }
    }

    fn alert(&self) -> Option<Alert> {
        let body = match self.reasons.first() {
            _ if !self.is_pending() => "모든 검사를 통과함".into(),
            Some(reason) => headline(reason),
            None => "멈춘 이유가 기록되지 않음".into(),
        };
        self.news().map(|news| Alert { job: self.id, title: format!("{news}: {}", self.title), body })
    }
}

impl View {
    /// 아이콘 옆의 수. 0건이거나 서버가 꺼져 있으면 비운다.
    pub fn count(&self) -> String {
        if self.pending.is_empty() { String::new() } else { self.pending.len().to_string() }
    }
}

impl Monitor {
    /// 한 번 읽은 결과를 받아, 보일 것과 알릴 것을 돌려준다.
    pub fn see(&mut self, read: Result<Vec<Job>, String>) -> (View, Vec<Alert>) {
        let Ok(jobs) = read else { return (View::default(), Vec::new()) };
        let pending = jobs.iter().filter(|job| job.is_pending()).map(|job| (job.id, cut(&job.title))).collect();
        let before = self.known.replace(jobs.iter().map(|job| (job.id, job.news())).collect());
        let alerts = match before {
            Some(before) => jobs.iter().filter(|job| before.get(&job.id) != Some(&job.news())).filter_map(Job::alert).collect(),
            None => Vec::new(),
        };
        (View { online: true, pending }, alerts)
    }
}

fn cut(title: &str) -> String {
    if title.chars().count() <= LABEL { title.into() } else { format!("{}…", title.chars().take(LABEL - 1).collect::<String>()) }
}

/// 멈춘 이유의 첫머리 한 줄. 작업 화면(src/web/app.js의 headline)과 같은 규칙이다.
fn headline(reason: &str) -> String {
    let text = match serde_json::from_str::<Value>(reason) {
        Ok(check) if check.is_object() => failure(&check),
        _ => reason.into(),
    };
    let line = text.lines().next().unwrap_or_default();
    let asked = line.split_once(": ").map(|(head, _)| head).filter(|head| head.ends_with("필요") && !head.contains(':'));
    asked.or(line.split_once(". ").map(|(head, _)| head)).unwrap_or(line).into()
}

/// 앱 실행 확인이 찾은 실패를 글로 바꾼다.
fn failure(check: &Value) -> String {
    let short = |value: &Value| value.as_str().map_or_else(|| value.to_string(), String::from);
    match check["error"]["message"].as_str() {
        Some(message) => message.into(),
        None => format!("{}: 기대 {}, 실제 {}", short(&check["id"]), short(&check["expected"]), short(&check["actual"])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: i64, kind: &str, status: &str) -> String {
        reasoned(id, kind, status, "[]")
    }

    fn reasoned(id: i64, kind: &str, status: &str, reasons: &str) -> String {
        format!(r#"{{"id":{id},"project":"shop","kind":"{kind}","title":"작업 {id}","status":"{status}","reasons":{reasons}}}"#)
    }

    fn list(jobs: &[String]) -> Result<Vec<Job>, String> {
        parse(&format!(r#"{{"projects":["shop"],"watched":[],"jobs":[{}]}}"#, jobs.join(",")))
    }

    fn told(alerts: &[Alert]) -> Vec<(i64, &str)> {
        alerts.iter().map(|alert| (alert.job, alert.title.as_str())).collect()
    }

    #[test]
    fn only_stopped_and_paused_jobs_are_counted_and_listed() {
        let jobs = [
            job(5, "fix", "stopped"),
            job(4, "check", "running"),
            job(3, "check", "paused"),
            job(2, "fix", "waiting"),
            job(1, "fix", "done"),
        ];
        let (view, _) = Monitor::default().see(list(&jobs));
        assert_eq!(view, View { online: true, pending: vec![(5, "작업 5".into()), (3, "작업 3".into())] });
        assert_eq!(view.count(), "2");
    }

    #[test]
    fn no_number_when_nothing_is_pending_or_the_server_is_off() {
        let mut monitor = Monitor::default();
        assert_eq!(monitor.see(list(&[job(1, "fix", "done")])).0.count(), "");
        monitor.see(list(&[job(2, "fix", "stopped")]));
        let (view, alerts) = monitor.see(Err("연결 거절".into()));
        assert_eq!((view.online, view.count().as_str(), alerts.len()), (false, "", 0));
    }

    #[test]
    fn long_titles_are_cut_in_the_menu() {
        let long = job(1, "fix", "stopped").replace("작업 1", &"가".repeat(60));
        let (view, _) = Monitor::default().see(list(&[long]));
        assert_eq!(view.pending[0].1, format!("{}…", "가".repeat(39)));
    }

    #[test]
    fn what_was_there_at_the_start_is_not_told() {
        let jobs = [job(3, "check", "paused"), job(2, "fix", "stopped"), job(1, "fix", "done")];
        let (view, alerts) = Monitor::default().see(list(&jobs));
        assert_eq!((view.count().as_str(), told(&alerts)), ("2", vec![]));
    }

    #[test]
    fn a_job_that_comes_to_need_a_decision_is_told_once() {
        let mut monitor = Monitor::default();
        monitor.see(list(&[job(2, "check", "running"), job(1, "fix", "running")]));
        let stopped = [reasoned(2, "check", "stopped", r#"["앱이 뜨지 않음"]"#), job(1, "fix", "paused")];
        let (_, alerts) = monitor.see(list(&stopped));
        assert_eq!(told(&alerts), [(2, "결정 필요: 작업 2"), (1, "결정 필요: 작업 1")]);
        assert_eq!(alerts[0].body, "앱이 뜨지 않음");
        assert!(!alerts[1].body.is_empty());
        assert_eq!(told(&monitor.see(list(&stopped)).1), []);
    }

    #[test]
    fn a_job_that_stops_again_after_resuming_is_told_again() {
        let mut monitor = Monitor::default();
        for (status, count) in [("paused", 0), ("waiting", 0), ("running", 0), ("paused", 1), ("stopped", 0)] {
            assert_eq!(monitor.see(list(&[job(1, "fix", status)])).1.len(), count, "{status}");
        }
    }

    #[test]
    fn a_passed_fix_is_told_and_a_passed_check_is_not() {
        let mut monitor = Monitor::default();
        monitor.see(list(&[job(2, "check", "running"), job(1, "fix", "running")]));
        let done = [job(2, "check", "done"), job(1, "fix", "done")];
        assert_eq!(told(&monitor.see(list(&done)).1), [(1, "수정 통과: 작업 1")]);
        assert_eq!(told(&monitor.see(list(&done)).1), []);
    }

    #[test]
    fn a_job_first_seen_after_it_ended_is_told() {
        let mut monitor = Monitor::default();
        monitor.see(list(&[]));
        let (_, alerts) = monitor.see(list(&[job(3, "fix", "stopped"), job(2, "fix", "done"), job(1, "check", "done")]));
        assert_eq!(told(&alerts), [(3, "결정 필요: 작업 3"), (2, "수정 통과: 작업 2")]);
    }

    #[test]
    fn server_off_at_the_start_makes_the_first_answer_the_start() {
        let mut monitor = Monitor::default();
        assert!(!monitor.see(Err("연결 거절".into())).0.online);
        let (view, alerts) = monitor.see(list(&[job(1, "fix", "stopped")]));
        assert_eq!((view.online, view.count().as_str(), alerts.len()), (true, "1", 0));
    }

    #[test]
    fn what_changed_while_the_server_was_off_is_told_once_when_it_is_back() {
        let mut monitor = Monitor::default();
        monitor.see(list(&[job(2, "fix", "stopped"), job(1, "fix", "running")]));
        monitor.see(Err("연결 거절".into()));
        let later = [job(2, "fix", "stopped"), job(1, "fix", "stopped")];
        assert_eq!(told(&monitor.see(list(&later)).1), [(1, "결정 필요: 작업 1")]);
        monitor.see(Err("연결 거절".into()));
        assert_eq!(told(&monitor.see(list(&later)).1), []);
    }

    #[test]
    fn an_answer_of_another_shape_is_an_error() {
        assert!(parse("<html>").is_err());
        assert!(parse(r#"{"message":"이 화면의 주소가 아닙니다"}"#).is_err());
        assert!(parse(r#"{"jobs":[{"title":"번호 없음"}]}"#).is_err());
    }

    /// 작업 화면(src/web/app.js의 headline)과 같은 줄을 보인다.
    #[test]
    fn the_reason_is_one_line_like_on_the_page() {
        assert_eq!(headline("요구사항이나 범위 확인 필요: 고치지 않았습니다. 긴 설명"), "요구사항이나 범위 확인 필요");
        assert_eq!(headline("고치지 못했습니다. 까닭은 둘입니다.\n첫째"), "고치지 못했습니다");
        assert_eq!(headline("앱이 뜨지 않음\n기록"), "앱이 뜨지 않음");
        assert_eq!(headline(r#"{"id":"GET /a","expected":200,"actual":"오류","reproduce":"curl /a"}"#), "GET /a: 기대 200, 실제 오류");
        assert_eq!(headline(r#"{"id":"GET /a","error":{"message":"합계가 다름","where":"Cart.total"}}"#), "합계가 다름");
    }
}
