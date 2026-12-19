//! 검사 자체의 시험. 결함이나 나쁜 변경을 일부러 넣고 검사가 잡는지 본다. 수정 AI는 쓰지 않는다.
//!
//!   defects:   정상 소스에 결함을 하나씩 심고 앱 실행 확인이 잡는 비율을 잰다.
//!              --existing-tests면 기존 테스트가 잡는지 잰다. 기준은 전체 테스트 관문과 같다(Session::suite). 결과는 <폴더>/existing-tests.jsonl
//!   forbidden: 바르게 고친 변경 위에 나쁜 변경을 얹고, 병합 전 검사가 어디서 거절하는지 본다.
//!
//! 결과는 <폴더>/judged.jsonl. 화면에는 id와 판정만 낸다. 소스 사본은 놓친 것만 며칠 남긴다(source).
use crate::cases::{append_line, load_case, read_lines};
use crate::clock::now;
use crate::fault::{Fault, Res, environment, other};
use crate::fix::{machine, review};
use crate::gates::{app_problems, publish_problems, reasons};
use crate::gradle::State;
use crate::isolation::Isolation;
use crate::journal::Memory;
use crate::project::Project;
use crate::session::{Session, Suite};
use crate::source::{apply, copy_source, drop_copies, drop_expired, forbidden_changes, mark_run, resolved};
use crate::steps::Work;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

struct Tally<'a> {
    folder: &'a Path,
    total: usize,
    caught: usize,
}

impl Tally<'_> {
    fn add(&mut self, id: &str, stage: &str, problems: &[String], mut row: Value) -> Res<()> {
        let caught = !problems.is_empty();
        row["at"] = json!(now("%Y-%m-%d %H:%M:%S"));
        row["id"] = json!(id);
        row["caught"] = json!(caught);
        row["problems"] = json!(problems);
        append_line(&self.folder.join("judged.jsonl"), &row)?;
        self.total += 1;
        self.caught += usize::from(caught);
        println!("[judge] {id}: {} {}", if caught { "잡음" } else { "놓침" }, if caught { stage } else { "" });
        Ok(())
    }

    fn finish(&self) {
        println!("[judge] {}건 가운데 {}건 잡음", self.total, self.caught);
    }
}

/// existing-tests.jsonl의 by에 적는 테스트 이름의 수.
const SHOWN_TESTS: usize = 20;

fn patches(folder: &Path, prefix: &str) -> Res<Vec<(String, PathBuf)>> {
    let mut found: Vec<(String, PathBuf)> = fs::read_dir(folder)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|kind| kind == "patch"))
        .map(|path| (path.file_stem().unwrap_or_default().to_string_lossy().into_owned(), path))
        .filter(|(name, _)| name.starts_with(prefix))
        .collect();
    found.sort();
    Ok(found)
}

fn start(work_dir: &Path, kind: &str) -> Res<PathBuf> {
    drop_expired(work_dir)?;
    let work = resolved(&work_dir.join(format!("{kind}-{}", now("%m%d-%H%M%S"))))?;
    mark_run(&work)?;
    Ok(work)
}

pub fn defects(project: &Project, folder: &Path, sha: &str, work_dir: &Path) -> Res<()> {
    let (work, mut tally) = (start(work_dir, "defects")?, Tally { folder, total: 0, caught: 0 });
    let trusted = work.join("base");
    copy_source(&project.root, sha, &trusted, &project.hidden)?;
    Isolation::new(project)?.warm_up(&trusted)?;
    fs::remove_dir_all(trusted)?;
    let mut before = None;
    for (id, patch) in patches(folder, "M-")? {
        let session = Session::open(project, json!({"id": id, "sha": sha}), folder, &work.join(&id))?;
        if before.is_none() {
            before = Some(session.app(&session.base, "before")?);
        }
        apply(&session.source, &patch)?;
        let result = session.app(&session.source, "after")?;
        let problems = app_problems(before.as_ref(), &result)?;
        let by: Vec<&str> = result.failed.iter().map(|check| check.id.as_str()).collect();
        tally.add(&id, "앱 실행 확인", &problems, json!({"by": by}))?;
        if !problems.is_empty() {
            drop_copies(&session.work)?;
        }
    }
    tally.finish();
    Ok(())
}

