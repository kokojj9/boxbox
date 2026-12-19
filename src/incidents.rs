//! 오류 묶음의 형식 검사. 정답의 내용은 출력하지 않는다. 폴더에 events.jsonl과 answers.jsonl이 있다.
//!
//! - 사건에는 허용한 필드만 있고 자유로운 글이 없어야 한다.
//! - 사건에 적은 클래스와 메서드는 그 배포 커밋의 소스에 있어야 한다.
//! - 정답은 사건마다 하나, 분류마다 2건이다.
use crate::cases::read_lines;
use crate::fault::Res;
use crate::project::Project;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;
use std::sync::LazyLock;

pub const CLASSES: [&str; 6] = ["코드", "데이터", "외부 장애", "설정·배포", "정상", "모름"];
const EVENT_FIELDS: [&str; 4] = ["id", "job", "deployments", "runs"];
const RUN_FIELDS: [&str; 8] = ["run", "job", "at", "sha", "exit", "exceptions", "frames", "counts"];
const ANSWER_FIELDS: [&str; 5] = ["id", "class", "cause", "evidence", "next"];

macro_rules! pattern {
    ($name:ident, $text:literal) => {
        pub static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new(concat!("^(?:", $text, ")$")).unwrap());
    };
}

pattern!(ID, r"S-\d\d");
pattern!(RUN, r"r\d+");
pattern!(JOB, r"[a-z][a-z0-9:-]*");
pattern!(SHA, r"[0-9a-f]{40}");
pattern!(AT, r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\+09:00");
pattern!(EXCEPTION, r"([a-z][a-z0-9_]*\.)+[A-Z][A-Za-z0-9]*");
pattern!(FRAME, r"[A-Z][A-Za-z0-9]*\.[a-z][A-Za-z0-9]*");
pattern!(COUNT, r"[a-z][A-Za-z0-9]*");

fn has_fields(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field)))
}

fn matches(pattern: &Regex, value: &Value) -> bool {
    value.as_str().is_some_and(|text| pattern.is_match(text))
}

fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub fn event_problems(event: &Value, has_method: &mut dyn FnMut(&str, &str) -> bool) -> Vec<String> {
    let mut problems = Vec::new();
    let mut need = |ok: bool, text: String| {
        if !ok {
            problems.push(format!("{}: {text}", event["id"]))
        }
    };
    need(has_fields(event, &EVENT_FIELDS), "사건의 필드가 다름".into());
    need(matches(&ID, &event["id"]), "id 형식".into());
    need(matches(&JOB, &event["job"]), "작업 이름 형식".into());
    need(items(&event["runs"]).next().is_some(), "실행 기록 없음".into());
    for deployment in items(&event["deployments"]) {
        need(
            has_fields(deployment, &["at", "sha"]) && matches(&AT, &deployment["at"]) && matches(&SHA, &deployment["sha"]),
            "배포 기록 형식".into(),
        );
    }
    for run in items(&event["runs"]) {
        if !has_fields(run, &RUN_FIELDS) {
            need(false, "실행 기록의 필드가 다름".into());
            continue;
        }
        need(
            matches(&RUN, &run["run"]) && matches(&JOB, &run["job"]) && matches(&AT, &run["at"]) && matches(&SHA, &run["sha"]),
            "실행 기록 형식".into(),
        );
        need(run["exit"].is_null() || run["exit"].is_i64(), "종료 코드 형식".into());
        need(items(&run["exceptions"]).all(|name| matches(&EXCEPTION, name)), "예외는 클래스 이름만".into());
        need(
            run["counts"].as_object().is_some_and(|counts| counts.iter().all(|(key, value)| COUNT.is_match(key) && value.is_i64())),
            "건수 형식".into(),
        );
        for frame in items(&run["frames"]) {
            let known = matches(&FRAME, frame) && has_method(run["sha"].as_str().unwrap_or_default(), frame.as_str().unwrap_or_default());
            need(known, format!("그 커밋의 소스에 없는 메서드: {frame}"));
        }
    }
    problems
}

pub fn answer_problems(events: &[&str], answers: &[Value]) -> Vec<String> {
    let mut problems = Vec::new();
    let (mut ids, mut answered) = (events.to_vec(), answers.iter().filter_map(|answer| answer["id"].as_str()).collect::<Vec<_>>());
    ids.sort();
    answered.sort();
    if ids != answered || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        problems.push("사건과 정답의 id가 하나씩 맞지 않음".to_string());
    }
    let filled = |value: &Value| value.as_str().is_some_and(|text| !text.is_empty()) || items(value).next().is_some();
    if answers.iter().any(|answer| !has_fields(answer, &ANSWER_FIELDS) || !ANSWER_FIELDS.iter().all(|field| filled(&answer[*field]))) {
        problems.push("정답의 필드가 다르거나 비어 있음".to_string());
    }
    if answers.len() != CLASSES.len() * 2
        || CLASSES.iter().any(|class| answers.iter().filter(|answer| answer["class"] == *class).count() != 2)
    {
        problems.push("분류마다 2건이 아님".to_string());
    }
    problems
}

