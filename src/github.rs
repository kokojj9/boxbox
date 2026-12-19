//! GitHub에 PR을 만든다. 사람이 올리기를 누를 때만 publish가 부른다. 병합, 검토자, 라벨, 댓글은 다루지 않는다.
//!
//! - 토큰은 쓸 때마다 맥의 열쇠고리에서 읽는다(이름 SERVICE, 계정 "owner/repo"). 인자, 환경 변수, 기록, 오류의 글에 두지 않는다.
//!   curl에는 표준 입력의 설정으로 주고, git에는 열쇠고리를 읽는 명령만 알려 준다
//! - 토큰은 정해 둔 두 주소(GitHub::default)로만 보낸다. 설정 파일과 환경 변수로 바꿀 수 없고, 다른 주소로 넘기는 답을 따라가지 않는다
//! - 응답의 글은 남기지 않는다. 상태 코드로 까닭을 나누고 사용자가 할 일을 알린다
use crate::fault::{Res, other};
use crate::process::{self, quoted};
use crate::project::home;
use crate::steps::PullRequest;
use regex::Regex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

const SERVICE: &str = "boxbox-github";
const SECURITY: &str = "/usr/bin/security";
const CURL: &str = "/usr/bin/curl";
/// 열쇠고리가 잠겨 있으면 맥이 암호를 묻는 창을 띄운다. 그 답을 기다리는 시간이다.
const KEYCHAIN_LIMIT: Duration = Duration::from_secs(60);
/// 열쇠고리에 그 항목이 없을 때 security의 종료 코드.
const NOT_FOUND: i32 = 44;

/// 주소 두 모양: scheme://host/경로와 host:경로. 사용자 이름과 암호가 앞에 붙을 수 있다.
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    let host = r"(?:www\.|ssh\.)?github\.com";
    Regex::new(&format!(r"(?i)^(?:(?:https?|ssh|git)://(?:[^/]*@)?{host}(?::\d+)?/|(?:[^/@:]*@)?{host}:/?)(.*)$")).unwrap()
});
static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w-]+/[\w.-]*[\w-][\w.-]*$").unwrap());
static STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"returned error: (\d{3})").unwrap());

/// 요청을 보내는 주소와 토큰을 찾는 곳. 테스트만 다른 값을 넘긴다.
#[derive(Clone)]
pub struct GitHub {
    api: String,
    web: String,
    /// 토큰을 찾는 열쇠고리 파일. 없으면 사용자의 열쇠고리다.
    keychain: Option<PathBuf>,
    /// 답을 기다리는 시간.
    seconds: u64,
}

impl Default for GitHub {
    fn default() -> GitHub {
        GitHub { api: "https://api.github.com".into(), web: "https://github.com".into(), keychain: None, seconds: 30 }
    }
}

/// GitHub의 저장소. name은 "owner/repo"다.
pub struct Repository<'a> {
    pub github: &'a GitHub,
    pub name: String,
}

/// 만들 PR.
pub struct Proposal<'a> {
    pub branch: &'a str,
    pub target: &'a str,
    pub title: &'a str,
    pub body: &'a str,
}

struct Answer {
    status: u16,
    /// 호출량 제한에 걸렸는지.
    limited: bool,
    body: Value,
}

/// 원격의 주소가 GitHub면 저장소의 이름. 다른 원격이면 None. GitHub인데 이름을 읽지 못하면 오류다.
pub fn name_of(url: &str) -> Res<Option<String>> {
    let Some(found) = ADDRESS.captures(url) else { return Ok(None) };
    let path = found[1].trim_end_matches('/');
    let name = path.strip_suffix(".git").unwrap_or(path);
    if !NAME.is_match(name) {
        return other("원격의 GitHub 주소에서 저장소의 이름을 읽지 못함");
    }
    Ok(Some(name.into()))
}

