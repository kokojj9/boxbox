//! 관문의 판정. 단계의 결과를 받아 문제의 목록을 준다. 비어 있으면 통과다. 순서는 fix가 정한다.
use crate::fault::{Res, environment};
use crate::gradle::{State, Tests};
use crate::privacy::masked;
use crate::steps::{AppResult, AppVerdict, Check, Judgment, Verdict};
use serde_json::{Number, Value};
use std::collections::BTreeSet;

/// AI에 넘기는 실패 항목의 수와 항목마다의 글자 수.
const TOLD_CHECKS: usize = 20;
const TOLD_LENGTH: usize = 1500;

/// 새 테스트가 결함을 실제로 잡는지. before는 고치기 전 소스에 새 테스트만 넣어 돌린 결과다.
/// classes는 더한 테스트 클래스(도움 클래스 제외)다. 고친 뒤 실행에 결과가 없으면 돌지 않게 하는 설정이 있는 것이라 고쳐서 나아진다.
pub fn new_test_problems(before_state: State, before: &Tests, after_state: State, after: &Tests, classes: &[String]) -> Vec<String> {
    if after_state != State::Ran {
        return vec![format!("고친 뒤 새 테스트를 돌리지 못함: {}", after_state.text())];
    }
    let mut problems: Vec<String> = after
        .iter()
        .filter(|(_, test)| test.status() != "passed")
        .map(|(name, test)| format!("{name}: 고친 뒤 {} {}", test.status(), first(test.message(), 300)))
        .collect();
    // 결과의 이름은 "클래스.메서드"이고, 안쪽 클래스(@Nested)는 "클래스$안쪽.메서드"다.
    let ran = |class: &str| after.keys().any(|name| name.strip_prefix(class).is_some_and(|rest| rest.starts_with(['.', '$'])));
    problems.extend(
        classes
            .iter()
            .filter(|class| !ran(class))
            .map(|class| format!("{class}: 고친 뒤 실행에 이 클래스의 테스트 결과가 없음(테스트가 돌지 않음)")),
    );
    if before_state != State::Ran {
        problems
            .push(format!("새 테스트가 고치기 전 코드에서 돌지 않음({}). 새로 만든 메서드나 클래스를 부르지 않는다", before_state.text()));
    } else if !before.values().any(|test| test.is_assertion()) {
        problems.push("고치기 전 코드에서 단언으로 실패하는 새 테스트가 없음. 결함을 잡는다는 증거가 없다".into());
    }
    problems
}

/// 바꾼 파일이 있고 테스트가 있는 모듈은 이번 실행의 결과가 있어야 한다. 없으면 그 모듈의 테스트가 돌지 않은 것이라 고쳐도 나아지지 않는다.
/// 값은 모두 Gradle 프로젝트 이름이다.
pub fn changed_modules_ran(changed: &BTreeSet<String>, tested: &BTreeSet<String>, reported: &BTreeSet<String>) -> Res<()> {
    let missing: Vec<&str> =
        changed.iter().filter(|module| tested.contains(*module) && !reported.contains(*module)).map(String::as_str).collect();
    if missing.is_empty() {
        return Ok(());
    }
    environment(format!("전체 테스트: 바꾼 모듈의 테스트 결과가 없음(테스트가 돌지 않음): {}", missing.join(", ")))
}

/// 고친 뒤 실패한 기존 테스트 가운데 고치기 전에는 실패하지 않던 것.
pub fn regressions<'a>(after: &'a Tests, before_rerun: &Tests) -> Vec<&'a String> {
    let failed = |tests: &Tests, name: &str| tests.get(name).is_some_and(|test| test.status() == "failed");
    after.keys().filter(|name| failed(after, name) && !failed(before_rerun, name)).collect()
}

/// 앱 실행 확인이 도중에 멈췄으면, 새 실패가 없어도 화면 값을 확인한 것이 아니다.
pub fn unchecked(result: &AppResult) -> Vec<String> {
    if result.completed {
        return vec![];
    }
    let stopped = result.failed.last().map_or(String::new(), |check| Value::from(check.id.as_str()).to_string());
    vec![format!("앱 실행 확인이 도중에 멈춰 화면 값을 확인하지 못함(통과 {}, 멈춘 곳 {stopped})", result.passed)]
}

/// 고치기 전 소스에서 앱 실행 확인이 도중에 멈췄으면, 고친 뒤의 실패가 수정 탓인지 견줄 기준이 없다. 멈출 까닭과 멈춘 항목.
pub fn no_baseline(before: &AppResult) -> Vec<String> {
    if before.completed {
        return vec![];
    }
    let mut reasons = vec![format!("고치기 전 앱 실행 확인이 도중에 멈춰 고친 뒤와 견줄 기준이 없음(통과 {})", before.passed)];
    reasons.extend(before.failed.last().map(|check| format!("멈춘 항목: {}", told(check))));
    reasons
}

