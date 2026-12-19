//! AI가 고친 코드의 테스트가 쓰는 Docker 중계. 허용한 요청만 Docker에 넘긴다.
//!
//! - 만들 수 있는 컨테이너: 프로젝트 설정(docker_images)의 이미지만. 맥의 폴더 연결, 특권, 호스트 네트워크는 거절한다.
//! - 다룰 수 있는 컨테이너: 이 중계로 만든 것만. 다른 세션의 컨테이너는 보이지 않는다.
//! - 이미지 만들기 요청은 실행하지 않고, 이미 있는 이미지를 만든 것처럼 답한다.
//! - 끝나면 만든 컨테이너를 모두 지운다. 강제로 끝난 앞 실행이 남긴 것은 시작할 때 지운다(containers).
//! - 컨테이너는 맥의 127.0.0.1에 닿는다. 작업 화면에도 닿아, 컨테이너를 쓸 수 있는 동안에는 올리기를 받지 않는다(quiet).
use crate::containers;
use crate::fault::{Res, other};
use crate::http::{Request, reply};
use crate::machine::{self, Last};
use crate::project::home;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// 값이 있어도 되는 HostConfig 항목. 여기에 없는 항목에 값이 있으면 거절한다.
const HOST_OPTIONS: [&str; 7] = ["PortBindings", "PublishAllPorts", "ShmSize", "Memory", "MemorySwap", "AutoRemove", "CapDrop"];
const CREATE: &str = "/containers/create";

fn pattern(text: &str) -> Regex {
    Regex::new(&format!("^(?:{text})$")).unwrap()
}

static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/v[\d.]+/").unwrap());
static READS: LazyLock<Regex> = LazyLock::new(|| pattern(r"/(_ping|version|info|images/json|images/[^?]+/json)"));
static OWN: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"/containers/([^/?]+)(/(start|stop|kill|wait|json|logs|exec|archive))?|/exec/([^/?]+)/(start|json)"));

/// Docker에 넘기지 않고 이 중계가 답하는 요청. 컨테이너 목록은 비어 있다고 답해 다른 세션의 컨테이너를 보이지 않는다.
fn faked(method: &str, target: &str) -> Option<Value> {
    match (method, target) {
        ("POST", "/build") => Some(json!({"stream": "Successfully built 000000000000\n"})),
        ("GET", "/containers/json") => Some(json!([])),
        ("POST", "/networks/prune") => Some(json!({"NetworksDeleted": []})),
        ("POST", "/volumes/prune") => Some(json!({"VolumesDeleted": []})),
        _ => None,
    }
}

/// 버전과 조건을 뺀 경로. %로 적은 글자를 푼다.
fn route(path: &str) -> String {
    let raw = path.split('?').next().unwrap_or_default().as_bytes();
    let (mut bytes, mut at) = (Vec::new(), 0);
    while at < raw.len() {
        let code = raw.get(at + 1..at + 3).and_then(|hex| std::str::from_utf8(hex).ok()).and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match code {
            Some(code) if raw[at] == b'%' => {
                bytes.push(code);
                at += 3;
            }
            _ => {
                bytes.push(raw[at]);
                at += 1;
            }
        }
    }
    VERSION.replace(&String::from_utf8_lossy(&bytes), "/").into_owned()
}

fn has_value(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(value) => value.as_f64() != Some(0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
    }
}

/// 거절하는 까닭. 넘겨도 되면 None.
fn refusal(method: &str, path: &str, body: &[u8], owned: &HashSet<String>, images: &[String]) -> Option<String> {
    let target = route(path);
    if target.contains("..") {
        return Some("경로".into());
    }
    if (matches!(method, "GET" | "HEAD") && READS.is_match(&target)) || faked(method, &target).is_some() {
        return None;
    }
    if method == "POST" && target == CREATE {
        let Ok(request) = serde_json::from_slice::<Value>(body) else { return Some("읽을 수 없는 요청".into()) };
        let image = request["Image"].as_str().unwrap_or_default();
        if !images.iter().any(|allowed| allowed == image) {
            return Some(format!("허용하지 않은 이미지: {image}"));
        }
        let plain_network = |key: &str, value: &Value| key == "NetworkMode" && matches!(value.as_str(), Some("default" | "bridge"));
        let mut extra: Vec<&str> = request["HostConfig"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, value)| has_value(value) && !HOST_OPTIONS.contains(&key.as_str()) && !plain_network(key, value))
            .map(|(key, _)| key.as_str())
            .collect();
        if has_value(&request["Volumes"]) {
            extra.push("Volumes");
        }
        return (!extra.is_empty()).then(|| format!("허용하지 않은 설정: {extra:?}"));
    }
    let own = OWN.captures(&target).and_then(|found| found.get(1).or(found.get(4)));
    if own.is_some_and(|id| owned.contains(id.as_str())) {
        return None;
    }
    Some(format!("허용하지 않은 요청: {method} {target}"))
}

