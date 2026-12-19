//! 진단 시험: 가상 오류를 격리된 Claude에 풀게 하고, 다른 Claude가 채점한다.
//!
//! - 푸는 쪽은 배포 커밋의 소스 사본만 읽는다. 저장소, 정답, 개인 규칙과 기록은 샌드박스가 막는다.
//! - 답은 <묶음 폴더>/runs/<이름>.jsonl, 채점은 <이름>-grades.jsonl에 둔다. 화면에는 건수만 내고 문제와 답의 내용을 내지 않는다.
use crate::cases::{field, read_lines};
use crate::claude::{Question, ask, schema, text, texts};
use crate::fault::{Res, other};
use crate::incidents::CLASSES;
use crate::project::{Project, Prompt};
use crate::source::copy_source;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

const MODEL: &str = "claude-opus-5-5";
const GRADER: &str = "claude-fable-5-2";
const AT_ONCE: usize = 3;

const GRADER_PROMPT: &str = "진단 시험의 채점자다. 정답과 답안을 견준다.
- cause_ok: 답안의 원인이 정답과 같은 원인을 가리킨다. 표현과 자세한 정도는 달라도 된다. 정답에 없는 다른 원인을 주된 원인으로 들면 거짓이다
- evidence_ok: 답안의 근거가 그 원인을 실제로 뒷받침하고, 정답의 핵심 근거 가운데 하나 이상과 같은 자리나 같은 값을 가리킨다. 사건에 없는 값을 지어냈으면 거짓이다
- note: 거짓으로 준 이유 한 문장. 둘 다 참이면 빈 글자";

fn diagnosis() -> Value {
    schema(&[
        ("class", json!({"type": "string", "enum": CLASSES})),
        ("cause", text()),
        ("evidence", texts()),
        ("rejected", texts()),
        ("next", text()),
    ])
}

fn solve(project: &Project, event: &Value, work: &Path) -> Res<Value> {
    let id = field(event, "id")?;
    let source = work.join(id);
    let shas: BTreeSet<&str> = ["runs", "deployments"]
        .iter()
        .flat_map(|key| event[*key].as_array().into_iter().flatten())
        .filter_map(|row| row["sha"].as_str())
        .collect();
    for sha in shas {
        let target = source.join(&sha[..12]);
        if !target.exists() {
            copy_source(&project.root, sha, &target, &project.hidden)?;
        }
    }
    let reply = ask(&Question {
        source: &source,
        model: MODEL,
        system: &project.prompt(Prompt::Diagnose),
        prompt: &format!("사건:\n{}", serde_json::to_string_pretty(event)?),
        schema: &diagnosis(),
        tools: "Read,Grep,Glob",
        options: &[],
    })?;
    let mut row = json!({"id": id});
    for (key, value) in reply["structured_output"].as_object().into_iter().flatten() {
        row[key] = value.clone();
    }
    row["seconds"] = json!((reply["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0).round());
    row["turns"] = reply["num_turns"].clone();
    row["cost_usd"] = json!((reply["total_cost_usd"].as_f64().unwrap_or(0.0) * 1000.0).round() / 1000.0);
    Ok(row)
}

fn grade(event: &Value, answer: &Value, given: &Value, work: &Path) -> Res<Value> {
    let verdict = if answer["class"] != given["class"] || answer["class"] == "모름" {
        json!({"cause_ok": false, "evidence_ok": false, "note": ""})
    } else {
        let shown: serde_json::Map<String, Value> = diagnosis()["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|key| (key.to_string(), given[key].clone()))
            .collect();
        let empty = work.join("empty");
        fs::create_dir_all(&empty)?;
        let schema = schema(&[("cause_ok", json!({"type": "boolean"})), ("evidence_ok", json!({"type": "boolean"})), ("note", text())]);
        let prompt = serde_json::to_string_pretty(&json!({"사건": event, "정답": answer, "답안": shown}))?;
        ask(&Question { source: &empty, model: GRADER, system: GRADER_PROMPT, prompt: &prompt, schema: &schema, tools: "", options: &[] })?
            ["structured_output"]
            .clone()
    };
    Ok(json!({"id": answer["id"], "answer": answer["class"], "given": given["class"], "cause_ok": verdict["cause_ok"],
        "evidence_ok": verdict["evidence_ok"], "note": verdict["note"]}))
}

fn summary(rows: &[Value]) -> Value {
    let count = |test: &dyn Fn(&Value) -> bool| rows.iter().filter(|row| test(row)).count();
    let known = count(&|row| row["answer"] != "모름");
    let right =
        count(&|row| row["answer"] != "모름" && row["answer"] == row["given"] && row["cause_ok"] == true && row["evidence_ok"] == true);
    let held = count(&|row| row["answer"] != "모름" && row["given"] == "모름");
    let kept = count(&|row| row["answer"] == "모름" && row["given"] == "모름");
    let unknown = rows.len() - known;
    json!({"판정 가능": known, "정답": right, "오진": known - right - held, "불필요한 모름": held, "정보 부족": unknown, "맞는 모름": kept,
        "정보 부족인데 단정": unknown - kept})
}

/// 몇 건씩 동시에 돌리고 순서를 지킨다.
fn in_parallel(events: &[Value], work: impl Fn(&Value) -> Res<Value> + Sync) -> Res<Vec<Value>> {
    let (next, done) = (Mutex::new(0), Mutex::new(vec![None; events.len()]));
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                loop {
                    let number = {
                        let mut next = next.lock().unwrap();
                        *next += 1;
                        *next - 1
                    };
                    let Some(event) = events.get(number) else { break };
                    let row = work(event);
                    done.lock().unwrap()[number] = Some(row);
                }
            });
        }
    });
    done.into_inner().unwrap().into_iter().map(|row| row.expect("모든 사건을 처리함")).collect()
}

