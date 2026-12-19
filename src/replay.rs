//! 과거 결함의 재생: 고치기 전과 고친 뒤의 소스 사본에 같은 비공개 검사를 돌려 "실패 → 통과"인지 본다.
//!
//! - 비공개 검사는 cases.jsonl 옆의 checks/에, 결과는 results.jsonl에 둔다.
//! - 고치기 전의 실패는 cases.jsonl에 적은 단언일 때만 재현으로 본다. 컴파일 오류, 예외, 다른 단언은 재현이 아니다.
//! - 사본은 재현되면 지우고, 아니면 며칠 남긴다(source). 경로를 출력한다.
use crate::cases::{append_line, check_target, field, load_case};
use crate::clock::now;
use crate::fault::{Res, other};
use crate::gradle::{Outcome, State, Tests, parse_report};
use crate::machine::{self, POLITE};
use crate::process;
use crate::project::Project;
use crate::source::{copy_source, drop_copies, drop_expired, git, mark_run};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(1800);

pub struct Side {
    pub state: State,
    pub tests: Tests,
    seconds: u64,
    exit: Option<i32>,
}

/// 재현이 아닌 이유의 목록. 비어 있으면 이 회차는 "실패 → 통과"다.
fn judge(case: &Value, broken: &Side, fixed: &Side) -> Vec<String> {
    let mut reasons: Vec<String> = [("고치기 전", broken), ("고친 뒤", fixed)]
        .iter()
        .filter(|(_, side)| side.state != State::Ran)
        .map(|(label, side)| format!("{label}: {}", side.state.text()))
        .collect();
    if !reasons.is_empty() {
        return reasons;
    }
    let empty = serde_json::Map::new();
    let fail_to_pass = case["fail_to_pass"].as_object().unwrap_or(&empty);
    let pass_to_pass: Vec<&str> = case["pass_to_pass"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let status = |tests: &Tests, name: &str| tests.get(name).map_or("missing", Outcome::status);
    for (name, expected) in fail_to_pass {
        match broken.tests.get(name) {
            Some(Outcome::Passed) => reasons.push(format!("{name}: 고치기 전에도 통과")),
            Some(test @ Outcome::Failed { .. }) if !test.is_assertion() => {
                reasons.push(format!("{name}: 고치기 전 단언이 아닌 실패({})", test.kind()))
            }
            Some(test @ Outcome::Failed { .. }) if !test.message().contains(expected.as_str().unwrap_or_default()) => {
                reasons.push(format!("{name}: 고치기 전 의도하지 않은 단언"))
            }
            Some(Outcome::Failed { .. }) => {}
            _ => reasons.push(format!("{name}: 고치기 전 {}", status(&broken.tests, name))),
        }
    }
    for name in &pass_to_pass {
        if status(&broken.tests, name) != "passed" {
            reasons.push(format!("{name}: 고치기 전 {}(양쪽 통과여야 함)", status(&broken.tests, name)));
        }
    }
    let listed: Vec<&str> = fail_to_pass.keys().map(String::as_str).chain(pass_to_pass).collect();
    for name in &listed {
        if status(&fixed.tests, name) != "passed" {
            reasons.push(format!("{name}: 고친 뒤 {}", status(&fixed.tests, name)));
        }
    }
    let ran: BTreeSet<&String> = broken.tests.keys().chain(fixed.tests.keys()).collect();
    reasons.extend(ran.iter().filter(|name| !listed.contains(&name.as_str())).map(|name| format!("{name}: 문제 목록에 없는 검사")));
    reasons
}

fn verdict(rounds: &[Vec<String>]) -> &'static str {
    if rounds.iter().any(|reasons| *reasons != rounds[0]) {
        "unstable"
    } else if !rounds[0].is_empty() {
        "invalid"
    } else if rounds.len() > 1 {
        "valid"
    } else {
        "once"
    }
}

fn run_side(project: &Project, case: &Value, source: &Path, log: &Path) -> Res<Side> {
    let (task, class, started) = (field(case, "project")?, field(case, "test_class")?, Instant::now());
    let runner = project.test_runner.as_ref().map_or("./gradlew".into(), |path| path.display().to_string());
    let output = File::create(log)?;
    let mut command = machine::command(&POLITE, &runner);
    command
        .args([&format!("{task}:cleanTest"), &format!("{task}:test"), "--tests", class, "--no-build-cache", "--console=plain"])
        .current_dir(source)
        .stdout(output.try_clone()?)
        .stderr(output);
    let status = process::run(command, LIMIT)?;
    let report = source.join(field(case, "project_dir")?).join(format!("build/test-results/test/TEST-{class}.xml"));
    let mut side = Side {
        state: State::Ran,
        tests: Tests::new(),
        seconds: started.elapsed().as_secs(),
        exit: status.and_then(|status| status.code()),
    };
    if status.is_none() {
        side.state = State::Timeout;
    } else if String::from_utf8_lossy(&fs::read(log)?).contains("Java FAILED") {
        side.state = State::CompileError;
    } else if !report.exists() {
        side.state = State::NoReport;
    } else {
        side.tests = parse_report(&fs::read_to_string(report)?)?;
    }
    Ok(side)
}

impl Side {
    fn json(&self) -> Value {
        let tests: serde_json::Map<String, Value> = self.tests.iter().map(|(name, outcome)| (name.clone(), outcome.json())).collect();
        json!({"seconds": self.seconds, "exit": self.exit, "tests": tests, "state": self.state.text()})
    }
}