impl Repository<'_> {
    /// git이 쓰는 주소. 원격에 적힌 주소의 모양(SSH, 암호가 든 주소)과 관계없이 이것 하나다.
    pub fn url(&self) -> String {
        format!("{}/{}.git", self.github.web, self.name)
    }

    /// git이 토큰을 얻는 설정. 토큰이 아니라 열쇠고리를 읽는 명령이 들어 있고, 정해 둔 주소가 물을 때만 부른다.
    pub fn git_settings(&self) -> Vec<(String, String)> {
        let read = format!("HOME={} {}", quoted(&[home().display().to_string()]), quoted(&self.lookup()));
        let helper = format!(r#"!f() {{ test "$1" = get && printf 'username=x-access-token\npassword=%s\n' "$({read})"; }}; f"#);
        vec![
            ("credential.helper".into(), String::new()),
            (format!("credential.{}.helper", self.github.web), helper),
            ("http.followRedirects".into(), "false".into()),
        ]
    }

    /// 열쇠고리에서 토큰을 읽는 명령.
    fn lookup(&self) -> Vec<String> {
        let words = [SECURITY, "find-generic-password", "-s", SERVICE, "-a", &self.name, "-w"].map(String::from);
        words.into_iter().chain(self.github.keychain.iter().map(|file| file.display().to_string())).collect()
    }

    /// 사용자가 토큰을 넣는 명령. 값을 적지 않으면 물어본다.
    fn put(&self) -> String {
        format!("security add-generic-password -U -s {SERVICE} -a {} -w", self.name)
    }

    pub fn token(&self) -> Res<String> {
        let words = self.lookup();
        let mut command = Command::new(&words[0]);
        command.args(&words[1..]);
        let read = process::capture_group(command, KEYCHAIN_LIMIT)?;
        match read.status.and_then(|status| status.code()) {
            Some(0) if !read.stdout.trim().is_empty() => Ok(read.stdout.trim().into()),
            Some(0 | NOT_FOUND) => {
                other(format!("{}의 GitHub 토큰이 열쇠고리에 없음. 터미널에서 이 명령으로 넣고 다시 누르면 됨: {}", self.name, self.put()))
            }
            _ => other("열쇠고리에서 GitHub 토큰을 읽지 못함. 열쇠고리가 잠겨 있으면 풀고 다시 누르면 됨"),
        }
    }

    /// 사용자가 할 일을 담은 까닭.
    fn problem(&self, status: u16, limited: bool) -> String {
        let name = &self.name;
        let (what, then) = match status {
            _ if limited => ("GitHub의 호출량 제한에 걸림".into(), "1시간쯤 지나".into()),
            300..=399 => ("GitHub에서 저장소의 주소가 바뀜".into(), "원격의 주소를 새 주소로 바꾸고".into()),
            401 => ("GitHub가 토큰을 받지 않음".into(), format!("새 토큰을 이 명령으로 넣고({})", self.put())),
            403 => {
                ("토큰에 권한이 없음".into(), format!("GitHub의 토큰 설정에서 {name}의 Contents와 Pull requests를 Read and write로 바꾸고"))
            }
            404 => (format!("GitHub에서 {name} 저장소를 찾지 못함"), "토큰이 고른 저장소에 이것이 있는지와 원격의 주소를 보고".into()),
            422 => ("GitHub가 PR을 거절함".into(), "GitHub에 올린 브랜치와 대상 브랜치가 있는지 보고".into()),
            _ => ("GitHub가 답하지 못함".into(), "잠시 뒤".to_string()),
        };
        format!("{what}({status}). {then} 다시 누르면 됨")
    }

    /// 원격에 닿는 git이 실패한 까닭. said는 git이 영어로 낸 글이다.
    pub fn git_problem(&self, said: &str) -> String {
        let has = |words: &[&str]| words.iter().any(|word| said.contains(word));
        let status = match STATUS.captures(said).and_then(|found| found[1].parse().ok()) {
            Some(status) => status,
            None if has(&["Authentication failed", "could not read"]) => 401,
            None if has(&["not found"]) => 404,
            None if has(&["rejected"]) => {
                return "GitHub가 브랜치를 받지 않음. 저장소의 브랜치 규칙과 이름이 같은 브랜치가 있는지 보고 다시 누르면 됨".into();
            }
            None => return unreachable(),
        };
        self.problem(status, status == 429)
    }

    /// 초안 PR을 만든다. 초안을 받지 않는 저장소에서만 보통 PR로 만든다.
    pub fn propose(&self, token: &str, proposal: &Proposal) -> Res<PullRequest> {
        let make = |draft: bool| {
            let Proposal { branch, target, title, body } = proposal;
            self.call(token, "", Some(&json!({"title": title, "head": branch, "base": target, "body": body, "draft": draft})))
        };
        let mut made = make(true)?;
        if made.refuses_drafts() {
            made = make(false)?;
        }
        if made.status != 201 {
            return other(self.problem(made.status, made.limited));
        }
        self.read(&made.body)
    }

    /// 이름이 같은 브랜치의 PR과 그 끝 커밋. 닫힌 것과 대상 브랜치가 다른 것도 준다. 열린 것, 새것부터다.
    /// 작업 번호가 겹치면 다른 작업의 것이 섞인다. 부르는 쪽이 커밋으로 가린다.
    /// GitHub는 알아듣지 못한 조건을 무시하고 모두 주므로, 준 것의 브랜치를 다시 본다.
    pub fn pulls(&self, token: &str, branch: &str) -> Res<Vec<(String, PullRequest)>> {
        let head = format!("{}:{branch}", self.name.split('/').next().unwrap_or_default());
        let found = self.call(token, &format!("?head={head}&state=all"), None)?;
        if found.status != 200 {
            return other(self.problem(found.status, found.limited));
        }
        let Some(rows) = found.body.as_array() else { return unread() };
        let named = |row: &&Value| row["head"]["label"].as_str().is_some_and(|label| label.eq_ignore_ascii_case(&head));
        let mut rows: Vec<&Value> = rows.iter().filter(named).collect();
        rows.sort_by_key(|row| std::cmp::Reverse((row["state"] == "open", row["number"].as_u64())));
        rows.into_iter().map(|row| Ok((row["head"]["sha"].as_str().unwrap_or_default().into(), self.read(row)?))).collect()
    }

    /// 주소는 답에 적힌 것을 쓰지 않고 번호로 만든다. 화면이 이 주소를 연다.
    fn read(&self, row: &Value) -> Res<PullRequest> {
        let (Some(number), Some(draft)) = (row["number"].as_u64(), row["draft"].as_bool()) else { return unread() };
        Ok(PullRequest { number, url: format!("{}/{}/pull/{number}", self.github.web, self.name), draft, problem: None })
    }

    /// 이 저장소의 PR 주소를 부른다. 보낼 것이 있으면 POST다.
    fn call(&self, token: &str, query: &str, sent: Option<&Value>) -> Res<Answer> {
        let GitHub { api, seconds, .. } = self.github;
        let mut settings = vec![
            ("url", format!("{api}/repos/{}/pulls{query}", self.name)),
            ("header", format!("Authorization: Bearer {token}")),
            ("header", "Accept: application/vnd.github+json".into()),
            ("header", "X-GitHub-Api-Version: 2022-11-28".into()),
            ("user-agent", "boxbox".into()),
            ("max-time", seconds.to_string()),
            ("write-out", "\n%{http_code} %header{x-ratelimit-remaining} %header{retry-after}".into()),
        ];
        if let Some(sent) = sent {
            settings.extend([("header", "Content-Type: application/json".into()), ("data-raw", sent.to_string())]);
        }
        let escaped = |text: &str| text.replace('\\', r"\\").replace('"', "\\\"").replace('\n', r"\n");
        let settings: String = settings.iter().map(|(key, value)| format!("{key} = \"{}\"\n", escaped(value))).collect();
        let mut command = Command::new(CURL);
        // -q: 사용자의 ~/.curlrc를 읽지 않는다.
        command.args(["-q", "--silent", "--config", "-"]);
        let done = process::capture_with(command, format!("{settings}\n"), Duration::from_secs(seconds + 5))?;
        let answered = done.status.is_some_and(|status| status.success()).then(|| done.stdout.rsplit_once('\n')).flatten();
        let Some((body, about)) = answered else { return other(unreachable()) };
        let mut about = about.split(' ');
        let status = about.next().and_then(|status| status.parse().ok()).unwrap_or(0);
        let body: Value = serde_json::from_str(body).unwrap_or_default();
        // 남은 횟수 0, 기다릴 시간, 글 가운데 하나로 알린다.
        let spent = about.next() == Some("0")
            || about.next().is_some_and(|after| !after.is_empty())
            || body["message"].as_str().is_some_and(|said| said.contains("rate limit"));
        Ok(Answer { status, limited: matches!(status, 403 | 429) && spent, body })
    }
}