pub fn first(text: &str, length: usize) -> String {
    text.chars().take(length).collect()
}

/// AI에 넘길 실패 항목. 실행마다 바뀌는 값을 빼서, 같은 문제가 두 번 나오면 같은 글이 되게 한다.
pub fn told(check: &Check) -> String {
    let mut check = Value::from(check.clone());
    if let Some(error) = check.get_mut("error").and_then(Value::as_object_mut) {
        for key in ["count", "more", "log"] {
            error.shift_remove(key);
        }
        if let Some(request) = error.get_mut("request").and_then(Value::as_object_mut) {
            request.shift_remove("at");
        }
    }
    first(&masked(&check).to_string(), TOLD_LENGTH)
}

/// before가 없으면 비교할 앞 결과가 없는 것이다. 실패는 모두 새것이고 측정은 견주지 않는다.
/// 다른 문제 없이 after가 끝까지 돌지 않았으면, before도 도중에 멈춘 경우 말고는 문제다.
pub fn app_problems(before: Option<&AppResult>, after: &AppResult) -> Res<Vec<String>> {
    if after.verdict == AppVerdict::EnvError {
        return environment(after.problem.as_deref().unwrap_or("앱 실행 확인의 환경 문제"));
    }
    let known: BTreeSet<&str> = before.into_iter().flat_map(|before| &before.failed).map(|check| check.id.as_str()).collect();
    let new: Vec<&Check> = after.failed.iter().filter(|check| !known.contains(check.id.as_str())).collect();
    let mut problems: Vec<String> = new.iter().take(TOLD_CHECKS).map(|check| told(check)).collect();
    if new.len() > TOLD_CHECKS {
        problems.push(format!("그 밖의 실패 {}개", new.len() - TOLD_CHECKS));
    }
    for (name, old) in before.into_iter().flat_map(|before| &before.metrics) {
        let Some(new) = after.metric(name) else { continue };
        let number = |value: &Number| value.as_f64().unwrap_or(0.0);
        if number(&new.queries) > number(&old.queries) {
            problems.push(format!("{name} 요청의 DB 조회가 {}번에서 {}번으로 늘어남", old.queries, new.queries));
        }
        // 응답이 몇 밀리초라 흔들림이 크다. 비율과 함께 20밀리초 넘게 늘었을 때만 본다.
        // 맥의 상태에 따라 다른 속도로 돌았으면 시간을 견줄 수 없다.
        let (old_ms, new_ms) = (number(&old.ms), number(&new.ms));
        if before.is_some_and(|before| before.pace == after.pace) && new_ms > old_ms * 1.1 && new_ms > old_ms + 20.0 {
            problems.push(format!("{name} 요청이 {}ms에서 {}ms로 느려짐", old.ms, new.ms));
        }
    }
    // 다른 문제 없이 도중에 멈췄으면 통과가 아니다. 앞 결과도 도중에 멈췄으면 fix가 정한다(no_baseline, allow_unchecked).
    if problems.is_empty() && before.is_none_or(|before| before.completed) {
        problems.extend(unchecked(after));
    }
    Ok(problems)
}

/// 멈추거나 다시 고칠 까닭. 비어 있으면 받아들인다.
pub fn reasons(problems: Vec<String>, verdicts: &[Verdict]) -> Vec<String> {
    if !problems.is_empty() {
        return problems;
    }
    verdicts
        .iter()
        .filter(|verdict| verdict.verdict != Judgment::NotReal)
        .map(|verdict| format!("{} ({}: {})", verdict.problem, verdict.verdict.text(), verdict.reason))
        .collect()
}

