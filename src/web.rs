//! 작업을 보고 다루는 화면. 이 맥에서만 열린다.
//!
//! - 127.0.0.1에만 열고, 주소가 이 화면의 것일 때만 답한다. 다른 사이트가 이름을 바꿔 들어오는 것을 막는다.
//! - 바꾸는 요청은 이 화면만 붙일 수 있는 머리말(GUARD)이 있어야 한다. 다른 사이트의 화면이 대신 누르지 못한다.
use crate::fault::{Fault, Res, other};
use crate::github::GitHub;
use crate::http::{Request, reply, send, send_bytes};
use crate::jobs::{Runner, act, add, runs, work_in};
use crate::store::{Job, Kind, Status, Store, now};
use crate::{machine, publish, screens, watch};
use serde_json::{Value, json};
use std::fs::File;
use std::io::BufReader;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

/// 작업 화면의 포트. 따로 정하지 않으면 이것이다.
pub const PORT: u16 = 4870;
const GUARD: &str = "x-boxbox";
/// 옛 이름. 이름을 바꾸기 전에 열어 둔 화면이 새로 고칠 때까지 이 이름을 보낸다. 5단계에서 없앰
const OLD_GUARD: &str = "x-ai-workflow";
const SHOWN_JOBS: i64 = 200;
const PAGE: &str = include_str!("web/index.html");
const STYLE: &str = include_str!("web/style.css");
const SCRIPT: &str = include_str!("web/app.js");
const HEADERS: [&str; 4] = [
    "Content-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    "X-Content-Type-Options: nosniff",
    "Referrer-Policy: no-referrer",
    "Cache-Control: no-store",
];

fn shown(job: &Job) -> Value {
    json!({"id": job.id, "project": job.project, "kind": job.kind.text(), "title": job.title, "status": job.status.text(), "reasons": job.reasons,
        "stopping": job.stopping, "restarts": job.restarts, "created": job.created, "started": job.started, "finished": job.finished,
        "origin": job.origin()})
}

fn list(store: &Store) -> Res<Value> {
    let mut jobs = Vec::new();
    for job in store.jobs(SHOWN_JOBS)? {
        let mut row = shown(&job);
        if job.status == Status::Running {
            row["step"] = store.steps(job.id)?.into_iter().find(|step| step["finished"].is_null()).unwrap_or_default();
        }
        // 배터리로 도는 동안 자동 확인이 기다리는 까닭을 보여 준다.
        row["held"] = json!(job.status == Status::Waiting && job.is_auto() && !machine::is_plugged());
        jobs.push(row);
    }
    let watched: Vec<Value> = (store.watched()?.into_iter())
        .map(|row| json!({"project": row.name, "branch": row.branch, "checked": row.checked, "trouble": row.trouble}))
        .collect();
    let projects: Vec<String> = store.projects()?.into_iter().map(|(name, _)| name).collect();
    Ok(json!({"projects": projects, "watched": watched, "jobs": jobs}))
}

fn detail(store: &Store, id: i64) -> Res<Value> {
    let job = store.job(id)?;
    let mut row = shown(&job);
    row["sha"] = job.detail["sha"].clone();
    for key in ["symptom", "commits", "more_commits"] {
        row[key] = job.detail[key].clone();
    }
    row["received"] = job.received();
    let steps = store.steps(id)?;
    row["publishable"] = json!(publish::offered(&job, &steps));
    row["steps"] = json!(steps);
    row["diff"] = json!(store.diff(id)?);
    Ok(row)
}

fn create(store: &Store, body: &Value) -> Res<Value> {
    let text = |key: &str| body[key].as_str().unwrap_or_default();
    let Some(kind) = Kind::parse(text("kind")) else { return other("작업의 종류를 고르세요") };
    let Some((_, file)) = store.projects()?.into_iter().find(|(name, _)| name == text("project")) else {
        return other("프로젝트를 고르세요");
    };
    let from = match &body["from"] {
        Value::Null => None,
        id => Some(id.as_i64().ok_or_else(|| Fault::Other("작업 번호가 아닙니다".into()))?),
    };
    Ok(json!({"id": add(store, &file, kind, text("revision"), text("title"), text("symptom"), from)?}))
}

