//! 저장한 작업의 실행. 작업마다 프로그램을 따로 띄워, 하나가 잘못되어도 실행기와 화면은 남는다.
//!
//! - 한 번에 하나만 돌린다. 끝난 단계는 건너뛴다(journal).
//! - 도는지는 작업마다의 잠금 파일로 안다. 맥이 꺼졌다 켜져 잠금이 풀려 있으면 다시 기다리게 해 이어서 한다.
//! - 멈춤은 작업이 띄운 프로그램까지 함께 끝낸다.
use crate::app_check;
use crate::cases::field;
use crate::fault::{Res, other};
use crate::fix::drive;
use crate::gates::app_problems;
use crate::journal::{Journal, Key, once};
use crate::machine;
use crate::project::{Project, home};
use crate::publish;
use crate::screens;
use crate::session::Session;
use crate::source::{copy_source, drop_copies, drop_expired, git, mark_run};
use crate::store::{Job, Kind, Status, Store};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// 저절로 다시 시작하는 횟수. 넘으면 사람에게 넘긴다.
const RESTARTS: i64 = 3;
const STOP_LIMIT: Duration = Duration::from_secs(15);
const APP: &str = "앱 확인";

/// 소스 사본을 두는 곳. 맥이 다시 켜질 때 비워지는 임시 폴더에 두지 않는다.
pub fn runs() -> PathBuf {
    home().join("Library/Caches/boxbox/runs")
}

fn work_of(job: i64) -> PathBuf {
    work_in(&runs(), job)
}

/// runs 아래에서 작업의 실행 폴더.
pub fn work_in(runs: &Path, job: i64) -> PathBuf {
    runs.join(format!("job-{job}"))
}

fn lock_of(folder: &Path, job: i64) -> Res<File> {
    open_in(folder, &job.to_string())
}

/// 작업의 잠금과 출력을 두는 파일.
fn open_in(folder: &Path, name: &str) -> Res<File> {
    let locks = folder.join("locks");
    fs::create_dir_all(&locks)?;
    Ok(File::options().create(true).append(true).open(locks.join(name))?)
}

/// 커밋 이름을 번호로 바꾸어 작업을 더한다. 나중에 브랜치가 움직여도 같은 소스를 본다.
/// from은 실패를 넘긴 확인 작업의 번호다. 없으면 사람이 화면에서 등록한 것이다.
pub fn add(store: &Store, project_file: &Path, kind: Kind, revision: &str, title: &str, symptom: &str, from: Option<i64>) -> Res<i64> {
    let project = Project::load(project_file)?;
    let file = project_file.canonicalize()?;
    if revision.starts_with('-') {
        return other("커밋 이름이 아닙니다");
    }
    let sha = String::from_utf8(git(&project.root, &["rev-parse", "--verify", &format!("{revision}^{{commit}}")])?)?.trim().to_string();
    let symptom = symptom.trim();
    if kind == Kind::Fix && symptom.is_empty() {
        return other("증상을 적어야 합니다");
    }
    let mut detail = json!({"sha": sha, "revision": revision, "symptom": symptom, "origin": {"route": "screen"}});
    if let Some(id) = from {
        detail["origin"] = json!({"route": "check", "job": id});
        detail["received"] = failures(store, &file, id)?;
    }
    let title = match (title.trim(), kind) {
        ("", Kind::Fix) if from.is_some() => what_failed(&detail["received"]),
        ("", Kind::Fix) => headline(symptom),
        ("", Kind::Check) => format!("{} 확인", &sha[..7]),
        (title, _) => title.chars().take(80).collect(),
    };
    store.add_project(&project.name, &file)?;
    store.add_job(&project.name, kind, &title, &detail)
}