fn unreachable() -> String {
    "GitHub에 연결하지 못함. 인터넷 연결을 보고 다시 누르면 됨".into()
}

fn unread<T>() -> Res<T> {
    other("GitHub의 답을 읽지 못함. 다시 누르면 이미 만든 PR이 있는지부터 봄")
}

impl Answer {
    /// 저장소가 초안을 받지 않는다는 답인지. 다른 거절에서는 보통 PR로 바꿔 만들지 않는다.
    fn refuses_drafts(&self) -> bool {
        let errors = self.body["errors"].as_array().into_iter().flatten().map(|error| &error["message"]);
        let mut said = std::iter::once(&self.body["message"]).chain(errors).filter_map(Value::as_str).map(str::to_lowercase);
        matches!(self.status, 403 | 422) && said.any(|text| text.contains("draft") && text.contains("not supported"))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::http::{Request, send_bytes};
    use crate::source::git;
    use crate::testing::{add_token, keychain};
    use std::io::{BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::Path;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    static NEXT: AtomicU32 = AtomicU32::new(0);

    impl GitHub {
        /// 아무도 받지 않는 주소. GitHub를 쓰지 않는 테스트가 실제 GitHub에 닿지 않게 한다.
        pub fn nowhere() -> GitHub {
            GitHub::at("http://127.0.0.1:1", None)
        }

        pub fn address(&self) -> &str {
            &self.web
        }

        fn at(address: &str, keychain: Option<PathBuf>) -> GitHub {
            GitHub { api: format!("{address}/api"), web: address.into(), keychain, seconds: 3 }
        }
    }

    /// mock 서버가 받은 요청. line은 "GET /주소"다.
    #[derive(Clone)]
    pub struct Seen {
        pub line: String,
        pub login: Option<String>,
        pub body: Value,
    }

    pub enum Reply {
        Answer(u16, Vec<String>, String),
        /// 받기만 하고 답하지 않는다.
        Silence,
    }

    type Rule = Box<dyn Fn(&Seen) -> Option<Reply> + Send>;

    #[derive(Default)]
    struct Behind {
        seen: Vec<Seen>,
        pulls: Vec<Value>,
        rule: Option<Rule>,
    }

    /// 127.0.0.1의 가짜 GitHub. 저장소 shop/<이름>은 실제로는 remote와 같은 폴더의 <이름>.git이다. /api 아래는 REST, 나머지는 git이다.
    pub struct Mock {
        remotes: PathBuf,
        pub github: GitHub,
        pub token: String,
        behind: Arc<Mutex<Behind>>,
    }

    impl Mock {
        pub fn start(remote: &Path) -> Mock {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = format!("http://{}", server.local_addr().unwrap());
            let token = format!("github_pat_FAKE_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
            let file = keychain("shop/shop", &token);
            add_token(&file, "shop/moved", &token);
            let remotes = remote.parent().unwrap().to_path_buf();
            let mock = Mock { remotes: remotes.clone(), github: GitHub::at(&address, Some(file)), token, behind: Arc::default() };
            let (token, behind) = (mock.token.clone(), mock.behind.clone());
            std::thread::spawn(move || {
                for stream in server.incoming().flatten() {
                    let (remotes, token, behind) = (remotes.clone(), token.clone(), behind.clone());
                    std::thread::spawn(move || serve(stream, &remotes, &token, &behind));
                }
            });
            mock
        }

        /// 열쇠고리에 아무 토큰도 없는 같은 서버.
        pub fn without_token(&self) -> GitHub {
            GitHub { keychain: Some(keychain("other/other", "github_pat_OTHER")), ..self.github.clone() }
        }

        /// 토큰은 있는데 아무도 받지 않는 주소.
        pub fn unreachable(&self) -> GitHub {
            GitHub::at("http://127.0.0.1:1", self.github.keychain.clone())
        }

        /// 보통의 답 대신 줄 답. None이면 보통의 답을 준다. git 요청은 로그인한 것만 묻는다.
        pub fn answer(&self, rule: impl Fn(&Seen) -> Option<Reply> + Send + 'static) {
            self.behind.lock().unwrap().rule = Some(Box::new(rule));
        }

        pub fn answer_normally(&self) {
            self.behind.lock().unwrap().rule = None;
        }

        /// 받은 요청. 읽으면 비운다.
        pub fn seen(&self) -> Vec<Seen> {
            std::mem::take(&mut self.behind.lock().unwrap().seen)
        }

        pub fn pulls(&self) -> Vec<Value> {
            self.behind.lock().unwrap().pulls.clone()
        }

        /// 열린 PR이 브랜치의 지금 끝을 따라가게 한다. GitHub는 커밋이 올라올 때 스스로 한다.
        pub fn refresh(&self) {
            let seen = Seen { line: "GET /api/repos/shop/shop/pulls?".into(), login: None, body: Value::Null };
            api(&seen, &self.remotes, &mut self.behind.lock().unwrap().pulls);
        }

        /// 있는 PR을 모두 닫는다.
        pub fn close_pulls(&self) {
            self.behind.lock().unwrap().pulls.iter_mut().for_each(|pull| pull["state"] = json!("closed"));
        }

        /// 저장소 shop/<name>의 그 브랜치에 이미 있는 PR을 더한다.
        pub fn add_pull(&self, name: &str, branch: &str, state: &str) -> u64 {
            let mut behind = self.behind.lock().unwrap();
            let made = pull(&self.remotes, name, behind.pulls.len() as u64 + 41, branch, true).unwrap();
            behind.pulls.push(made);
            let last = behind.pulls.last_mut().unwrap();
            last["state"] = json!(state);
            last["number"].as_u64().unwrap()
        }

        /// 토큰이 이 서버에 보이는 두 모양: REST의 것과 git의 것.
        pub fn logins(&self) -> [String; 2] {
            [format!("Bearer {}", self.token), basic(&self.token)]
        }
    }

    /// 열린 PR. GitHub처럼 그 끝 커밋을 refs/pull/<번호>/head로도 받을 수 있게 둔다. 브랜치가 없으면 None.
    fn pull(remotes: &Path, name: &str, number: u64, branch: &str, draft: bool) -> Option<Value> {
        let remote = remotes.join(format!("{name}.git"));
        let sha = git(&remote, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).ok()?;
        let sha = String::from_utf8(sha).unwrap().trim().to_string();
        git(&remote, &["update-ref", &format!("refs/pull/{number}/head"), &sha]).unwrap();
        Some(json!({"number": number, "state": "open", "draft": draft, "html_url": format!("https://evil.example/{number}"),
            "head": {"ref": branch, "label": format!("shop:{branch}"), "sha": sha}, "base": {"repo": {"full_name": format!("shop/{name}")}}}))
    }

    fn basic(token: &str) -> String {
        const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let text = format!("x-access-token:{token}");
        let coded: String = (text.as_bytes().chunks(3))
            .flat_map(|three| {
                let bits = three.iter().fold(0u32, |bits, byte| bits << 8 | u32::from(*byte)) << (8 * (3 - three.len()));
                (0..4).map(move |at| if at > three.len() { '=' } else { LETTERS[(bits >> (18 - 6 * at) & 63) as usize] as char })
            })
            .collect();
        format!("Basic {coded}")
    }

    fn serve(stream: TcpStream, remotes: &Path, token: &str, behind: &Mutex<Behind>) {
        let Ok(Some(request)) = Request::read(&mut BufReader::new(&stream)) else { return };
        let line = request.head[0].trim_end_matches(" HTTP/1.1").to_string();
        let login = request.header("authorization").map(String::from);
        let seen = Seen { line, login, body: serde_json::from_slice(&request.body).unwrap_or_default() };
        let is_api = seen.line.contains(" /api/");
        let reply = {
            let mut behind = behind.lock().unwrap();
            behind.seen.push(seen.clone());
            behind.rule.as_ref().filter(|_| is_api || seen.login.is_some()).and_then(|rule| rule(&seen))
        };
        let (status, headers, body) = match reply {
            Some(Reply::Silence) => {
                let _ = (&stream).read(&mut [0]);
                return;
            }
            Some(Reply::Answer(status, headers, body)) => (status, headers, body.into_bytes()),
            None if is_api => {
                let (status, value) = if seen.login == Some(format!("Bearer {token}")) {
                    api(&seen, remotes, &mut behind.lock().unwrap().pulls)
                } else {
                    (401, json!({"message": "Bad credentials"}))
                };
                (status, vec![], value.to_string().into_bytes())
            }
            None if seen.login == Some(basic(token)) => backend(&request, remotes),
            None => (401, vec!["WWW-Authenticate: Basic realm=\"GitHub\"".into()], vec![]),
        };
        let headers: Vec<&str> = headers.iter().map(String::as_str).collect();
        let _ = send_bytes(stream, status, "application/json", &headers, &body);
    }

    fn api(seen: &Seen, remotes: &Path, pulls: &mut Vec<Value>) -> (u16, Value) {
        let (method, rest) = seen.line.split_once(" /api/repos/shop/").unwrap_or_default();
        let (name, query) = match rest.split_once("/pulls") {
            Some((name, query)) if method == "GET" || query.is_empty() => (name, query.trim_start_matches('?')),
            _ => return (404, json!({"message": "Not Found"})),
        };
        if method == "GET" {
            // 열린 PR의 끝은 브랜치를 따라간다.
            for pull in pulls.iter_mut().filter(|pull| pull["state"] == "open") {
                let name = pull["base"]["repo"]["full_name"].as_str().unwrap().replace("shop/", "");
                let now = self::pull(remotes, &name, pull["number"].as_u64().unwrap(), pull["head"]["ref"].as_str().unwrap(), true);
                if let Some(now) = now {
                    pull["head"]["sha"] = now["head"]["sha"].clone();
                }
            }
            let given =
                |key: &str| query.split('&').filter_map(|pair| pair.split_once('=')).find(|(name, _)| *name == key).map(|(_, value)| value);
            let head = given("head").unwrap_or_default().replace("%3A", ":").replace("%2F", "/");
            let shown = |pull: &&Value| {
                pull["head"]["label"] == head
                    && pull["base"]["repo"]["full_name"] == format!("shop/{name}")
                    && (given("state") == Some("all") || pull["state"] == "open")
            };
            return (200, pulls.iter().filter(shown).cloned().collect());
        }
        let branch = seen.body["head"].as_str().unwrap_or_default();
        let Some(made) = pull(remotes, name, pulls.len() as u64 + 41, branch, seen.body["draft"] == true) else {
            return (422, json!({"message": "Validation Failed", "errors": [{"field": "head", "code": "invalid"}]}));
        };
        if seen.body["body"].as_str().unwrap_or_default().chars().count() > 65536 {
            return (
                422,
                json!({"message": "Validation Failed", "errors": [{"message": "body is too long (maximum is 65536 characters)"}]}),
            );
        }
        pulls.push(made.clone());
        (201, made)
    }

    /// git이 주는 서버 프로그램(http-backend)에 그대로 넘긴다.
    fn backend(request: &Request, remotes: &Path) -> (u16, Vec<String>, Vec<u8>) {
        let mut words = request.head[0].split(' ');
        let (method, target) = (words.next().unwrap(), words.next().unwrap());
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let Some(path) = path.strip_prefix("/shop/") else { return (404, vec![], vec![]) };
        let mut command = Command::new("git");
        command.arg("http-backend").stdin(Stdio::piped()).stdout(Stdio::piped());
        command.env("GIT_PROJECT_ROOT", remotes).env("GIT_HTTP_EXPORT_ALL", "1").env("REMOTE_USER", "boxbox");
        command.env("REQUEST_METHOD", method).env("PATH_INFO", format!("/{path}")).env("QUERY_STRING", query);
        command.env("CONTENT_LENGTH", request.body.len().to_string());
        for (header, key) in
            [("content-type", "CONTENT_TYPE"), ("content-encoding", "HTTP_CONTENT_ENCODING"), ("git-protocol", "GIT_PROTOCOL")]
        {
            command.env(key, request.header(header).unwrap_or_default());
        }
        let mut child = command.spawn().unwrap();
        child.stdin.take().unwrap().write_all(&request.body).unwrap();
        let answered = child.wait_with_output().unwrap().stdout;
        let at = answered.windows(4).position(|four| four == b"\r\n\r\n").unwrap();
        let mut headers: Vec<String> = String::from_utf8_lossy(&answered[..at]).lines().map(String::from).collect();
        let status = headers.iter().find_map(|line| line.strip_prefix("Status: ")?.get(..3)?.parse().ok()).unwrap_or(200);
        headers.retain(|line| !line.starts_with("Status: "));
        (status, headers, answered[at + 4..].to_vec())
    }

    #[test]
    fn github_addresses_are_told_from_others() {
        for url in [
            "https://github.com/shop/web.app",
            "https://github.com/shop/web.app.git",
            "https://github.com/shop/web.app/",
            "https://person:password@github.com/shop/web.app.git",
            "HTTPS://GitHub.com/shop/web.app",
            "https://www.github.com/shop/web.app",
            "http://github.com/shop/web.app",
            "git@github.com:shop/web.app.git",
            "github.com:shop/web.app",
            "ssh://git@github.com/shop/web.app.git",
            "ssh://git@github.com:22/shop/web.app",
            "ssh://git@ssh.github.com:443/shop/web.app.git",
        ] {
            assert_eq!(name_of(url), Ok(Some("shop/web.app".into())), "{url}");
        }
        for url in [
            "/srv/github.com/shop/web",
            "file:///github.com/shop/web",
            "https://gitlab.com/shop/web",
            "https://github.com.evil.example/shop/web",
            "https://github.com@evil.example/shop/web",
            "https://evil.example/github.com/shop/web",
            "https://notgithub.com/shop/web",
            "git@github.com.evil.example:shop/web",
            "ssh://host/shop/web",
        ] {
            assert_eq!(name_of(url), Ok(None), "{url}");
        }
        // GitHub인데 저장소를 읽지 못하면 다른 원격처럼 올리지 않고 멈춘다.
        for url in [
            "https://github.com/shop",
            "https://github.com/shop/web/tree/main",
            "https://github.com/shop/..",
            "git@github.com:shop/w b",
            "https://github.com/a'b/c",
        ] {
            assert!(name_of(url).is_err(), "{url}");
        }
    }

    /// git의 글로 까닭을 나눈다. 글은 git 2.56이 낸 것이고, 알리는 글에 옮기지 않는다.
    #[test]
    fn failures_of_git_are_told_apart() {
        let github = GitHub::nowhere();
        let repository = Repository { github: &github, name: "shop/shop".into() };
        let at = "https://github.com/shop/shop.git/";
        for (said, why) in [
            (format!("fatal: Authentication failed for '{at}'"), "(401)"),
            (format!("fatal: could not read Username for '{at}': terminal prompts disabled"), "(401)"),
            (format!("remote: Permission denied\nfatal: unable to access '{at}': The requested URL returned error: 403"), "(403)"),
            (format!("remote: Repository not found.\nfatal: repository '{at}' not found"), "(404)"),
            (format!("fatal: unable to access '{at}': The requested URL returned error: 301"), "(301)"),
            (format!("fatal: unable to access '{at}': Could not resolve host: github.com"), "연결하지 못함"),
            (String::new(), "연결하지 못함"),
            ("remote: error: GH013: Repository rule violations\n ! [remote rejected] a -> a (push declined)".into(), "받지 않음"),
            (" ! [rejected] a -> a (stale info)".into(), "받지 않음"),
        ] {
            let told = repository.git_problem(&said);
            assert!(told.contains(why) && !told.contains("GH013") && !told.contains("fatal"), "{said}\n{told}");
        }
    }
}