/// 받아들인 수정의 화면 그림. 작업이 있고, 이 도구가 정한 이름의 그림이 남아 있을 때만 준다.
fn picture(stream: TcpStream, store: &Store, runs: &Path, id: &str, name: &str) -> Res<()> {
    let job = id.parse::<i64>().ok().filter(|id| store.job(*id).is_ok());
    match job.and_then(|id| screens::file(&work_in(runs, id), name)) {
        Some(bytes) => send_bytes(stream, 200, "image/png", &HEADERS, &bytes),
        None => reply(stream, 404, &json!({"message": "없는 그림입니다"})),
    }
}

/// 이 화면에서 온 요청인지. 아니면 거절하는 까닭.
fn refusal(request: &Request, method: &str, port: u16) -> Option<&'static str> {
    let mine = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
    if !request.header("host").is_some_and(|host| mine.iter().any(|name| name == host)) {
        return Some("이 화면의 주소가 아닙니다");
    }
    if method == "GET" {
        return None;
    }
    let same = request.header("origin").is_none_or(|origin| mine.iter().any(|name| origin == format!("http://{name}")));
    let guarded = [GUARD, OLD_GUARD].iter().any(|name| request.header(name).is_some());
    (!guarded || !same).then_some("이 화면에서 보낸 요청이 아닙니다")
}

fn answer(stream: TcpStream, folder: &Path, runs: &Path, github: &GitHub, port: u16) -> Res<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let Some(request) = Request::read(&mut BufReader::new(stream.try_clone()?))? else { return Ok(()) };
    let mut words = request.head[0].split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default().split('?').next().unwrap_or_default());
    if let Some(reason) = refusal(&request, method, port) {
        return reply(stream, 403, &json!({"message": reason}));
    }
    let file = match (method, path) {
        ("GET", "/") => Some(("text/html; charset=utf-8", PAGE)),
        ("GET", "/style.css") => Some(("text/css; charset=utf-8", STYLE)),
        ("GET", "/app.js") => Some(("text/javascript; charset=utf-8", SCRIPT)),
        _ => None,
    };
    if let Some((kind, body)) = file {
        return send(stream, 200, kind, &HEADERS, body);
    }
    let store = Store::open(folder)?;
    let parts: Vec<&str> = path.split('/').skip(1).collect();
    if let ("GET", ["api", "jobs", id, "screens", name]) = (method, parts.as_slice()) {
        return picture(stream, &store, runs, id, name);
    }
    let number = |text: &str| text.parse::<i64>().map_err(|_| Fault::Other("작업 번호가 아닙니다".into()));
    let result = match (method, parts.as_slice()) {
        ("GET", ["api", "jobs"]) => list(&store),
        ("POST", ["api", "jobs"]) => serde_json::from_slice(&request.body).map_err(Fault::from).and_then(|body| create(&store, &body)),
        ("GET", ["api", "jobs", id]) => number(id).and_then(|id| detail(&store, id)),
        ("POST", ["api", "jobs", id, "publish"]) => {
            number(id).and_then(|id| publish::publish(&store, runs, github, id)).map(|id| json!({"id": id}))
        }
        ("POST", ["api", "jobs", id, action]) => number(id).and_then(|id| act(&store, id, action)).map(|id| json!({"id": id})),
        _ => return reply(stream, 404, &json!({"message": "없는 주소입니다"})),
    };
    match result {
        Ok(value) => send(stream, 200, "application/json", &HEADERS[1..], &value.to_string()),
        Err(error) => reply(stream, 400, &json!({"message": error.to_string()})),
    }
}