/// 실패한 확인 작업이 남긴 실패 항목 전체와 멈춘 까닭. 화면이 보낸 글이 아니라 그 작업의 기록에서 읽는다.
fn failures(store: &Store, project_file: &Path, id: i64) -> Res<Value> {
    let job = store.job(id)?;
    let result = store.journal(id).recall(Key(0, APP))?;
    match result {
        Some(result) if job.project_file == project_file && job.kind == Kind::Check && job.status == Status::Stopped => Ok(
            json!({"failed": result["failed"], "passed": result["passed"], "problem": result["problem"], "completed": result["completed"]}),
        ),
        _ => other(format!("{id}번은 이 프로젝트의 실패한 확인 작업이 아닙니다")),
    }
}

/// 확인 작업에서 넘긴 수정의 제목. 실패한 항목의 이름과 나머지의 수만 쓴다. 기대값과 예외의 글은 커밋과 PR의 제목에 실리므로 넣지 않는다.
fn what_failed(received: &Value) -> String {
    let failed: Vec<&str> = received["failed"].as_array().into_iter().flatten().filter_map(|check| check["id"].as_str()).collect();
    match failed.as_slice() {
        [] => format!("앱 확인이 {}개 통과 뒤 멈춤", received["passed"]),
        [only] => format!("앱 확인에서 {} 실패", cut(only, 40)),
        [first, rest @ ..] => format!("앱 확인에서 {} 외 {}개 실패", cut(first, 40), rest.len()),
    }
}

/// 증상의 첫 문장. 길면 자르고 표시한다.
fn headline(symptom: &str) -> String {
    let line = symptom.lines().next().unwrap_or_default();
    cut(line.split_once(". ").map_or(line, |(first, _)| first).trim_end_matches('.'), 60)
}

fn cut(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit { text.into() } else { format!("{}…", text.chars().take(limit - 1).collect::<String>()) }
}

struct Outcome {
    status: Status,
    reasons: Vec<String>,
    diff: Option<String>,
}

fn run_fix(store: &Store, job: &Job, project: &Project, work: &Path) -> Res<Outcome> {
    let mut session = Session::open(project, job.detail.clone(), work, work)?;
    session.isolation.warm_up(&session.base)?;
    let driven = drive(&mut session, &mut store.journal(job.id), false);
    let diff = Some(session.diff()?);
    match driven {
        Ok(reasons) if reasons.is_empty() => {
            publish::keep(project, &session.base, &session.source, work)?;
            Ok(Outcome { status: Status::Done, reasons, diff })
        }
        Ok(reasons) => Ok(Outcome { status: Status::Stopped, reasons, diff }),
        Err(error) => Ok(Outcome { status: Status::Paused, reasons: vec![error.to_string()], diff }),
    }
}

fn run_check(store: &Store, job: &Job, project: &Project, work: &Path) -> Res<Outcome> {
    let (source, out) = (work.join("source"), work.join("app.json"));
    let result = once(&mut store.journal(job.id), Key(0, APP), || {
        mark_run(work)?;
        if source.exists() {
            fs::remove_dir_all(&source)?;
        }
        copy_source(&project.root, field(&job.detail, "sha")?, &source, &project.hidden)?;
        Ok(app_check::check(project, &source, None, &out)?.0)
    })?;
    let reasons = app_problems(None, &result)?;
    let passed = reasons.is_empty() && result.completed;
    Ok(Outcome { status: if passed { Status::Done } else { Status::Stopped }, reasons, diff: None })
}