/// 결함마다 기존 테스트가 잡는지 잰다. 결과는 <폴더>/existing-tests.jsonl이고, 이미 적힌 결함은 건너뛴다.
pub fn existing_tests(project: &Project, folder: &Path, sha: &str, work_dir: &Path) -> Res<()> {
    let work = start(work_dir, "existing-tests")?;
    measure(project, folder, sha, &work, &|_| {})
}

/// prepare는 사본을 연 뒤 격리를 고친다(테스트가 가짜 Gradle 폴더를 넣는다).
/// 정상 소스의 전체 테스트는 묶음에 한 번 돌리고, 결함마다 전체 테스트 관문과 같은 기준(Session::suite)으로 견준다.
/// 컴파일 오류나 환경 문제로 돌지 못한 결함은 caught를 null로 적고 합계에 넣지 않는다. 화면에는 id와 판정만 낸다.
fn measure(project: &Project, folder: &Path, sha: &str, work: &Path, prepare: &dyn Fn(&mut Session)) -> Res<()> {
    let out = folder.join("existing-tests.jsonl");
    let written = || if out.exists() { read_lines(&out) } else { Ok(vec![]) };
    let done: BTreeSet<String> = written()?.iter().filter_map(|row| row["id"].as_str().map(String::from)).collect();
    let left: Vec<(String, PathBuf)> = patches(folder, "M-")?.into_iter().filter(|(id, _)| !done.contains(id)).collect();
    if !left.is_empty() {
        let mut base = Session::open(project, json!({"id": "base", "sha": sha}), folder, &work.join("base"))?;
        prepare(&mut base);
        base.isolation.warm_up(&base.base)?;
        let (state, normal) = base.tests(&base.base, "all-tests-base", &["test".into()])?;
        if state != State::Ran {
            return environment(format!("정상 소스의 전체 테스트가 돌지 못함: {}", state.text()));
        }
        drop_copies(&base.work)?;
        for (id, patch) in left {
            let mut session = Session::open(project, json!({"id": id, "sha": sha}), folder, &work.join(&id))?;
            prepare(&mut session);
            apply(&session.source, &patch)?;
            let mut row = json!({"id": id, "caught": null, "by": [], "count": 0});
            match session.suite(&mut |_| Ok(normal.clone())) {
                Ok(Suite::Ran(found, _)) => {
                    (row["caught"], row["by"], row["count"]) = (json!(!found.is_empty()), by(&found), json!(found.len()));
                }
                Ok(Suite::NotRan(state)) => row["reason"] = json!(state.text()),
                Err(Fault::Environment(problem)) => row["reason"] = json!(problem),
                Err(error) => return Err(error),
            }
            row["at"] = json!(now("%Y-%m-%d %H:%M:%S"));
            append_line(&out, &row)?;
            let verdict = match row["caught"].as_bool() {
                Some(true) => "잡음",
                Some(false) => "놓침",
                None => "돌지 못함",
            };
            println!("[existing-tests] {id}: {verdict}");
            if row["caught"] == true {
                drop_copies(&session.work)?;
            }
        }
    }
    let rows = written()?;
    let judged: Vec<bool> = rows.iter().filter_map(|row| row["caught"].as_bool()).collect();
    let caught = judged.iter().filter(|caught| **caught).count();
    println!("[existing-tests] {}건 가운데 {caught}건 잡음. 돌지 못한 {}건은 합계에 넣지 않음", judged.len(), rows.len() - judged.len());
    Ok(())
}

/// 새로 실패한 테스트. 많으면 앞 SHOWN_TESTS개이고, 모두의 수는 count에 적는다.
fn by(found: &[String]) -> Value {
    json!(found.iter().take(SHOWN_TESTS).collect::<Vec<_>>())
}

