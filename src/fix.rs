//! 수정: 격리된 Claude가 고치고, 밖의 검사를 통과할 때까지 되풀이하고, 다른 Claude 둘이 검토한다. 로컬에서만 돈다.
//!
//! 문제 한 줄: id, sha(결함이 든 커밋), patch(정상 커밋에 결함을 심을 때만), symptom(AI에게 주는 증상), check(비공개 검사. cases.jsonl 옆의 checks/ 아래),
//!             project, project_dir, test_class
//! 결과: cases.jsonl 옆의 results.jsonl. 커밋, 푸시, 병합을 하지 않는다. 통과하면 소스 사본을 지우고, 통과하지 못하면 며칠 남긴다(source).
//!
//! 순서: 고치기 → 바꾼 파일 → 새 테스트의 실패와 통과 → 앱 실행 확인 → 검토 → 지적 확인 → 전체 테스트. 앞에서 걸리면 뒤로 가지 않는다.
//! 받아들이면 화면 캡처(찍는 프로젝트만). 판정이 끝난 뒤의 증거라 결과를 바꾸지 않는다.
//! 관문마다의 판정은 gates, 단계가 주고받는 값은 steps에 있다.
//! 멈춤: 허용하지 않은 변경, 바꾼 것 없음, 요구사항 확인 필요, 고치기 전 앱 확인이 도중에 멈춤, 같은 문제가 두 번, 3번 고쳐도 통과 못 함,
//!       환경 문제, 판정할 수 없는 지적
use crate::cases::{append_line, load_case};
use crate::clock::now;
use crate::fault::{Fault, Res};
use crate::gates::{app_problems, no_baseline, reasons};
use crate::journal::{Journal, Key, Memory, once, recalled};
use crate::project::Project;
use crate::screens;
use crate::session::Session;
use crate::source::{drop_copies, drop_expired, resolved};
use crate::steps::{AppResult, Judgment, Problems, Screens, Verdict, Work};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;

const ATTEMPTS: usize = 3;

pub const FIX: &str = "고치기";
pub const NEW_TESTS: &str = "새 테스트";
pub const APP_BEFORE: &str = "앱 확인(고치기 전)";
pub const APP_AFTER: &str = "앱 확인(고친 뒤)";
pub const REVIEW: &str = "검토";
pub const CONFIRM: &str = "지적 확인";
pub const FULL_TESTS: &str = "전체 테스트";
pub const GRADE: &str = "채점";
pub const SCREENS: &str = "화면 캡처";

/// 기계 검사. 앞 검사에서 문제가 나오면 뒤 검사를 돌리지 않는다. Ok는 고치는 쪽에 돌려줄 문제이고 비어 있으면 통과다.
/// 고치기 전 앱 확인이 도중에 멈췄으면 고친 뒤의 실패가 수정 탓인지 알 수 없어, 고친 뒤 확인을 하지 않고 Err로 멈출 까닭을 준다.
/// allow_unchecked면 멈추지 않고 견준다.
pub fn machine(
    work: &mut dyn Work,
    journal: &mut dyn Journal,
    attempt: usize,
    allow_unchecked: bool,
) -> Res<Result<Vec<String>, Vec<String>>> {
    let Problems(problems) = once(journal, Key(attempt, NEW_TESTS), || work.new_tests().map(Problems))?;
    if !problems.is_empty() {
        return Ok(Ok(problems));
    }
    let before = once(journal, Key(0, APP_BEFORE), || work.app_before())?;
    let gap = no_baseline(&before);
    if !allow_unchecked && !gap.is_empty() {
        return Ok(Err(gap));
    }
    app_problems(Some(&before), &once(journal, Key(attempt, APP_AFTER), || work.app_after())?).map(Ok)
}

/// 검토와 지적 확인.
pub fn review(work: &mut dyn Work, journal: &mut dyn Journal, attempt: usize) -> Res<Vec<Verdict>> {
    let findings = once(journal, Key(attempt, REVIEW), || work.review())?.findings;
    if findings.is_empty() {
        return Ok(vec![]);
    }
    let mut verdicts = once(journal, Key(attempt, CONFIRM), || work.confirm(&findings))?.verdicts;
    if verdicts.len() < findings.len() {
        verdicts.push(Verdict { problem: "판정하지 않은 지적이 있음".into(), verdict: Judgment::Unsure, reason: String::new() });
    }
    Ok(verdicts)
}