/// 작업 하나를 이 프로그램에서 돌린다.
pub fn run(folder: &Path, id: i64) -> Res<()> {
    let lock = lock_of(folder, id)?;
    if lock.try_lock().is_err() {
        return other(format!("{id}번 작업은 이미 돌고 있습니다"));
    }
    // AI가 고치고 검토하는 동안과 단계 사이에도 맥이 잠들지 않게 끝까지 쥔다.
    let _awake = machine::awake()?;
    let store = Store::open(folder)?;
    let (job, work) = (store.job(id)?, work_of(id));
    store.start(id)?;
    drop_expired(&runs())?;
    screens::limit(&runs(), screens::ALL_BYTES);
    let outcome = Project::load(&job.project_file).and_then(|project| match job.kind {
        Kind::Fix => run_fix(&store, &job, &project, &work),
        Kind::Check => run_check(&store, &job, &project, &work),
    });
    match outcome {
        Ok(outcome) => {
            store.finish(id, outcome.status, &outcome.reasons, outcome.diff.as_deref())?;
            if outcome.status == Status::Done {
                drop_copies(&work)?;
            }
        }
        Err(error) => store.finish(id, Status::Paused, &[error.to_string()], None)?,
    }
    Ok(())
}

/// 실행기. 화면을 띄운 프로그램 안에서 돈다.
pub struct Runner {
    folder: PathBuf,
    child: Option<(i64, Child)>,
    stop_asked: Option<Instant>,
}

impl Runner {
    pub fn new(folder: &Path) -> Runner {
        Runner { folder: folder.into(), child: None, stop_asked: None }
    }

    /// 한 번 살핀다. 멈추라는 작업을 멈추고, 끊긴 작업을 다시 기다리게 하고, 비었으면 다음 작업을 시작한다.
    pub fn tick(&mut self, store: &Store) -> Res<()> {
        if let Some((id, child)) = &mut self.child {
            if child.try_wait()?.is_none() {
                if store.job(*id)?.stopping {
                    let asked = *self.stop_asked.get_or_insert_with(Instant::now);
                    let signal = if asked.elapsed() > STOP_LIMIT { libc::SIGKILL } else { libc::SIGTERM };
                    unsafe { libc::killpg(child.id() as i32, signal) };
                }
                return Ok(());
            }
            // 작업이 갑자기 끝났으면 띄운 프로그램이 남아 있을 수 있다.
            unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
            self.child = None;
            self.stop_asked = None;
        }
        for job in store.with_status(Status::Running)? {
            if lock_of(&self.folder, job.id)?.try_lock().is_err() {
                return Ok(()); // 다른 곳에서 도는 작업이다.
            }
            if job.stopping {
                store.finish(job.id, Status::Paused, &["사용자가 멈춤".into()], None)?;
            } else if job.restarts >= RESTARTS {
                store.finish(job.id, Status::Paused, &[format!("{RESTARTS}번 다시 시작해도 도중에 끊김")], None)?;
            } else {
                store.wait_again(job.id, true)?;
            }
        }
        let waiting = store.with_status(Status::Waiting)?;
        // 스스로 더한 확인은 급하지 않아 배터리로 돌 때는 미룬다. 사람이 시작한 작업은 기다리지 않는다.
        if let Some(job) = waiting.iter().find(|job| !job.is_auto() || machine::is_plugged()) {
            let log = open_in(&self.folder, &format!("{}.log", job.id))?;
            let mut command = Command::new(std::env::current_exe()?);
            command.args(["job", &job.id.to_string()]).process_group(0).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
            store.start(job.id)?;
            self.child = Some((job.id, command.spawn()?));
        }
        Ok(())
    }
}