pub fn source_has_method(repo: &Path, sha: &str, frame: &str) -> bool {
    let Some((class, method)) = frame.split_once('.') else { return false };
    Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["grep", "-qE", &format!(r"(^|[^A-Za-z0-9_]){method}\("), sha, "--", &format!("*/src/main/*/{class}.java")])
        .status()
        .is_ok_and(|status| status.success())
}

/// 형식에 맞으면 true.
pub fn check(project: &Project, folder: &Path) -> Res<bool> {
    let (events, answers) = (read_lines(&folder.join("events.jsonl"))?, read_lines(&folder.join("answers.jsonl"))?);
    let mut known = HashMap::new();
    let mut has_method = |sha: &str, frame: &str| {
        *known.entry((sha.to_string(), frame.to_string())).or_insert_with(|| source_has_method(&project.root, sha, frame))
    };
    let mut problems: Vec<String> = events.iter().flat_map(|event| event_problems(event, &mut has_method)).collect();
    problems.extend(answer_problems(&events.iter().filter_map(|event| event["id"].as_str()).collect::<Vec<_>>(), &answers));
    if problems.is_empty() {
        println!("사건 {}건 이상 없음", events.len());
    }
    problems.iter().for_each(|problem| println!("{problem}"));
    Ok(problems.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{commit, folder, git, tree};
    use serde_json::json;

    fn event(change: impl Fn(&mut Value)) -> Vec<String> {
        let sha = "a".repeat(40);
        let mut event = json!({"id": "S-01", "job": "shop-index", "deployments": [{"at": "2026-12-15T17:09:00+09:00", "sha": sha}],
            "runs": [{"run": "r1", "job": "shop-index", "at": "2026-12-16T10:00:00+09:00", "sha": sha, "exit": 1,
                "exceptions": ["java.io.UncheckedIOException"], "frames": ["Store.state"], "counts": {"indexed": 0}}]});
        change(&mut event);
        event_problems(&event, &mut |found, frame| found == "a".repeat(40) && frame == "Store.state")
    }

    #[test]
    fn allowed_event() {
        assert!(event(|_| {}).is_empty());
        assert!(
            event(|event| {
                for (key, value) in [("exit", json!(null)), ("exceptions", json!([])), ("frames", json!([])), ("counts", json!({}))] {
                    event["runs"][0][key] = value;
                }
            })
            .is_empty()
        );
    }

    #[test]
    fn unknown_fields_and_free_text_are_refused() {
        for (key, value) in [
            ("message", json!("거절")),
            ("exceptions", json!(["java.io.IOException: 주문 1234"])),
            ("counts", json!({"indexed": "3건"})),
            ("counts", json!({"홍길동": 1})),
            ("exit", json!("1")),
            ("exit", json!(true)),
        ] {
            assert!(!event(|event| event["runs"][0][key] = value.clone()).is_empty(), "{key} {value}");
        }
        assert!(!event(|event| event["hint"] = json!("코드")).is_empty());
        assert!(!event(|event| event["job"] = json!("색인 작업")).is_empty());
    }

    #[test]
    fn frame_must_exist_at_that_revision() {
        assert!(!event(|event| event["runs"][0]["frames"] = json!(["Store.missing"])).is_empty());
        assert!(!event(|event| event["runs"][0]["sha"] = json!("b".repeat(40))).is_empty());
    }

    #[test]
    fn two_answers_of_each_class() {
        let mut answers: Vec<Value> = CLASSES
            .iter()
            .cycle()
            .take(12)
            .enumerate()
            .map(|(number, class)| json!({"id": format!("S-{number:02}"), "class": class, "cause": "c", "evidence": ["e"], "next": "n"}))
            .collect();
        let ids: Vec<String> = answers.iter().map(|answer| answer["id"].as_str().unwrap().to_string()).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        assert!(answer_problems(&ids, &answers).is_empty());
        assert!(!answer_problems(&ids, &answers[1..]).is_empty());
        answers[0]["class"] = json!(CLASSES[1]);
        assert!(!answer_problems(&ids, &answers).is_empty());
    }

    #[test]
    fn finds_method_in_the_repository() {
        let repo = folder("incidents-test");
        tree(&repo, &[("modules/search/src/main/java/p/Store.java", "class Store { State state() { return null; } }")]);
        git(&repo, &["init", "-q"]);
        commit(&repo, "a");
        assert!(source_has_method(&repo, "HEAD", "Store.state"));
        assert!(!source_has_method(&repo, "HEAD", "Store.stat") && !source_has_method(&repo, "HEAD", "NoSuchStore.state"));
    }
}