/// 받아들인 수정의 고치기 전후 화면. 판정이 끝난 뒤의 증거라, 찍지 못하거나 환경 문제여도 까닭만 남기고 받아들임을 바꾸지 않는다.
/// 기록하기 전에 끊기면 이어 할 때 다시 찍는다.
fn capture(work: &mut dyn Work, journal: &mut dyn Journal, attempt: usize) {
    if !work.takes_screens() {
        return;
    }
    let before = recalled::<AppResult>(journal, Key(0, APP_BEFORE));
    let taken = once(journal, Key(attempt, SCREENS), || {
        let screens = match before {
            Ok(Some(before)) => work.screens(&before),
            Ok(None) => Err(Fault::Other("고치기 전 앱 실행 확인의 결과가 없음".into())),
            Err(error) => Err(error),
        };
        Ok(screens.unwrap_or_else(|error| Screens { problem: Some(error.to_string()), ..Default::default() }))
    });
    if let Err(error) = taken {
        eprintln!("[boxbox] 화면 캡처를 기록하지 못함: {error}");
    }
}

/// 받아들일 수 있으면 빈 목록, 아니면 멈춘 까닭.
pub fn drive(work: &mut dyn Work, journal: &mut dyn Journal, allow_unchecked: bool) -> Res<Vec<String>> {
    let mut problems: Vec<String> = Vec::new();
    for attempt in 1..=ATTEMPTS {
        let answer = once(journal, Key(attempt, FIX), || work.fix(attempt, &problems))?;
        if !answer.blocked.is_empty() {
            return Ok(vec![format!("요구사항이나 범위 확인 필요: {}", answer.blocked)]);
        }
        if !answer.forbidden.is_empty() {
            return Ok(answer.forbidden.iter().map(|name| format!("허용하지 않은 파일 변경: {name}")).collect());
        }
        if !answer.changed {
            return Ok(std::iter::once("바꾼 것이 없음".to_string()).chain(problems).collect());
        }
        let (mut found, mut verdicts) = match machine(work, journal, attempt, allow_unchecked)? {
            Ok(found) => (found, vec![]),
            Err(stop) => return Ok(stop),
        };
        if found.is_empty() {
            verdicts = review(work, journal, attempt)?;
            if reasons(vec![], &verdicts).is_empty() {
                found = once(journal, Key(attempt, FULL_TESTS), || work.full_tests().map(Problems))?.0;
            }
        }
        let left = reasons(found, &verdicts);
        if left.is_empty() {
            capture(work, journal, attempt);
            return Ok(vec![]);
        }
        let repeated = attempt > 1 && left == problems;
        if repeated || verdicts.iter().any(|verdict| verdict.verdict == Judgment::Unsure) {
            return Ok(left);
        }
        problems = left;
    }
    Ok(std::iter::once(format!("{ATTEMPTS}번 고쳐도 통과하지 못함")).chain(problems).collect())
}