/// 사용자가 누른 것. 작업의 지금 상태에서 할 수 없으면 거절한다.
pub fn act(store: &Store, id: i64, action: &str) -> Res<i64> {
    let job = store.job(id)?;
    match (action, job.status) {
        ("stop", Status::Running) => store.ask_to_stop(id)?,
        ("stop", Status::Waiting) => store.finish(id, Status::Paused, &["사용자가 멈춤".into()], None)?,
        ("resume", Status::Paused) => store.wait_again(id, false)?,
        ("again", Status::Done | Status::Stopped | Status::Paused) => {
            let mut detail = job.detail.clone();
            detail["auto"] = json!(false);
            detail["origin"] = job.origin();
            detail["origin"]["again"] = json!(id);
            return store.add_job(&job.project, job.kind, &job.title, &detail);
        }
        _ => return other("지금 상태에서는 할 수 없습니다"),
    }
    Ok(id)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::fault::Fault;
    use crate::machine::tests::held_elsewhere;
    use crate::testing::{commit, folder, git as run_git, tree};

    /// 기록 폴더, 저장소, 커밋이 하나 있는 프로젝트(shop)의 설정 파일.
    pub fn setup() -> (PathBuf, Store, PathBuf) {
        let (state, repo) = (folder("jobs-test"), folder("jobs-repo"));
        tree(
            &repo,
            &[
                ("tools/guide.md", "g"),
                (
                    "tools/project.json",
                    r#"{"name": "shop", "editable": "a", "addable": "a", "module": "a", "hidden": [],
            "dependencies": [], "docker_images": [], "app_check": "x.py", "guide": "guide.md", "target_branch": "", "required_checks": []}"#,
                ),
            ],
        );
        run_git(&repo, &["init", "-q"]);
        commit(&repo, "a");
        let store = Store::open(&state).unwrap();
        (state, store, repo.join("tools/project.json"))
    }

    /// 단계가 모두 기록된 수정 작업을 run처럼 끝낸다. AI와 검사는 기록을 읽어 건너뛴다.
    pub fn pass(store: &Store, id: i64, project: &Project, work: &Path) {
        let outcome = run_fix(store, &store.job(id).unwrap(), project, work).unwrap();
        assert_eq!(outcome.status, Status::Done, "{:?}", outcome.reasons);
        store.finish(id, outcome.status, &outcome.reasons, outcome.diff.as_deref()).unwrap();
        drop_copies(work).unwrap();
    }

    #[test]
    fn check_without_a_new_result_file_is_an_environment_problem() {
        let _held = held_elsewhere();
        let (_, store, project_file) = setup();
        tree(project_file.parent().unwrap(), &[("x.py", "import sys\nsys.exit(2)\n")]);
        let id = add(&store, &project_file, Kind::Check, "HEAD", "", "", None).unwrap();
        let (job, project, work) = (store.job(id).unwrap(), Project::load(&project_file).unwrap(), folder("jobs-work"));
        // 앞서 끊긴 실행이 남긴 통과 결과.
        let earlier = r#"{"verdict": "pass", "passed": 5, "failed": [], "problem": null, "metrics": {}, "completed": true}"#;
        fs::write(work.join("app.json"), earlier).unwrap();
        let outcome = run_check(&store, &job, &project, &work);
        let shown = outcome.as_ref().map(|outcome| outcome.status);
        assert!(matches!(&outcome, Err(Fault::Environment(message)) if message.contains("결과를 남기지 못함")), "{shown:?}");
    }

    #[test]
    fn job_keeps_the_commit_even_if_the_branch_moves() {
        let (_, store, project) = setup();
        let id = add(&store, &project, Kind::Fix, "HEAD", "", "검색이 500을 낸다\n자세히", None).unwrap();
        let job = store.job(id).unwrap();
        assert_eq!((job.title.as_str(), job.detail["sha"].as_str().unwrap().len()), ("검색이 500을 낸다", 40));
        assert!(add(&store, &project, Kind::Fix, "HEAD", "", " ", None).is_err());
        assert!(add(&store, &project, Kind::Check, "없는커밋", "", "", None).is_err());
        assert!(add(&store, &project, Kind::Check, "--output=/tmp/x", "", "", None).is_err());
    }

    /// 다시 실행한 작업은 바로 앞 작업의 번호를 남기고, 처음 들어온 경로와 받은 내용을 이어받는다.
    #[test]
    fn again_points_to_the_job_before_and_keeps_where_it_first_came_from() {
        let (_, store, _) = setup();
        store.add_project("shop", Path::new("/shop/project.json")).unwrap();
        let again = |detail: &Value| {
            let id = store.add_job("shop", Kind::Fix, "t", detail).unwrap();
            store.finish(id, Status::Stopped, &[], None).unwrap();
            let next = act(&store, id, "again").unwrap();
            (id, store.job(next).unwrap())
        };
        let received = json!({"failed": [{"id": "cart"}], "completed": true});
        let (id, next) = again(&json!({"sha": "abc", "symptom": "s", "origin": {"route": "check", "job": 16}, "received": received}));
        assert_eq!((&next.detail["origin"], &next.detail["received"]), (&json!({"route": "check", "job": 16, "again": id}), &received));
        let (id, next) = again(&next.detail);
        assert_eq!(next.detail["origin"], json!({"route": "check", "job": 16, "again": id}));
        // 출처를 적지 않던 때의 작업.
        let (id, next) = again(&json!({"sha": "abc", "revision": "develop", "symptom": "", "auto": true, "commits": ["abc 제목"]}));
        assert_eq!(next.detail["origin"], json!({"route": "watch", "branch": "develop", "again": id}));
        let (id, next) = again(&json!({"sha": "abc", "revision": "develop", "symptom": "s"}));
        assert_eq!(next.detail["origin"], json!({"route": "person", "again": id}));
    }

    #[test]
    fn headline_is_the_first_sentence() {
        assert_eq!(headline("끝쪽을 열면 400이 난다. 예: 100쪽\n둘째 줄"), "끝쪽을 열면 400이 난다");
        assert!(headline(&"가".repeat(80)).ends_with('…') && headline(&"가".repeat(80)).chars().count() == 60);
    }

    #[test]
    fn interrupted_job_waits_again_until_the_limit() {
        let (state, store, project) = setup();
        let id = add(&store, &project, Kind::Check, "HEAD", "", "", None).unwrap();
        // 다른 작업이 돌고 있는 것처럼 잠가, 끊긴 작업을 바로 띄우지 않게 한다.
        for expected in 1..=RESTARTS {
            store.start(id).unwrap();
            let job = store.job(id).unwrap();
            assert!(job.restarts < RESTARTS);
            store.wait_again(id, true).unwrap();
            assert_eq!(store.job(id).unwrap().restarts, expected);
        }
        store.start(id).unwrap();
        Runner::new(&state).tick(&store).unwrap();
        let job = store.job(id).unwrap();
        assert_eq!(job.status, Status::Paused);
        assert!(job.reasons[0].as_str().unwrap().contains("도중에 끊김"));
    }

    #[test]
    fn job_running_elsewhere_is_left_alone() {
        let (state, store, project) = setup();
        let id = add(&store, &project, Kind::Check, "HEAD", "", "", None).unwrap();
        store.start(id).unwrap();
        let lock = lock_of(&state, id).unwrap();
        lock.lock().unwrap();
        Runner::new(&state).tick(&store).unwrap();
        assert_eq!(store.job(id).unwrap().status, Status::Running);
        store.ask_to_stop(id).unwrap();
        lock.unlock().unwrap();
        Runner::new(&state).tick(&store).unwrap();
        assert_eq!(store.job(id).unwrap().reasons, json!(["사용자가 멈춤"]));
    }

    #[test]
    fn buttons_work_only_in_their_state() {
        let (_, store, project) = setup();
        let id = add(&store, &project, Kind::Check, "HEAD", "", "", None).unwrap();
        assert!(act(&store, id, "resume").is_err() && act(&store, id, "again").is_err() && act(&store, id, "삭제").is_err());
        act(&store, id, "stop").unwrap();
        assert_eq!(store.job(id).unwrap().status, Status::Paused);
        act(&store, id, "resume").unwrap();
        assert_eq!(store.job(id).unwrap().status, Status::Waiting);
        store.finish(id, Status::Stopped, &[], None).unwrap();
        let next = act(&store, id, "again").unwrap();
        assert!(next != id && store.job(next).unwrap().detail["sha"] == store.job(id).unwrap().detail["sha"]);
    }
}