/// 같은 문제는 한 번만 적는다. 되풀이해 도는 동안 기록이 끝없이 늘지 않게 한다.
fn complain(who: &str, said: &mut String, result: Res<()>) {
    let now = result.err().map_or(String::new(), |error| error.to_string());
    if now != *said && !now.is_empty() {
        eprintln!("[{who}] {now}");
    }
    *said = now;
}

/// 화면을 열고 작업을 돌린다. 끝내기 전까지 돌아오지 않는다.
pub fn serve(folder: &Path, port: u16) -> Res<()> {
    let store = Store::open(folder)?;
    let only = File::create(folder.join("serve.lock"))?;
    if only.try_lock().is_err() {
        return other("이미 다른 창에서 떠 있습니다");
    }
    let server = TcpListener::bind(("127.0.0.1", port))?;
    let port = server.local_addr()?.port();
    println!("http://127.0.0.1:{port}");
    let shared = folder.to_path_buf();
    std::thread::spawn(move || {
        for stream in server.incoming().flatten() {
            let folder = shared.clone();
            std::thread::spawn(move || {
                if let Err(error) = answer(stream, &folder, &runs(), &GitHub::default(), port) {
                    eprintln!("[web] {error}");
                }
            });
        }
    });
    // 원격 조회는 오래 걸릴 수 있어 작업을 돌리는 것과 나눈다.
    let shared = folder.to_path_buf();
    std::thread::spawn(move || {
        let mut said = String::new();
        loop {
            complain("watch", &mut said, Store::open(&shared).and_then(|store| watch::tick(&store, now())));
            std::thread::sleep(Duration::from_secs(15));
        }
    });
    let (mut runner, mut said) = (Runner::new(folder), String::new());
    loop {
        complain("jobs", &mut said, runner.tick(&store));
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::jobs::tests::setup;
    use crate::journal::{Journal, Key};
    use crate::testing::folder;
    use std::io::{Read, Write};

    fn ask(folder: &Path, text: &str) -> (u16, String) {
        ask_with(folder, &GitHub::nowhere(), text)
    }

    /// 실행 폴더는 기록 폴더 아래의 runs로 준다.
    fn ask_with(folder: &Path, github: &GitHub, text: &str) -> (u16, String) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(text.replace("PORT", &port.to_string()).as_bytes()).unwrap();
        answer(server.accept().unwrap().0, folder, &folder.join("runs"), github, port).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), format!("{head}\n{body}"))
    }

    /// 답을 머리말과 본문으로 나눈다.
    fn exchange(serve: impl FnOnce(TcpStream)) -> (String, Vec<u8>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        serve(server.accept().unwrap().0);
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        let at = answer.windows(4).position(|four| four == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&answer[..at]).into_owned(), answer[at + 4..].to_vec())
    }

    pub fn get(folder: &Path, path: &str) -> (u16, String) {
        ask(folder, &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n\r\n"))
    }

    /// 화면이 보내는 것과 같은 요청. 상태 코드와 답의 JSON.
    pub fn post(folder: &Path, path: &str, body: &Value) -> (u16, Value) {
        post_with(folder, &GitHub::nowhere(), path, body)
    }

    pub fn post_with(folder: &Path, github: &GitHub, path: &str, body: &Value) -> (u16, Value) {
        let body = body.to_string();
        let head = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n{GUARD}: 1\r\nContent-Length: {}", body.len());
        read(ask_with(folder, github, &format!("{head}\r\n\r\n{body}")))
    }

    pub fn read((status, answer): (u16, String)) -> (u16, Value) {
        (status, serde_json::from_str(answer.lines().last().unwrap()).unwrap())
    }

    /// 끝난 확인 작업. 값은 지어낸 것이다.
    fn checked(store: &Store, project: &str, status: Status, failed: &Value) -> i64 {
        let id = store.add_job(project, Kind::Check, "확인", &json!({"sha": "abc", "revision": "develop", "symptom": ""})).unwrap();
        let mut journal = store.journal(id);
        journal.begin(Key(0, "앱 확인")).unwrap();
        let verdict = if status == Status::Done { "pass" } else { "fail" };
        journal.record(Key(0, "앱 확인"), &json!({"verdict": verdict, "passed": 3, "failed": failed, "completed": true})).unwrap();
        store.finish(id, status, &[], None).unwrap();
        id
    }

    /// 원래 확인 작업의 기록에서 읽은 실패 항목이 빠짐없이 남고, 그 기록이 바뀌어도 그대로다.
    #[test]
    fn fix_handed_over_from_a_check_keeps_every_failure_as_recorded() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        // 멈춘 이유에는 20개까지만 남는다. 로그의 자리처럼 AI에 넘기지 않는 값도 받은 내용에는 남는다.
        let error =
            json!({"origin": "app-log", "kind": "request", "message": "널 값", "count": 4, "log": {"path": "a.log", "lines": [1, 9]}});
        let failed: Vec<Value> =
            (0..25).map(|at| json!({"id": format!("item-{at}"), "expected": 200, "actual": 500, "error": error})).collect();
        let check = checked(&store, "shop", Status::Stopped, &json!(failed));
        let body = json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": "화면이 채운 글", "from": check});
        let (status, made) = post(&state, "/api/jobs", &body);
        assert_eq!(status, 200, "{made}");
        let opened = || read(get(&state, &format!("/api/jobs/{}", made["id"]))).1;
        let job = opened();
        assert_eq!((&job["origin"], &job["symptom"]), (&json!({"route": "check", "job": check}), &json!("화면이 채운 글")));
        assert_eq!(job["received"], json!({"failed": failed, "passed": 3, "problem": null, "completed": true}));
        assert_eq!(read(get(&state, "/api/jobs")).1["jobs"][0]["origin"], job["origin"]);
        store.journal(check).record(Key(0, "앱 확인"), &json!({"verdict": "pass", "passed": 28, "failed": []})).unwrap();
        assert_eq!(opened()["received"], job["received"]);
    }

    /// 실패 항목 없이 도중에 멈춘 확인. 몇 개까지 통과했고 왜 멈췄는지가 남아야 한다.
    #[test]
    fn check_that_stopped_midway_hands_over_why_it_stopped() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        let check = checked(&store, "shop", Status::Stopped, &json!([]));
        let result =
            json!({"verdict": "pass", "passed": 3, "failed": [], "problem": "로그인 화면에서 멈춤", "metrics": {}, "completed": false});
        store.journal(check).record(Key(0, "앱 확인"), &result).unwrap();
        let body = json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": "s", "from": check});
        let (_, made) = post(&state, "/api/jobs", &body);
        let job = read(get(&state, &format!("/api/jobs/{}", made["id"]))).1;
        assert_eq!(job["received"], json!({"failed": [], "passed": 3, "problem": "로그인 화면에서 멈춤", "completed": false}));
    }

    /// 넘겨받은 수정의 제목은 실패한 항목의 이름과 나머지의 수다. 검사의 기대값과 예외의 글은 넣지 않는다.
    #[test]
    fn fix_handed_over_from_a_check_is_named_by_what_failed() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        let item = |id: &str| json!({"id": id, "expected": "기대값-원문", "actual": "실제값-원문", "error": {"message": "예외-원문"}});
        for (failed, title) in [
            (vec![item("order.list")], "앱 확인에서 order.list 실패".to_string()),
            (vec![item("order.list"), item("cart"), item("user")], "앱 확인에서 order.list 외 2개 실패".into()),
            (vec![item(&"가".repeat(80)), item("cart")], format!("앱 확인에서 {}… 외 1개 실패", "가".repeat(39))),
            (vec![], "앱 확인이 3개 통과 뒤 멈춤".into()),
        ] {
            let check = checked(&store, "shop", Status::Stopped, &json!(failed));
            let symptom = "앱 확인에서 아래 문제가 나온다.\n- 예외-원문";
            let mut body = json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": symptom, "from": check});
            let titled = |body: &Value| store.job(post(&state, "/api/jobs", body).1["id"].as_i64().unwrap()).unwrap().title;
            assert_eq!(titled(&body), title);
            body["title"] = json!("사람이 적은 제목");
            assert_eq!(titled(&body), "사람이 적은 제목");
        }
    }

    /// 같은 설정 파일이면 이름을 바꿨어도 같은 프로젝트다.
    #[test]
    fn check_can_be_handed_over_after_the_project_is_renamed() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        let check = checked(&store, "shop", Status::Stopped, &json!([{"id": "a", "expected": 1, "actual": 2}]));
        let renamed = std::fs::read_to_string(&project).unwrap().replace(r#""name": "shop""#, r#""name": "store""#);
        std::fs::write(&project, renamed).unwrap();
        let body = json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": "s", "from": check});
        let (status, made) = post(&state, "/api/jobs", &body);
        assert_eq!(status, 200, "{made}");
    }

    #[test]
    fn only_a_failed_check_of_the_same_project_can_be_handed_over() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        store.add_project("other", Path::new("/other/project.json")).unwrap();
        let failed = json!([{"id": "a", "expected": 1, "actual": 2}]);
        let elsewhere = checked(&store, "other", Status::Stopped, &failed);
        let passed = checked(&store, "shop", Status::Done, &json!([]));
        let fix = store.add_job("shop", Kind::Fix, "t", &json!({"sha": "abc", "symptom": "s"})).unwrap();
        store.finish(fix, Status::Stopped, &[], None).unwrap();
        for from in [json!(elsewhere), json!(passed), json!(fix), json!(fix + 1), json!("1"), json!(1.5)] {
            let (status, answer) =
                post(&state, "/api/jobs", &json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": "s", "from": from}));
            assert_eq!(status, 400, "{from}: {answer}");
        }
        assert_eq!(store.jobs(10).unwrap().len(), 3);
    }

    #[test]
    fn job_written_on_the_screen_keeps_the_words_as_received() {
        let (state, store, project) = setup();
        store.add_project("shop", &project).unwrap();
        let symptom = "가입하면 500이 난다.\n메일 kim@example.com, 전화 010-1234-5678";
        let (_, made) = post(&state, "/api/jobs", &json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": symptom}));
        let job = read(get(&state, &format!("/api/jobs/{}", made["id"]))).1;
        assert_eq!(job["origin"], json!({"route": "screen"}));
        assert_eq!(job["received"], "가입하면 500이 난다.\n메일 (이메일), 전화 (전화번호)");
        let (_, made) = post(&state, "/api/jobs", &json!({"project": "shop", "kind": "check", "revision": "HEAD"}));
        let job = read(get(&state, &format!("/api/jobs/{}", made["id"]))).1;
        assert_eq!((&job["origin"], &job["received"]), (&json!({"route": "screen"}), &Value::Null));
    }

    /// 출처를 적지 않던 때의 작업. 스스로 더한 것인지만 알고, 저장한 값은 고쳐 쓰지 않는다.
    #[test]
    fn jobs_saved_before_origins_are_still_shown() {
        let (state, store, _) = setup();
        store.add_project("shop", Path::new("/shop/project.json")).unwrap();
        let auto = json!({"sha": "abc", "revision": "develop", "symptom": "", "auto": true, "commits": ["abc 제목"], "more_commits": 2});
        for (kind, detail, origin, received) in [
            (Kind::Check, auto, json!({"route": "watch", "branch": "develop"}), json!({"commits": ["abc 제목"], "more_commits": 2})),
            (Kind::Fix, json!({"sha": "abc", "revision": "develop", "symptom": "s"}), json!({"route": "person"}), json!("s")),
            (Kind::Check, json!({"sha": "abc", "revision": "develop", "symptom": ""}), json!({"route": "person"}), Value::Null),
        ] {
            let id = store.add_job("shop", kind, "t", &detail).unwrap();
            let (status, job) = read(get(&state, &format!("/api/jobs/{id}")));
            assert_eq!((status, &job["origin"], &job["received"]), (200, &origin, &received));
            assert_eq!(read(get(&state, "/api/jobs")).1["jobs"][0]["origin"], origin);
            assert_eq!(store.job(id).unwrap().detail, detail);
        }
    }

    #[test]
    fn page_and_list_open_on_this_machine() {
        let folder = folder("web-test");
        let (status, page) = get(&folder, "/");
        assert!(status == 200 && page.contains("Content-Security-Policy") && page.contains("app.js"));
        assert_eq!((get(&folder, "/style.css").0, get(&folder, "/app.js").0, get(&folder, "/none").0), (200, 200, 404));
        assert!(get(&folder, "/api/jobs").1.ends_with(r#"{"projects":[],"watched":[],"jobs":[]}"#));
        assert_eq!(get(&folder, "/api/jobs/1").0, 400);
    }

    /// 남긴 그림은 작업이 있을 때, 이 도구가 정한 이름으로만 내준다. 이 화면의 주소가 아니면 그림도 거절한다.
    #[test]
    fn pictures_are_given_only_by_names_of_this_tool() {
        let (state, runs) = (folder("web-test"), folder("web-runs"));
        let store = Store::open(&state).unwrap();
        store.add_project("shop", Path::new("/shop/project.json")).unwrap();
        let id = store.add_job("shop", Kind::Fix, "t", &json!({})).unwrap();
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0";
        std::fs::create_dir_all(work_in(&runs, id).join("screens")).unwrap();
        std::fs::write(work_in(&runs, id).join("screens/01-before.png"), png).unwrap();
        let (head, body) = exchange(|stream| picture(stream, &store, &runs, &id.to_string(), "01-before.png").unwrap());
        assert!(head.starts_with("HTTP/1.1 200") && head.contains("Content-Type: image/png"), "{head}");
        assert!(
            head.contains("Content-Security-Policy: default-src 'self'") && head.contains("nosniff") && head.contains("no-store"),
            "{head}"
        );
        assert_eq!(body, png);
        for (job, name) in [
            (id.to_string(), "../../state.db"),
            (id.to_string(), "01-after.png"),
            ((id + 1).to_string(), "01-before.png"),
            ("x".into(), "01-before.png"),
        ] {
            let (head, _) = exchange(|stream| picture(stream, &store, &runs, &job, name).unwrap());
            assert!(head.starts_with("HTTP/1.1 404"), "{job} {name}: {head}");
        }
        assert!(get(&state, &format!("/api/jobs/{id}/screens/..%2Fstate.db")).1.contains("없는 그림"));
        let other = format!("GET /api/jobs/{id}/screens/01-before.png HTTP/1.1\r\nHost: evil.example:PORT\r\n\r\n");
        assert_eq!(ask(&state, &other).0, 403);
    }

    #[test]
    fn other_sites_can_neither_read_nor_press_buttons() {
        let folder = folder("web-test");
        assert_eq!(ask(&folder, "GET /api/jobs HTTP/1.1\r\nHost: evil.example:PORT\r\n\r\n").0, 403);
        let post = |headers: &str| ask(&folder, &format!("POST /api/jobs/1/stop HTTP/1.1\r\nHost: 127.0.0.1:PORT\r\n{headers}\r\n")).0;
        assert_eq!(post(""), 403);
        // 화면이 보내는 머리말이 서버가 받는 것과 같다. 다르면 모든 버튼이 거절된다.
        assert!(SCRIPT.to_lowercase().contains(&format!("\"{GUARD}\"")));
        for guard in ["X-Boxbox", "X-AI-Workflow"] {
            assert_eq!(post(&format!("{guard}: 1\r\nOrigin: http://evil.example\r\n")), 403, "{guard}");
            assert_eq!(post(&format!("{guard}: 1\r\nOrigin: http://127.0.0.1:PORT\r\n")), 400, "{guard}");
        }
    }
}