/// 결과를 results.jsonl에 더하고 판정을 준다.
pub fn replay(project: &Project, cases: &Path, id: &str, work_dir: &Path, rounds: usize) -> Res<&'static str> {
    let (cases, case) = (cases.canonicalize()?, load_case(cases, id)?);
    let folder = cases.parent().expect("문제 폴더");
    let check = folder.join("checks").join(field(&case, "check")?);
    drop_expired(work_dir)?;
    let work = work_dir.join(format!("{id}-{}-{}", now("%m%d-%H%M%S"), std::process::id()));
    mark_run(&work)?;
    let names = ["broken", "fixed"];
    for name in names {
        copy_source(&project.root, field(&case, name)?, &work.join(name), &project.hidden)?;
        let target = check_target(&work.join(name), &case)?;
        if target.exists() {
            return other(format!("검사와 같은 이름의 파일이 있습니다: {}", target.display()));
        }
        fs::copy(&check, target)?;
    }
    println!("[replay] 사본과 로그: {}", work.display());
    let (mut results, mut all) = (Vec::new(), Vec::new());
    for number in 1..=rounds {
        let heavy = machine::heavy(&format!("{} replay", project.name))?;
        let side = |name: &str| run_side(project, &case, &work.join(name), &work.join(format!("{name}-{number}.log")));
        let (broken, fixed) = (side("broken")?, side("fixed")?);
        drop(heavy);
        let reasons = judge(&case, &broken, &fixed);
        println!("[replay] {id} {number}회: {}", if reasons.is_empty() { "실패 → 통과".into() } else { format!("{reasons:?}") });
        results.push(json!({"broken": broken.json(), "fixed": fixed.json(), "reasons": reasons}));
        all.push(reasons);
    }
    if all.iter().all(Vec::is_empty) {
        drop_copies(&work)?;
    }
    let sha =
        |name: &str| -> Res<String> { Ok(String::from_utf8(git(&project.root, &["rev-parse", field(&case, name)?])?)?.trim().to_string()) };
    let digest: String = Sha256::digest(fs::read(&check)?).iter().map(|byte| format!("{byte:02x}")).collect();
    let verdict = verdict(&all);
    append_line(
        &folder.join("results.jsonl"),
        &json!({"at": now("%Y-%m-%dT%H:%M:%S%z"), "id": id, "broken": sha("broken")?, "fixed": sha("fixed")?,
        "check_sha256": digest, "verdict": verdict, "rounds": results}),
    )?;
    println!("[replay] {id}: {verdict}");
    Ok(verdict)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> Value {
        json!({"id": "T-1", "fail_to_pass": {"rejects": "expected: 3"}, "pass_to_pass": ["keeps"]})
    }

    fn failed(kind: &str, message: &str) -> Outcome {
        Outcome::Failed { kind: kind.into(), message: message.into() }
    }

    fn assertion() -> Outcome {
        failed("org.opentest4j.AssertionFailedError", "\nexpected: 3\n but was: 0")
    }

    fn side(tests: &[(&str, Outcome)]) -> Side {
        Side {
            state: State::Ran,
            tests: tests.iter().map(|(name, test)| (name.to_string(), test.clone())).collect(),
            seconds: 0,
            exit: Some(0),
        }
    }

    fn good() -> Side {
        side(&[("rejects", Outcome::Passed), ("keeps", Outcome::Passed)])
    }

    fn judged(rejects: Outcome) -> Vec<String> {
        judge(&case(), &side(&[("rejects", rejects), ("keeps", Outcome::Passed)]), &good())
    }

    #[test]
    fn reproduced() {
        assert!(judged(assertion()).is_empty());
    }

    #[test]
    fn other_failures_are_not_reproduction() {
        let broken = Side { state: State::CompileError, ..side(&[]) };
        assert_eq!(judge(&case(), &broken, &good()), ["고치기 전: compile_error"]);
        assert!(judged(failed("java.lang.IllegalStateException", "expected: 3"))[0].contains("단언이 아닌 실패"));
        assert!(judged(failed("org.opentest4j.AssertionFailedError", "expected: 200"))[0].contains("의도하지 않은 단언"));
        assert!(judged(Outcome::Passed)[0].contains("고치기 전에도 통과"));
    }

    #[test]
    fn control_must_pass_on_both_sides() {
        let reasons = judge(
            &case(),
            &side(&[("rejects", assertion()), ("keeps", assertion())]),
            &side(&[("rejects", Outcome::Passed), ("keeps", Outcome::Skipped)]),
        );
        assert_eq!(reasons.len(), 2);
    }

    #[test]
    fn missing_unlisted_and_still_failing_tests_are_reported() {
        let reasons = judge(
            &case(),
            &side(&[("rejects", assertion())]),
            &side(&[("rejects", Outcome::Passed), ("keeps", Outcome::Passed), ("extra", Outcome::Passed)]),
        );
        assert_eq!(reasons.len(), 2);
        let reasons = judge(
            &case(),
            &side(&[("rejects", assertion()), ("keeps", Outcome::Passed)]),
            &side(&[("rejects", assertion()), ("keeps", Outcome::Passed)]),
        );
        assert!(reasons[0].contains("고친 뒤"));
    }

    #[test]
    fn needs_every_round_valid() {
        let (good, x, y) = (vec![], vec!["x".to_string()], vec!["y".to_string()]);
        assert_eq!(verdict(&[good.clone(), good.clone()]), "valid");
        assert_eq!(verdict(&[good.clone(), x.clone()]), "unstable");
        assert_eq!(verdict(&[x.clone(), x.clone()]), "invalid");
        assert_eq!(verdict(&[x, y]), "unstable");
        assert_eq!(verdict(&[good]), "once");
    }
}