/// 만들 컨테이너에 이 프로그램의 번호를 붙인다. 스스로 사라지는 설정은 뺀다. 강제로 끝났을 때 남긴 것이 있었는지 알 수 있어야 한다(quiet).
fn labeled(body: &[u8]) -> Res<Vec<u8>> {
    let mut request: Value = serde_json::from_slice(body)?;
    if let Some(host) = request.get_mut("HostConfig").and_then(Value::as_object_mut) {
        host.shift_remove("AutoRemove");
    }
    if !request["Labels"].is_object() {
        request["Labels"] = json!({});
    }
    request["Labels"][containers::LABEL] = json!(std::process::id().to_string());
    Ok(serde_json::to_vec(&request)?)
}

#[derive(Default)]
struct Shared {
    images: Vec<String>,
    owned: Mutex<HashSet<String>>,
    created: Mutex<Vec<String>>,
    refused: Mutex<Vec<String>>,
    closed: AtomicBool,
}

pub struct Gate {
    address: SocketAddr,
    shared: Arc<Shared>,
}

impl Gate {
    pub fn open(images: &[String]) -> Res<Gate> {
        containers::remove_leftovers()?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let gate = Gate { address: server.local_addr()?, shared: Arc::new(Shared { images: images.to_vec(), ..Default::default() }) };
        let shared = gate.shared.clone();
        std::thread::spawn(move || {
            for stream in server.incoming().flatten() {
                if shared.closed.load(Ordering::SeqCst) {
                    break;
                }
                let shared = shared.clone();
                std::thread::spawn(move || serve(stream, &shared));
            }
        });
        Ok(gate)
    }

    pub fn address(&self) -> String {
        format!("tcp://{}", self.address)
    }

    pub fn refused(&self) -> Vec<String> {
        self.shared.refused.lock().unwrap().clone()
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address); // 기다리는 accept를 깨워 끝낸다.
        let _ = containers::remove(&self.shared.created.lock().unwrap());
    }
}

/// 고친 코드가 컨테이너를 쓸 수 있는 때면 오류다. 그 컨테이너가 작업 화면에 사람 대신 요청을 보낼 수 있다.
/// 이 중계로 쓰는 테스트와, DB 컨테이너에 접속하는 앱 실행 확인이 모두 맥 전체의 잠금(lock) 안에서 돈다.
/// 강제로 끝난 실행의 컨테이너는 남아 있다. clear로 지우고, 지운 것이 있으면 이번 요청은 그것이 보낸 것일 수 있어 받지 않는다.
pub fn quiet(lock: &Path, clear: impl FnOnce() -> Res<usize>) -> Res<()> {
    match machine::last(lock)? {
        Last::Running(what) => {
            other(format!("지금 도는 실행({what})이 끝나면 올릴 수 있음. 도는 동안에는 고친 코드가 컨테이너를 거쳐 사람 대신 누를 수 있음"))
        }
        Last::Cut if clear()? > 0 => other("도중에 끊긴 실행이 남긴 컨테이너를 지움. 다시 누르면 됨"),
        Last::Cut | Last::Done => Ok(()),
    }
}

fn serve(stream: TcpStream, shared: &Shared) {
    // 연결이 끊긴 것은 부르는 쪽의 테스트가 알게 된다.
    let _ = relay(stream, shared);
}