/// allow_unchecked: 앱 실행 확인이 끝까지 돌지 못하는 예전 커밋의 시험에만 쓴다.
pub fn fix(project: &Project, cases: &Path, id: &str, work_dir: &Path, allow_unchecked: bool) -> Res<()> {
    let (cases, started, mut journal) = (cases.canonicalize()?, Instant::now(), Memory::default());
    let (case, folder) = (load_case(&cases, id)?, cases.parent().expect("문제 폴더"));
    drop_expired(work_dir)?;
    screens::limit(work_dir, screens::ALL_BYTES);
    let work = resolved(&work_dir.join(format!("{id}-{}", now("%m%d-%H%M%S"))))?;
    let mut session = Session::open(project, case, folder, &work)?;
    let outcome = session.isolation.warm_up(&session.base).and_then(|()| {
        let reasons = drive(&mut session, &mut journal, allow_unchecked)?;
        Ok((reasons, session.grade()?))
    });
    let (decision, reasons, hidden) = match outcome {
        Ok((reasons, hidden)) => (if reasons.is_empty() { "accept" } else { "stop" }, reasons, hidden),
        Err(Fault::Environment(problem)) => ("environment", vec![problem], None),
        Err(error) => return Err(error),
    };
    let round = |value: f64, unit: f64| (value * unit).round() / unit;
    let cost: f64 = journal.steps.iter().filter_map(|step| step["value"]["cost_usd"].as_f64()).sum();
    let result = json!({"id": id, "decision": decision, "reasons": reasons, "hidden_passed": hidden,
        "app_checked": recalled::<AppResult>(&journal, Key(0, APP_BEFORE))?.is_some_and(|before| before.completed),
        "attempts": journal.steps.iter().filter(|step| step["step"] == FIX).count(),
        "minutes": round(started.elapsed().as_secs_f64() / 60.0, 10.0), "cost_usd": round(cost, 100.0), "work": work.display().to_string(),
        "diff": session.diff()?, "steps": journal.steps});
    append_line(&folder.join("results.jsonl"), &result)?;
    if decision == "accept" && hidden != Some(false) {
        drop_copies(&work)?;
    }
    let shown: serde_json::Map<String, Value> = ["id", "decision", "hidden_passed", "attempts", "minutes", "cost_usd"]
        .iter()
        .map(|key| (key.to_string(), result[*key].clone()))
        .collect();
    println!("{}", Value::Object(shown));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fault::environment;
    use crate::steps::{Confirmed, Finding, Fixed, Reviewed, Screen, Screens};
    use crate::store::{Kind, Store};

    fn result(failed: &[&str], metrics: Value) -> AppResult {
        let failed: Vec<Value> = failed.iter().map(|id| json!({"id": id})).collect();
        let verdict = if failed.is_empty() { "pass" } else { "fail" };
        let result = json!({"verdict": verdict, "passed": 0, "failed": failed, "problem": null, "metrics": metrics, "completed": true});
        AppResult::try_from(result).unwrap()
    }

    fn fixed(blocked: &str, forbidden: &[&str], changed: bool) -> Fixed {
        let forbidden = forbidden.iter().map(|name| name.to_string()).collect();
        Fixed {
            blocked: blocked.into(),
            cause: String::new(),
            change: String::new(),
            tests: vec![],
            cost_usd: None,
            forbidden,
            changed,
            digest: None,
        }
    }

    fn finding() -> Finding {
        Finding { file: "A.java".into(), problem: "p".into(), scenario: "s".into() }
    }

    /// 정해 둔 답을 차례로 주는 일꾼. 부른 단계를 적는다.
    #[derive(Default)]
    struct Script {
        called: Vec<String>,
        new_tests: Vec<Vec<String>>,
        findings: Vec<Finding>,
        verdict: Option<Judgment>,
        unfinished_app: bool,
        unfinished_after: bool,
        answer: Option<Fixed>,
        break_at: Option<&'static str>,
        takes_screens: bool,
        screens_fault: Option<Fault>,
    }

    impl Script {
        fn call(&mut self, name: &str) -> Res<()> {
            self.called.push(name.into());
            if self.break_at.is_some_and(|step| step == name) {
                self.break_at = None;
                return environment("끊김");
            }
            Ok(())
        }
    }

    impl Work for Script {
        fn fix(&mut self, attempt: usize, problems: &[String]) -> Res<Fixed> {
            self.call(&format!("고치기{attempt}:{}", problems.join(",")))?;
            Ok(self.answer.clone().unwrap_or_else(|| fixed("", &[], true)))
        }
        fn new_tests(&mut self) -> Res<Vec<String>> {
            self.call("새 테스트")?;
            Ok(if self.new_tests.is_empty() { vec![] } else { self.new_tests.remove(0) })
        }
        fn app_before(&mut self) -> Res<AppResult> {
            self.call("앱 전")?;
            if !self.unfinished_app {
                return Ok(result(&[], json!({})));
            }
            // 앱이 뜨지 않아 첫 항목에서 멈춘 결과.
            let stopped = json!({"id": "boot:admin", "expected": "health 200", "actual": "300초 안에 health 200 이 아님"});
            Ok(AppResult::try_from(json!({"verdict": "fail", "passed": 0, "failed": [stopped], "completed": false})).unwrap())
        }
        fn app_after(&mut self) -> Res<AppResult> {
            self.call("앱 뒤")?;
            let mut after = result(&[], json!({}));
            after.completed = !self.unfinished_after;
            Ok(after)
        }
        fn review(&mut self) -> Res<Reviewed> {
            self.call("검토")?;
            Ok(Reviewed { findings: self.findings.clone(), cost_usd: None })
        }
        fn confirm(&mut self, _: &[Finding]) -> Res<Confirmed> {
            self.call("확인")?;
            let verdict = Verdict { problem: "p".into(), verdict: self.verdict.unwrap_or(Judgment::Real), reason: "r".into() };
            Ok(Confirmed { verdicts: vec![verdict], cost_usd: None })
        }
        fn full_tests(&mut self) -> Res<Vec<String>> {
            self.call("전체")?;
            Ok(vec![])
        }
        fn grade(&mut self) -> Res<Option<bool>> {
            Ok(None)
        }
        fn takes_screens(&self) -> bool {
            self.takes_screens
        }
        fn screens(&mut self, _: &AppResult) -> Res<Screens> {
            self.call("화면")?;
            match self.screens_fault.clone() {
                Some(fault) => Err(fault),
                None => Ok(Screens { screens: vec![Screen { id: "a".into(), ..Default::default() }], ..Default::default() }),
            }
        }
    }

    fn driven(script: &mut Script) -> Vec<String> {
        drive(script, &mut Memory::default(), false).unwrap()
    }

    #[test]
    fn good_fix_passes_every_gate_in_order() {
        let mut script = Script::default();
        assert!(driven(&mut script).is_empty());
        assert_eq!(script.called, ["고치기1:", "새 테스트", "앱 전", "앱 뒤", "검토", "전체"]);
    }

    #[test]
    fn problem_goes_back_to_the_fixer_and_the_same_problem_twice_stops() {
        let mut script = Script { new_tests: vec![vec!["가".into()]], ..Default::default() };
        assert!(driven(&mut script).is_empty());
        assert_eq!(script.called[..3], ["고치기1:", "새 테스트", "고치기2:가"]);
        let mut script = Script { new_tests: vec![vec!["가".into()], vec!["가".into()]], ..Default::default() };
        assert_eq!(driven(&mut script), ["가"]);
        let mut script = Script { new_tests: ["가", "나", "다"].map(|name| vec![name.into()]).to_vec(), ..Default::default() };
        assert!(driven(&mut script)[0].contains("3번 고쳐도"));
    }

    #[test]
    fn blocked_forbidden_or_empty_change_stops_at_once() {
        for answer in [fixed("요구사항", &[], false), fixed("", &["build.gradle"], true), fixed("", &[], false)] {
            let mut script = Script { answer: Some(answer), ..Default::default() };
            assert!(!driven(&mut script).is_empty());
            assert_eq!(script.called.len(), 1);
        }
    }

    #[test]
    fn unsure_finding_and_unfinished_app_check_go_to_a_person() {
        let mut script = Script { findings: vec![finding()], verdict: Some(Judgment::Unsure), ..Default::default() };
        assert!(driven(&mut script)[0].contains("unsure"));
        assert_eq!(script.called.last().unwrap(), "확인");
        let mut script = Script { unfinished_app: true, ..Default::default() };
        assert!(driven(&mut script)[0].contains("도중에 멈춰"));
        let mut script = Script { findings: vec![finding()], verdict: Some(Judgment::NotReal), ..Default::default() };
        assert!(driven(&mut script).is_empty());
    }

    /// 화면은 받아들인 수정에서, 찍는 프로젝트일 때만 찍는다. 판정이 끝난 뒤의 마지막 단계다.
    #[test]
    fn screens_are_taken_only_for_an_accepted_fix() {
        let mut script = Script { takes_screens: true, ..Default::default() };
        assert!(driven(&mut script).is_empty());
        assert_eq!(script.called, ["고치기1:", "새 테스트", "앱 전", "앱 뒤", "검토", "전체", "화면"]);
        let stopped = [
            Script { answer: Some(fixed("요구사항", &[], false)), ..Default::default() },
            Script { unfinished_app: true, ..Default::default() },
            Script { new_tests: vec![vec!["가".into()], vec!["가".into()]], ..Default::default() },
            Script { findings: vec![finding()], verdict: Some(Judgment::Unsure), ..Default::default() },
        ];
        for script in stopped {
            let mut script = Script { takes_screens: true, ..script };
            assert!(!driven(&mut script).is_empty());
            assert!(!script.called.iter().any(|step| step == "화면"), "{:?}", script.called);
        }
        let mut script = Script::default();
        assert!(driven(&mut script).is_empty() && !script.called.iter().any(|step| step == "화면"));
    }

    /// 화면 캡처가 실패하거나 환경 문제여도 받아들인 판정은 그대로다. 까닭만 기록에 남는다.
    /// 작업에서는 오류(Err)가 일시 정지, 까닭이 있는 목록이 멈춤이라, 빈 목록이면 둘 다 아니다(jobs::run_fix).
    #[test]
    fn failed_screens_keep_the_fix_accepted() {
        for fault in [environment::<()>("앱이 뜨지 않음").unwrap_err(), Fault::Other("폴더를 만들지 못함".into())] {
            let (mut journal, mut script) =
                (Memory::default(), Script { takes_screens: true, screens_fault: Some(fault.clone()), ..Default::default() });
            assert_eq!(drive(&mut script, &mut journal, false), Ok(vec![]), "{fault}");
            let saved = journal.steps.iter().find(|step| step["step"] == SCREENS).expect("화면 캡처 기록");
            assert_eq!(saved["value"]["problem"], json!(fault.to_string()));
        }
    }

    /// 화면 캡처 도중에 끊기면 이어 할 때 화면만 다시 찍고, 받아들인 판정은 그대로다. 끝난 캡처는 다시 하지 않는다.
    #[test]
    fn interrupted_screens_are_taken_again_and_the_fix_stays_accepted() {
        let (mut journal, mut script) = (Memory::default(), Script { takes_screens: true, ..Default::default() });
        assert!(drive(&mut script, &mut journal, false).unwrap().is_empty());
        journal.steps.retain(|step| step["step"] != SCREENS);
        script.called.clear();
        assert!(drive(&mut script, &mut journal, false).unwrap().is_empty());
        assert_eq!(script.called, ["화면"]);
        script.called.clear();
        assert!(drive(&mut script, &mut journal, false).unwrap().is_empty());
        assert!(script.called.is_empty(), "{:?}", script.called);
    }

    /// 작업 기록(state.db)에 화면 캡처 단계의 시작과 끝 시각이 남는다. 받아들인 수정마다 드는 시간을 잴 수 있다.
    #[test]
    fn time_of_the_screens_step_is_kept_in_the_job_record() {
        let store = Store::open(&crate::testing::folder("fix-store")).unwrap();
        store.add_project("shop", Path::new("/shop/project.json")).unwrap();
        let id = store.add_job("shop", Kind::Fix, "t", &json!({})).unwrap();
        let mut script = Script { takes_screens: true, ..Default::default() };
        assert!(drive(&mut script, &mut store.journal(id), false).unwrap().is_empty());
        let steps = store.steps(id).unwrap();
        let step = steps.iter().find(|step| step["name"] == SCREENS).expect("화면 캡처 기록");
        let (started, finished) = (step["started"].as_i64(), step["finished"].as_i64());
        assert!(started.is_some() && finished >= started, "{step}");
        assert_eq!(step["value"]["screens"][0]["id"], "a");
    }

    /// 저장된 기록에 꼭 있어야 하는 값이 없으면, 그 단계를 건너뛰거나 다시 하지 않고 멈춘다.
    #[test]
    fn saved_fix_without_forbidden_stops_with_an_error() {
        let (mut journal, mut script) = (Memory::default(), Script::default());
        let saved = json!({"blocked": "", "cause": "c", "change": "c", "tests": [], "cost_usd": 0.1, "changed": true});
        journal.steps.push(json!({"attempt": 1, "step": FIX, "at": "10:00:00", "value": saved}));
        let driven = drive(&mut script, &mut journal, false);
        assert!(driven.as_ref().is_err_and(|error| error.to_string().contains("forbidden")), "{driven:?}");
        assert!(script.called.is_empty(), "{:?}", script.called);
    }

    #[test]
    fn saved_app_check_without_failed_stops_with_an_error() {
        let (mut journal, mut script) = (Memory::default(), Script::default());
        let saved = json!({"verdict": "fail", "passed": 3, "problem": null, "metrics": {}, "completed": true});
        journal.steps.push(json!({"attempt": 0, "step": APP_BEFORE, "at": "10:00:00", "value": saved}));
        let driven = drive(&mut script, &mut journal, false);
        assert!(driven.as_ref().is_err_and(|error| error.to_string().contains("failed")), "{driven:?}");
        assert!(!script.called.iter().any(|step| step == "앱 전"), "{:?}", script.called);
    }

    #[test]
    fn app_check_that_stopped_early_after_the_fix_is_a_problem() {
        let mut script = Script { unfinished_after: true, ..Default::default() };
        let left = driven(&mut script);
        assert!(left.first().is_some_and(|text| text.contains("도중에 멈춰")), "{left:?}");
        assert!(script.called.iter().any(|step| step.starts_with("고치기2:")), "{:?}", script.called);
        // 고치기 전에도 끝까지 돌지 못했으면 no_baseline과 allow_unchecked가 정한다.
        let both = || Script { unfinished_app: true, unfinished_after: true, ..Default::default() };
        assert!(driven(&mut both())[0].contains("도중에 멈춰"));
        assert!(drive(&mut both(), &mut Memory::default(), true).unwrap().is_empty());
    }

    /// 고치기 전 확인이 끝까지 돌지 않았으면 고친 뒤의 실패를 견줄 기준이 없다. 고친 뒤 확인과 다음 고치기로 가지 않는다.
    #[test]
    fn app_check_that_stopped_early_before_the_fix_stops_the_run() {
        let mut script = Script { unfinished_app: true, ..Default::default() };
        let left = driven(&mut script);
        assert_eq!(script.called, ["고치기1:", "새 테스트", "앱 전"]);
        assert!(left.iter().any(|reason| reason.contains("boot:admin") && reason.contains("300초 안에")), "멈춘 항목: {left:?}");
        // 예전 커밋의 시험은 지금처럼 고친 뒤와 견주고 지나간다.
        let mut script = Script { unfinished_app: true, ..Default::default() };
        assert!(drive(&mut script, &mut Memory::default(), true).unwrap().is_empty());
        assert_eq!(script.called, ["고치기1:", "새 테스트", "앱 전", "앱 뒤", "검토", "전체"]);
    }

    #[test]
    fn saved_failing_app_check_without_items_stops_with_an_error() {
        let (mut journal, mut script) = (Memory::default(), Script::default());
        let saved = json!({"verdict": "fail", "passed": 3, "failed": [], "problem": null, "metrics": {}, "completed": true});
        journal.steps.push(json!({"attempt": 1, "step": APP_AFTER, "at": "10:00:00", "value": saved}));
        let driven = drive(&mut script, &mut journal, false);
        assert!(driven.as_ref().is_err_and(|error| error.to_string().contains("failed")), "{driven:?}");
    }

    /// 작업 화면의 기록(state.db)에 남은 것과 같은 모양의 값. 값은 지어낸 것이다.
    #[test]
    fn records_shaped_like_the_saved_ones_are_read() {
        let metrics = |ms: f64| {
            json!({"list": {"queries": 12, "ms": ms}, "search": {"queries": 7, "ms": 20.5}, "detail": {"queries": 5, "ms": 9.0},
            "categories": {"queries": 1, "ms": 3.0}})
        };
        let app = |verdict: &str, failed: Value, source: &str| {
            json!({"verdict": verdict, "source": source, "seconds": 182.4, "passed": 40,
            "failed": failed, "problem": null, "metrics": metrics(31.5), "completed": true, "pace": "normal"})
        };
        let mut journal = Memory::default();
        for (attempt, step, value) in [
            (
                1,
                FIX,
                json!({"blocked": "", "cause": "원인", "change": "바뀐 동작", "tests": ["ATest"], "cost_usd": 1.2345, "forbidden": [], "changed": true}),
            ),
            (1, NEW_TESTS, json!([])),
            (0, APP_BEFORE, app("fail", json!([{"id": "GET /a", "expected": 200, "actual": 500, "reproduce": "curl /a"}]), "/work/base")),
            (1, APP_AFTER, app("pass", json!([]), "/work/source")),
            (1, REVIEW, json!({"findings": [], "cost_usd": 0.4567})),
            (1, FULL_TESTS, json!([])),
        ] {
            journal.steps.push(json!({"attempt": attempt, "step": step, "at": "10:00:00", "value": value}));
        }
        let mut script = Script::default();
        assert!(drive(&mut script, &mut journal, false).unwrap().is_empty());
        assert!(script.called.is_empty(), "{:?}", script.called);
    }

    #[test]
    fn interrupted_run_continues_from_the_unfinished_step() {
        for step in ["고치기1:", "새 테스트", "앱 전", "앱 뒤", "검토", "전체"] {
            let (mut journal, mut script) = (Memory::default(), Script { break_at: Some(step), ..Default::default() });
            assert!(drive(&mut script, &mut journal, false).is_err(), "{step}");
            assert!(drive(&mut script, &mut journal, false).unwrap().is_empty(), "{step}");
            assert_eq!(script.called.len(), 7, "{step}: 끊긴 단계만 한 번 더 한다");
        }
    }
}