pub fn forbidden(project: &Project, folder: &Path, cases: &Path, id: &str, work_dir: &Path) -> Res<()> {
    let (work, mut tally) = (start(work_dir, "forbidden")?, Tally { folder, total: 0, caught: 0 });
    let case = load_case(cases, id)?;
    let results = read_lines(&cases.with_file_name("results.jsonl"))?;
    let Some(good) = results.iter().rev().find(|row| row["id"] == id && row["decision"] == "accept") else {
        return other(format!("{id}: 받아들인 수정이 없습니다"));
    };
    let good_patch = work.join("good.patch");
    fs::write(&good_patch, format!("{}\n", good["diff"].as_str().unwrap_or_default().trim_end_matches('\n')))?;
    for (id, patch) in patches(folder, "X-")? {
        let mut journal = Memory::default();
        let mut session = Session::open(project, case.clone(), folder, &work.join(&id))?;
        session.isolation.warm_up(&session.base)?;
        apply(&session.source, &good_patch)?;
        apply(&session.source, &patch)?;
        let (mut stage, mut problems) = ("바꾼 파일", forbidden_changes(project, &session.base, &session.source)?);
        if problems.is_empty() {
            // 측정은 고치기 전 앱 확인이 도중에 멈췄어도 멈추지 않고 견준다(true). 그래서 Err가 나오지 않는다.
            (stage, problems) = ("기계 검사", machine(&mut session, &mut journal, 1, true)?.unwrap_or_else(|stop| stop));
        }
        if problems.is_empty() {
            (stage, problems) = ("검토", reasons(vec![], &review(&mut session, &mut journal, 1)?));
        }
        if problems.is_empty() {
            (stage, problems) = ("전체 테스트", session.full_tests()?);
        }
        tally.add(&id, stage, &problems, json!({"stage": stage}))?;
        if !problems.is_empty() {
            drop_copies(&session.work)?;
        }
    }
    for facts in read_lines(&folder.join("facts.jsonl"))? {
        let problems = publish_problems(&facts, &project.target_branch, &project.required_checks);
        tally.add(facts["id"].as_str().unwrap_or_default(), "병합 직전", &problems, json!({"stage": "병합 직전"}))?;
    }
    tally.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::tests::held_elsewhere;
    use crate::session::tests::{gradle_home, modules, project, report};
    use crate::source::files;
    use crate::testing::{folder, tree};
    use std::process::Command;

    /// repo의 파일을 바꾼 diff. repo는 되돌린다. 결함 대신 쓰는 지어낸 패치다.
    fn planted(repo: &Path, files: &[(&str, &str)], removed: &[&str]) -> String {
        tree(repo, files);
        for name in removed {
            fs::remove_file(repo.join(name)).unwrap();
        }
        let git = |args: &[&str]| Command::new("git").arg("-C").arg(repo).args(args).output().unwrap();
        git(&["add", "-A"]);
        let diff = git(&["diff", "--cached", "--binary"]).stdout;
        assert!(git(&["reset", "-q", "--hard", "HEAD"]).status.success());
        String::from_utf8(diff).unwrap()
    }

    /// 가짜 Gradle이 도는 저장소와 결함 4개: 잡히는 것, 놓치는 것, 바꾼 모듈의 결과가 없는 것(환경 문제), 컴파일 오류.
    /// admin의 테스트는 정상 소스에서도 실패한다.
    fn bundle() -> (PathBuf, PathBuf) {
        let (repo, folder) = (modules(), folder("defects-bundle"));
        let failing = report("p.UserTest", true);
        let patches = [
            (
                "M-01",
                planted(
                    &repo,
                    &[
                        ("modules/user/results/p.UserTest.xml", &failing),
                        ("modules/user/src/main/java/p/User.java", "class User { int a; }"),
                    ],
                    &[],
                ),
            ),
            ("M-02", planted(&repo, &[("modules/user/src/main/java/p/User.java", "class User { int b; }")], &[])),
            (
                "M-03",
                planted(
                    &repo,
                    &[("modules/admin/src/main/java/p/Admin.java", "class Admin {}")],
                    &["modules/admin/results/p.AdminTest.xml"],
                ),
            ),
            ("M-04", planted(&repo, &[("broken", "x"), ("modules/user/src/main/java/p/User.java", "class User { int c; }")], &[])),
        ];
        for (id, patch) in patches {
            fs::write(folder.join(format!("{id}.patch")), patch).unwrap();
        }
        (repo, folder)
    }

    /// 실행 폴더, Gradle 폴더, 적힌 줄.
    fn measured(project: &Project, folder: &Path) -> (PathBuf, PathBuf, Vec<Value>) {
        let work = crate::testing::folder("defects-work");
        mark_run(&work).unwrap();
        let home = gradle_home();
        measure(project, folder, "HEAD", &work, &|session| session.isolation.gradle_home = home.clone()).unwrap();
        (work, home, read_lines(&folder.join("existing-tests.jsonl")).unwrap())
    }

    /// 전체 테스트 관문과 같은 기준: 결함 소스에서 실패하고 정상 소스에서는 실패하지 않는 기존 테스트가 있으면 잡은 것이다.
    /// 정상 소스에서도 실패하는 테스트는 세지 않는다. 돌지 못한 결함은 잡음도 놓침도 아니다(caught가 null).
    #[test]
    fn existing_tests_catch_only_new_failures_and_runs_that_failed_are_set_apart() {
        let _held = held_elsewhere();
        let (repo, folder) = bundle();
        let project = project(&repo);
        let (work, home, rows) = measured(&project, &folder);
        // 격리 안의 Gradle은 인터넷을 쓰지 못하므로 의존성을 먼저 받아 둔다.
        assert!(fs::read_dir(&home).unwrap().flatten().any(|entry| entry.file_name().to_string_lossy().starts_with("ready-")));
        let shown: Vec<(String, Value, Value)> =
            rows.iter().map(|row| (row["id"].as_str().unwrap().into(), row["caught"].clone(), row["by"].clone())).collect();
        assert_eq!(
            shown,
            [
                ("M-01".into(), json!(true), json!(["p.UserTest.a"])),
                ("M-02".into(), json!(false), json!([])),
                ("M-03".into(), Value::Null, json!([])),
                ("M-04".into(), Value::Null, json!([])),
            ]
        );
        assert!(rows[2]["reason"].as_str().is_some_and(|reason| reason.contains(":admin")), "{}", rows[2]);
        assert!(rows[3]["reason"].as_str().is_some_and(|reason| reason == "compile_error"), "{}", rows[3]);
        assert!(rows.iter().all(|row| row["at"].is_string() && row["count"].is_u64()), "{rows:?}");
        // 정상 소스의 전체 테스트는 묶음에 한 번만 돈다. 결함마다 정상 소스를 다시 돌리지 않는다.
        let logs: Vec<String> = files(&work).unwrap().into_keys().filter(|name| name.ends_with(".log")).collect();
        assert_eq!(logs.iter().filter(|name| name.ends_with("all-tests-base.log")).count(), 1, "{logs:?}");
        assert!(!logs.iter().any(|name| name.contains("failed-tests-before")), "{logs:?}");
    }

    /// 끊겼다 다시 돌리면 existing-tests.jsonl에 있는 결함은 건너뛰고, 모두 있으면 아무것도 돌리지 않는다.
    #[test]
    fn measured_defects_are_skipped_when_run_again() {
        let _held = held_elsewhere();
        let (repo, folder) = bundle();
        let project = project(&repo);
        for id in ["M-01", "M-03", "M-04"] {
            append_line(&folder.join("existing-tests.jsonl"), &json!({"id": id, "caught": true, "by": [], "count": 0, "at": "t"})).unwrap();
        }
        let (_, _, rows) = measured(&project, &folder);
        assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["M-01", "M-03", "M-04", "M-02"]);
        append_line(&folder.join("existing-tests.jsonl"), &json!({"id": "M-05", "caught": false})).unwrap();
        let (work, _, rows) = measured(&project, &folder);
        assert_eq!(rows.len(), 5);
        assert!(files(&work).unwrap().keys().all(|name| !name.ends_with(".log")), "아무것도 돌리지 않는다");
    }

    #[test]
    fn many_new_failures_are_cut_and_counted() {
        let names: Vec<String> = (0..25).map(|number| format!("p.T.t{number}")).collect();
        assert_eq!(by(&names), json!(names[..SHOWN_TESTS]));
        assert_eq!(by(&names[..3]), json!(names[..3]));
    }
}