/// 병합 직전의 확인(게시할 때 쓴다). 검토하고 시험한 것과 지금 병합할 것이 같은지 본다.
pub fn publish_problems(facts: &Value, target_branch: &str, required_checks: &[String]) -> Vec<String> {
    let mut problems = Vec::new();
    if target_branch.is_empty() || facts["target"] != target_branch {
        problems.push(format!("대상 브랜치가 {target_branch}이 아님: {}", facts["target"].as_str().unwrap_or("없음")));
    }
    if facts["head"].is_null() || facts["head"] != facts["reviewed_head"] {
        problems.push("검토한 뒤 원본 커밋이 바뀜".into());
    }
    if facts["base"].is_null() || facts["base"] != facts["tested_base"] {
        problems.push("시험한 뒤 대상 브랜치가 바뀜".into());
    }
    problems.extend(
        required_checks
            .iter()
            .filter(|name| facts["checks"][name.as_str()] != "success")
            .map(|name| format!("CI {name}: {}", facts["checks"][name.as_str()].as_str().unwrap_or("없음"))),
    );
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::Fault;
    use crate::gradle::Outcome;
    use serde_json::json;

    fn bad() -> Outcome {
        Outcome::Failed { kind: "java.lang.AssertionError".into(), message: "expected 1".into() }
    }

    fn boom() -> Outcome {
        Outcome::Failed { kind: "java.lang.NullPointerException".into(), message: String::new() }
    }

    fn tests(rows: &[(&str, Outcome)]) -> Tests {
        rows.iter().map(|(name, test)| (name.to_string(), test.clone())).collect()
    }

    fn problems(before: &[(&str, Outcome)], after: &[(&str, Outcome)]) -> Vec<String> {
        new_test_problems(State::Ran, &tests(before), State::Ran, &tests(after), &[])
    }

    #[test]
    fn new_test_fails_before_and_passes_after() {
        assert!(problems(&[("T.a", bad()), ("T.b", Outcome::Passed)], &[("T.a", Outcome::Passed), ("T.b", Outcome::Passed)]).is_empty());
    }

    #[test]
    fn new_test_that_never_failed_by_assertion_proves_nothing() {
        assert!(!problems(&[("T.a", Outcome::Passed)], &[("T.a", Outcome::Passed)]).is_empty());
        assert!(!problems(&[("T.a", boom())], &[("T.a", Outcome::Passed)]).is_empty());
        assert!(!problems(&[], &[]).is_empty());
        assert!(!new_test_problems(State::CompileError, &tests(&[]), State::Ran, &tests(&[("T.a", Outcome::Passed)]), &[]).is_empty());
    }

    #[test]
    fn failure_or_skip_after_the_fix() {
        assert!(!problems(&[("T.a", bad())], &[("T.a", bad())]).is_empty());
        assert!(!problems(&[("T.a", bad())], &[("T.a", Outcome::Passed), ("T.b", Outcome::Skipped)]).is_empty());
    }

    #[test]
    fn only_failures_that_passed_before_the_fix_count() {
        let after = tests(&[("A.a", bad()), ("A.b", bad()), ("A.c", Outcome::Passed)]);
        assert_eq!(regressions(&after, &tests(&[("A.a", Outcome::Passed), ("A.b", bad())])), ["A.a"]);
        assert_eq!(regressions(&after, &tests(&[("A.a", Outcome::Passed)])), ["A.a", "A.b"]);
    }

    #[test]
    fn added_test_class_needs_results_after_the_fix() {
        let before = tests(&[("p.ATest.a", bad())]);
        let after = tests(&[("p.ATest.a", Outcome::Passed), ("p.OTest$Inner.b", Outcome::Passed), ("p.ATestMore.c", Outcome::Passed)]);
        let classes = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<Vec<_>>();
        assert!(new_test_problems(State::Ran, &before, State::Ran, &after, &classes(&["p.ATest", "p.OTest"])).is_empty());
        let found = new_test_problems(State::Ran, &before, State::Ran, &after, &classes(&["p.ATest", "p.NTest", "p.ATestM"]));
        assert!(found.len() == 2 && found[0].starts_with("p.NTest: ") && found[1].starts_with("p.ATestM: "), "{found:?}");
    }

    #[test]
    fn changed_module_with_tests_needs_results_of_this_run() {
        let set = |names: &[&str]| names.iter().map(|name| name.to_string()).collect::<BTreeSet<String>>();
        assert_eq!(changed_modules_ran(&set(&[":user", ":common"]), &set(&[":user", ":admin"]), &set(&[":user"])), Ok(()));
        assert_eq!(changed_modules_ran(&set(&[":common"]), &set(&[":user"]), &set(&[])), Ok(()));
        let found = changed_modules_ran(&set(&[":user", ":web"]), &set(&[":user", ":web", ":admin"]), &set(&[":admin"]));
        assert!(matches!(&found, Err(Fault::Environment(message)) if message.contains(":user, :web")), "{found:?}");
    }

    fn parsed(value: Value) -> AppResult {
        AppResult::try_from(value).unwrap()
    }

    fn result(failed: &[&str], metrics: Value) -> AppResult {
        let failed: Vec<Value> = failed.iter().map(|id| json!({"id": id})).collect();
        let verdict = if failed.is_empty() { "pass" } else { "fail" };
        parsed(json!({"verdict": verdict, "passed": 0, "failed": failed, "problem": null, "metrics": metrics, "completed": true}))
    }

    #[test]
    fn only_new_app_failures_count_and_many_are_cut() {
        let none = json!({});
        assert!(app_problems(Some(&result(&["old"], none.clone())), &result(&["old"], none.clone())).unwrap().is_empty());
        assert_eq!(app_problems(Some(&result(&["old"], none.clone())), &result(&["old", "new"], none.clone())).unwrap().len(), 1);
        let many: Vec<String> = (0..50).map(|number| number.to_string()).collect();
        let cut =
            app_problems(Some(&result(&[], none.clone())), &result(&many.iter().map(String::as_str).collect::<Vec<_>>(), none)).unwrap();
        assert!(cut.len() == TOLD_CHECKS + 1 && cut.last().unwrap().contains("30"));
        assert_eq!(app_problems(None, &result(&["old"], json!({}))).unwrap().len(), 1);
    }

    #[test]
    fn slower_requests_count() {
        let timed = |queries: i32, ms: f64| result(&[], json!({"list": {"queries": queries, "ms": ms}}));
        let count = |after: AppResult| app_problems(Some(&timed(8, 10.0)), &after).unwrap().len();
        assert_eq!([count(timed(8, 14.0)), count(timed(20, 10.0)), count(timed(8, 60.0))], [0, 1, 1]);
        let mut quiet = timed(8, 60.0);
        quiet.pace = Some("quiet".into());
        assert_eq!(count(quiet), 0);
        assert_eq!(app_problems(None, &timed(20, 60.0)).unwrap().len(), 0);
    }

    /// 앞 결과가 끝까지 돌았거나 앞 결과가 없는데 뒤 결과가 도중에 멈췄으면 통과가 아니다.
    /// 앞 결과도 도중에 멈췄으면 여기서 보지 않는다(fix의 no_baseline과 allow_unchecked가 정한다).
    #[test]
    fn check_that_did_not_finish_is_a_problem() {
        let finished = |completed: bool| {
            parsed(json!({"verdict": "pass", "passed": 3, "failed": [], "problem": null, "metrics": {}, "completed": completed}))
        };
        assert!(!app_problems(None, &finished(false)).unwrap().is_empty());
        assert!(!app_problems(Some(&finished(true)), &finished(false)).unwrap().is_empty());
        assert!(app_problems(Some(&finished(false)), &finished(false)).unwrap().is_empty());
        assert!(app_problems(Some(&finished(true)), &finished(true)).unwrap().is_empty());
        assert!(app_problems(None, &finished(true)).unwrap().is_empty());
    }

    #[test]
    fn environment_problem_is_not_a_code_problem() {
        let after = parsed(json!({"verdict": "env_error", "passed": 0, "problem": "DB", "failed": [], "metrics": {}}));
        assert_eq!(app_problems(Some(&result(&[], json!({}))), &after), Err(Fault::Environment("DB".into())));
    }

    fn check(at: &str, line: i32) -> Check {
        Check::try_from(&json!({"id": "GET /a", "actual": 500, "error": {"origin": "app-log", "request": {"path": "/a", "at": at}, "exceptions": ["a.B"], "count": line,
            "more": line, "log": {"lines": [line]}}, "evidence": ["kim@example.com 010-1234-5678", "password = \"hunter2hunter2\""]}))
        .unwrap()
    }

    #[test]
    fn told_item_is_the_same_every_run_and_masked() {
        let text = told(&check("10:00", 1));
        assert_eq!(text, told(&check("11:11", 99)));
        assert!(text.contains("a.B"));
        for hidden in ["kim@example.com", "010-1234-5678", "hunter2"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
        assert!(told(&Check::try_from(&json!({"id": "GET /b"})).unwrap()).contains("GET /b"));
    }

    #[test]
    fn check_that_stopped_early_is_not_a_pass() {
        assert!(!unchecked(&parsed(json!({"verdict": "fail", "completed": false, "passed": 2, "failed": [{"id": "migrate"}]}))).is_empty());
        assert!(unchecked(&parsed(json!({"verdict": "fail", "completed": true, "passed": 740, "failed": [{"id": "x"}]}))).is_empty());
        assert!(no_baseline(&parsed(json!({"verdict": "fail", "completed": true, "passed": 740, "failed": [{"id": "x"}]}))).is_empty());
        let stopped = no_baseline(&parsed(json!({"verdict": "fail", "completed": false, "passed": 2, "failed": [{"id": "migrate"}]})));
        assert!(stopped.len() == 2 && stopped[1] == r#"멈춘 항목: {"id":"migrate"}"#, "{stopped:?}");
    }

    /// 구조체로 바꾸기 전과 같은 글이 나와야 한다. 기대값은 바꾸기 전의 코드로 뽑았다.
    #[test]
    fn texts_are_the_same_as_before() {
        let check = json!({"id": "GET /a", "expected": 200, "actual": 500, "error": {"origin": "app-log", "kind": "request",
            "request": {"method": "GET", "path": "/a", "account": "buyer", "at": "10:00"}, "exceptions": ["a.B"], "count": 3, "more": 1,
            "log": {"path": "x.log", "lines": [1, 2]}, "message": "kim@example.com 없음"}, "reproduce": "curl /a", "evidence": ["010-1234-5678"]});
        assert_eq!(
            told(&Check::try_from(&check).unwrap()),
            r#"{"id":"GET /a","expected":200,"actual":500,"error":{"origin":"app-log","kind":"request","request":{"method":"GET","path":"/a","account":"buyer"},"exceptions":["a.B"],"message":"(이메일) 없음"},"reproduce":"curl /a","evidence":["(전화번호)"]}"#
        );
        let stopped = |failed: Value| {
            let verdict = if failed == json!([]) { "pass" } else { "fail" };
            unchecked(&parsed(json!({"verdict": verdict, "completed": false, "passed": 2, "failed": failed})))
        };
        assert_eq!(
            stopped(json!([{"id": "migrate"}])),
            ["앱 실행 확인이 도중에 멈춰 화면 값을 확인하지 못함(통과 2, 멈춘 곳 \"migrate\")"]
        );
        assert_eq!(stopped(json!([])), ["앱 실행 확인이 도중에 멈춰 화면 값을 확인하지 못함(통과 2, 멈춘 곳 )"]);
        let before = parsed(json!({"verdict": "pass", "passed": 1, "failed": [], "problem": null,
            "metrics": {"list": {"queries": 8, "ms": 10.0}, "search": {"queries": 3, "ms": 12.5}}, "completed": true, "pace": "normal"}));
        let after = parsed(json!({"verdict": "fail", "passed": 1, "failed": [{"id": "x", "actual": 1}], "problem": null,
            "metrics": {"list": {"queries": 9, "ms": 40.5}, "search": {"queries": 3, "ms": 90}}, "completed": true, "pace": "normal"}));
        assert_eq!(
            app_problems(Some(&before), &after).unwrap(),
            [
                r#"{"id":"x","actual":1}"#,
                "list 요청의 DB 조회가 8번에서 9번으로 늘어남",
                "list 요청이 10.0ms에서 40.5ms로 느려짐",
                "search 요청이 12.5ms에서 90ms로 느려짐"
            ]
        );
        let verdict = |problem: &str, verdict: Judgment, reason: &str| Verdict { problem: problem.into(), verdict, reason: reason.into() };
        assert_eq!(
            reasons(vec![], &[verdict("p", Judgment::Unsure, "r"), verdict("q", Judgment::Real, "s")]),
            ["p (unsure: r)", "q (real: s)"]
        );
    }

    #[test]
    fn publishing_needs_the_reviewed_and_tested_revision() {
        let facts = json!({"target": "develop", "head": "h", "reviewed_head": "h", "base": "b", "tested_base": "b", "checks": {"build": "success", "lint": "success"}});
        let needed = ["build", "lint"].map(String::from);
        assert!(publish_problems(&facts, "develop", &needed).is_empty());
        assert!(!publish_problems(&facts, "", &needed).is_empty());
        for (key, value) in [
            ("target", json!("main")),
            ("head", json!("x")),
            ("base", json!("x")),
            ("checks", json!({"build": "success"})),
            ("checks", json!({"build": "cancelled", "lint": "success"})),
        ] {
            let mut changed = facts.clone();
            changed[key] = value;
            assert!(!publish_problems(&changed, "develop", &needed).is_empty(), "{key}");
        }
    }

    #[test]
    fn real_or_unsure_finding_stops() {
        let verdict = |verdict: Judgment| [Verdict { problem: "p".into(), verdict, reason: "r".into() }];
        assert_eq!(reasons(vec!["빌드 실패".into()], &[]), ["빌드 실패"]);
        assert!(!reasons(vec![], &verdict(Judgment::Real)).is_empty() && !reasons(vec![], &verdict(Judgment::Unsure)).is_empty());
        assert!(reasons(vec![], &verdict(Judgment::NotReal)).is_empty() && reasons(vec![], &[]).is_empty());
    }
}