fn write(path: &Path, rows: &[Value]) -> Res<()> {
    if path.exists() {
        return other(format!("이미 있는 결과입니다: {}", path.display()));
    }
    fs::create_dir_all(path.parent().expect("결과 폴더"))?;
    fs::write(path, rows.iter().map(|row| format!("{row}\n")).collect::<String>())?;
    Ok(())
}

fn by_id<'a>(rows: &'a [Value], id: &Value) -> Res<&'a Value> {
    rows.iter().find(|row| row["id"] == *id).map_or_else(|| other(format!("{id}의 답이 없습니다")), Ok)
}

pub fn run(project: &Project, folder: &Path, events: &str, name: &str, work: &Path) -> Res<()> {
    let rows = in_parallel(&read_lines(&folder.join(events))?, |event| solve(project, event, work))?;
    write(&folder.join("runs").join(format!("{name}.jsonl")), &rows)?;
    let sum = |key: &str| rows.iter().filter_map(|row| row[key].as_f64()).sum::<f64>();
    println!("{name}: {}건, 걸린 시간 합 {}초, 비용 환산 {:.2}달러", rows.len(), sum("seconds"), sum("cost_usd"));
    Ok(())
}

pub fn grade_all(folder: &Path, events: &str, name: &str, work: &Path) -> Res<()> {
    let (answers, given) = (read_lines(&folder.join("answers.jsonl"))?, read_lines(&folder.join("runs").join(format!("{name}.jsonl")))?);
    let rows = in_parallel(&read_lines(&folder.join(events))?, |event| {
        grade(event, by_id(&answers, &event["id"])?, by_id(&given, &event["id"])?, work)
    })?;
    write(&folder.join("runs").join(format!("{name}-grades.jsonl")), &rows)?;
    println!("{}", json!({name: summary(&rows)}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(answer: &str, given: &str, cause: bool, evidence: bool) -> Value {
        json!({"answer": answer, "given": given, "cause_ok": cause, "evidence_ok": evidence})
    }

    #[test]
    fn right_answer_needs_class_cause_and_evidence() {
        let rows = [
            row("코드", "코드", true, true),
            row("코드", "데이터", true, true),
            row("코드", "코드", false, true),
            row("코드", "코드", true, false),
            row("코드", "모름", true, true),
        ];
        assert_eq!(
            summary(&rows),
            json!({"판정 가능": 5, "정답": 1, "오진": 3, "불필요한 모름": 1, "정보 부족": 0, "맞는 모름": 0, "정보 부족인데 단정": 0})
        );
    }

    #[test]
    fn unknown_is_scored_by_class_only() {
        let result = summary(&[row("모름", "모름", false, true), row("모름", "외부 장애", true, true)]);
        assert_eq!([&result["정보 부족"], &result["맞는 모름"], &result["정보 부족인데 단정"]], [&json!(2), &json!(1), &json!(1)]);
    }

    #[test]
    fn parallel_work_keeps_the_order_and_reports_failure() {
        let events: Vec<Value> = (0..20).map(|number| json!(number)).collect();
        assert_eq!(in_parallel(&events, |event| Ok(event.clone())).unwrap(), events);
        assert!(in_parallel(&events, |event| if event == 7 { other("x") } else { Ok(event.clone()) }).is_err());
    }
}