fn relay(stream: TcpStream, shared: &Shared) -> Res<()> {
    let mut client = BufReader::new(stream.try_clone()?);
    let Some(mut request) = Request::read(&mut client)? else { return Ok(()) };
    let mut words = request.head[0].split(' ');
    let (method, path) = (words.next().unwrap_or_default().to_string(), words.next().unwrap_or_default().to_string());
    let target = route(&path);
    // 닫히기 전에 열어 둔 연결로 닫힌 뒤에 보낸 것.
    if shared.closed.load(Ordering::SeqCst) {
        return reply(stream, 403, &json!({"message": "docker_gate: 테스트가 끝남"}));
    }
    let reason = refusal(&method, &path, &request.body, &shared.owned.lock().unwrap(), &shared.images);
    if let Some(reason) = reason {
        let answer = json!({"message": format!("docker_gate: {reason}")});
        shared.refused.lock().unwrap().push(reason);
        return reply(stream, 403, &answer);
    }
    if let Some(answer) = faked(&method, &target) {
        return reply(stream, 200, &answer);
    }
    let creating = target == CREATE;
    if creating {
        request.body = labeled(&request.body)?;
    }
    let upgrade = request.header("upgrade").is_some();
    let replaced = ["connection", "content-length", "transfer-encoding"];
    let mut head: Vec<String> = request
        .head
        .iter()
        .enumerate()
        .filter(|(number, line)| {
            *number == 0 || !replaced.iter().any(|name| line.split(':').next().unwrap_or_default().eq_ignore_ascii_case(name))
        })
        .map(|(_, line)| line.clone())
        .collect();
    head.push(format!("Content-Length: {}", request.body.len()));
    head.push(format!("Connection: {}", if upgrade { "Upgrade" } else { "close" }));

    let mut docker = UnixStream::connect(home().join(".docker/run/docker.sock"))?;
    docker.write_all(format!("{}\r\n\r\n", head.join("\r\n")).as_bytes())?;
    docker.write_all(&request.body)?;
    let mut stream = stream;
    if creating || target.ends_with("/exec") {
        let mut answer = Vec::new();
        docker.read_to_end(&mut answer)?;
        static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""Id"\s*:\s*"([0-9a-f]+)""#).unwrap());
        if let Some(found) = ID.captures(&String::from_utf8_lossy(&answer)) {
            shared.owned.lock().unwrap().insert(found[1].to_string());
            if creating {
                let mut created = shared.created.lock().unwrap();
                created.push(found[1].to_string());
                // 만드는 사이에 중계가 닫혔으면 닫는 쪽이 지우지 못했다.
                if shared.closed.load(Ordering::SeqCst) {
                    containers::remove(&created)?;
                }
            }
        }
        stream.write_all(&answer)?;
        return Ok(());
    }
    if upgrade {
        let mut forward = docker.try_clone()?;
        std::thread::spawn(move || {
            pipe(&mut client, &mut forward);
            let _ = forward.shutdown(Shutdown::Write);
        });
    }
    pipe(&mut docker, &mut stream);
    let _ = stream.shutdown(Shutdown::Write);
    Ok(())
}

fn pipe(from: &mut impl Read, to: &mut impl Write) {
    let mut buffer = [0; 65536];
    while let Ok(size) = from.read(&mut buffer) {
        if size == 0 || to.write_all(&buffer[..size]).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::folder;

    const IMAGE: &str = "postgres:17";

    fn refused(method: &str, path: &str, body: Value) -> bool {
        refusal(method, path, body.to_string().as_bytes(), &HashSet::from(["c1".to_string()]), &[IMAGE.to_string()]).is_some()
    }

    fn create(image: &str, host: Value) -> bool {
        refused("POST", "/v1.44/containers/create", json!({"Image": image, "HostConfig": host}))
    }

    #[test]
    fn plain_container_with_ports_is_allowed() {
        assert!(!create(
            IMAGE,
            json!({"PortBindings": {"5432/tcp": [{"HostPort": ""}]}, "Binds": [], "Privileged": false, "NetworkMode": "default"})
        ));
    }

    #[test]
    fn host_access_is_refused() {
        for host in [
            json!({"Binds": ["/Us:/host"]}),
            json!({"Mounts": [{"Type": "bind"}]}),
            json!({"Privileged": true}),
            json!({"NetworkMode": "host"}),
            json!({"PidMode": "host"}),
            json!({"CapAdd": ["SYS_ADMIN"]}),
            json!({"VolumesFrom": ["x"]}),
            json!({"Devices": [{}]}),
            json!({"SomethingNew": 1}),
        ] {
            assert!(create(IMAGE, host.clone()), "{host}");
        }
        assert!(refused("POST", CREATE, json!({"Image": IMAGE, "Volumes": {"/x": {}}})));
    }

    #[test]
    fn other_images_are_refused() {
        assert!(create("alpine:latest", json!({})));
    }

    #[test]
    fn only_own_containers_are_reachable() {
        for (method, path) in [
            ("POST", "/containers/c1/start"),
            ("GET", "/v1.44/containers/c1/json"),
            ("DELETE", "/containers/c1?force=true"),
            ("POST", "/containers/c1/exec"),
            ("POST", "/exec/c1/start"),
        ] {
            assert!(!refused(method, path, json!({})), "{path}");
            assert!(refused(method, &path.replace("c1", "other-db"), json!({})), "{path}");
        }
    }

    #[test]
    fn everything_else_is_refused() {
        for (method, path) in [
            ("POST", "/images/create?fromImage=alpine"),
            ("DELETE", "/images/postgres:17"),
            ("POST", "/volumes/create"),
            ("POST", "/commit"),
            ("POST", "/containers/c1/../../volumes/create"),
            ("POST", "/containers/c1/%2e%2e/x"),
            ("GET", "/swarm"),
        ] {
            assert!(refused(method, path, json!({})), "{path}");
        }
    }

    #[test]
    fn reading_engine_and_images_is_allowed() {
        for path in ["/_ping", "/version", "/v1.44/info", "/images/json", "/images/postgres:17/json", "/images/postgres%3A17/json"] {
            assert!(!refused("GET", path, json!({})), "{path}");
        }
    }

    #[test]
    fn containers_of_others_are_hidden_and_images_are_not_built() {
        assert_eq!(faked("GET", "/containers/json"), Some(json!([])));
        assert!(faked("POST", "/build").is_some());
    }

    /// 중계가 닫히기 전에 열어 둔 연결로 닫힌 뒤에 보낸 요청. Docker에 넘기지 않는다.
    #[test]
    fn request_after_closing_is_refused() {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let stream = server.accept().unwrap().0;
        let shared = Shared { owned: Mutex::new(HashSet::from(["c1".to_string()])), ..Default::default() };
        let mut answer = String::new();
        std::thread::scope(|scope| {
            scope.spawn(|| relay(stream, &shared));
            client.write_all(b"POST /containers/c1/start HTTP/1.1\r\n").unwrap();
            shared.closed.store(true, Ordering::SeqCst);
            client.write_all(b"\r\n").unwrap();
            client.read_to_string(&mut answer).unwrap();
        });
        assert!(answer.starts_with("HTTP/1.1 403") && answer.contains("끝남"), "{answer}");
    }

    /// 끊긴 실행이 컨테이너를 남겼는지 알려면, 끝난 컨테이너가 스스로 사라지지 않아야 한다.
    #[test]
    fn created_container_does_not_vanish_by_itself() {
        let made: Value = serde_json::from_slice(&labeled(br#"{"HostConfig": {"AutoRemove": true, "ShmSize": 1}}"#).unwrap()).unwrap();
        assert_eq!(made["HostConfig"], json!({"ShmSize": 1}));
    }

    /// 도는 실행이 있으면 안 되고, 끝났으면 되고, 강제로 끝났으면 남은 컨테이너를 지운 다음부터 된다.
    #[test]
    fn quiet_only_after_the_work_and_its_containers_are_gone() {
        let lock = folder("gate-test").join("machine.lock");
        let untouched = || -> Res<usize> { panic!("Docker를 부르지 않는다") };
        assert_eq!(quiet(&lock, untouched), Ok(()));
        std::fs::write(&lock, "shop test pid=1\n").unwrap();
        let held = std::fs::File::open(&lock).unwrap();
        held.lock().unwrap();
        assert!(quiet(&lock, untouched).unwrap_err().to_string().contains("shop test"));
        held.unlock().unwrap();
        assert!(quiet(&lock, || Ok(2)).unwrap_err().to_string().contains("다시 누르면"));
        assert_eq!(quiet(&lock, || Ok(0)), Ok(()));
        std::fs::write(&lock, "").unwrap();
        assert_eq!(quiet(&lock, untouched), Ok(()));
    }

    #[test]
    fn created_container_carries_this_run() {
        let mine = json!(std::process::id().to_string());
        let made: Value = serde_json::from_slice(&labeled(br#"{"Image": "x", "Labels": {"a": "b", "boxbox.pid": "1"}}"#).unwrap()).unwrap();
        assert_eq!(made, json!({"Image": "x", "Labels": {"a": "b", "boxbox.pid": mine}}));
        let made: Value = serde_json::from_slice(&labeled(br#"{"Labels": null}"#).unwrap()).unwrap();
        assert_eq!(made["Labels"], json!({"boxbox.pid": mine}));
    }
}
