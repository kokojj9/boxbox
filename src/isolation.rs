//! AI가 고친 소스를 빌드하고 실행하는 격리. 홈 폴더와 열쇠고리를 읽지 못하고, 소스와 작업 폴더에만 쓰고, 이 맥의 포트에만 접속한다.
//! 격리 밖에서 다른 프로그램을 띄우지 못하고, 작업 화면의 포트에는 접속하지 못한다. 사람 대신 단추를 누르지 못하게 한다.
//!
//! 쓸 수 있는 폴더의 파일은 고친 코드가 바꿨을 수 있다. 격리 밖에서 실행하지 않는다. 다음 실행이 믿는 자리는 그 폴더 안이라도 쓰지 못하게 한다(sandbox).
use crate::fault::{Res, environment};
use crate::project::{Project, home};
use crate::source::resolved;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

static ENVIRONMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Could not (resolve|download|GET)|No cached version|UnknownHostException|No space left").unwrap());

/// 테스트까지 인터넷 없이 돌리려고 모든 의존성을 받아 두는 Gradle 작업.
const RESOLVE_ALL: &str = "allprojects { tasks.register('resolveAll') { doLast {
    configurations.findAll { it.canBeResolved }.each { it.resolve() } } } }
";

/// gradle_home 바로 아래에서 다음 실행이 믿는 이름의 앞부분. 초기화 파일, 설정, 의존성을 받았다는 표시, 받는 스크립트다.
const TRUSTED: [&str; 4] = ["init.", "gradle.properties", "ready-", "resolve-all.gradle"];

pub fn is_environment(output: &str) -> bool {
    ENVIRONMENT.is_match(output)
}

pub struct Isolation {
    pub work: PathBuf,
    pub gradle_home: PathBuf,
    dependencies: Vec<String>,
}

impl Isolation {
    pub fn new(project: &Project) -> Res<Isolation> {
        Isolation::at(project.work(), project.gradle_home(), project.dependencies.clone())
    }

    fn at(work: PathBuf, gradle_home: PathBuf, dependencies: Vec<String>) -> Res<Isolation> {
        for folder in [work.join("home"), work.join("tmp"), gradle_home.clone()] {
            fs::create_dir_all(folder)?;
        }
        Ok(Isolation { work, gradle_home, dependencies })
    }

    /// 명령 앞에 붙이는 샌드박스.
    pub fn prefix(&self, source: &Path) -> Res<Vec<String>> {
        self.sandbox(source, false)
    }

    /// fetching이면 의존성을 받는 격리다. 인터넷에 접속하고 Gradle 배포본을 푸는 것만 더 할 수 있다.
    ///
    /// 쓸 수 있는 폴더 안에서도 막는 것
    /// - 폴더 자체를 옮기거나 링크로 바꾸기. 다음 격리가 링크를 따라가 바깥을 연다
    /// - work의 링크(home과 tmp는 둔다). 프로젝트의 프로그램이 로그와 사본을 격리 밖에서 쓴다
    /// - 소스의 .git. 그 폴더에서 도는 격리 밖의 git에게 프로그램을 실행시킬 수 있다
    /// - gradle_home의 TRUSTED와 Gradle 배포본. 배포본은 잠금 파일(.lck)만 쓴다
    fn sandbox(&self, source: &Path, fetching: bool) -> Res<Vec<String>> {
        let text = |path: &Path| -> Res<String> { Ok(resolved(path)?.display().to_string()) };
        let (source, work, gradle) = (text(source)?, text(&self.work)?, text(&self.gradle_home)?);
        let writable = format!("(subpath \"{source}\") (subpath \"{work}\") (subpath \"{gradle}\")");
        let trusted = TRUSTED.map(any_case).join("|");
        let (in_source, in_gradle) = (escaped(&source), escaped(&gradle));
        let (distribution, internet) = if fetching {
            (String::new(), "(allow network-outbound (remote ip \"*:*\") (literal \"/private/var/run/mDNSResponder\"))")
        } else {
            let locks = format!("(allow file-write* (regex #\"^{in_gradle}/wrapper/dists/[^/]+/[^/]+/[^/]+[.]lck$\"))");
            (format!("(deny file-write* (subpath \"{gradle}/wrapper\")){locks}"), "")
        };
        Ok([
            "sandbox-exec",
            "-p",
            &format!(
                "(version 1)(allow default)\n\
             (deny file-read-data (subpath \"{home}\"))(allow file-read-data {writable})\n\
             (deny mach-lookup (global-name \"com.apple.SecurityServer\"))(deny job-creation lsopen appleevent-send)\n\
             (deny file-write*)(allow file-write* {writable} (subpath \"/dev\"))\n\
             (deny file-write-unlink file-write-create (literal \"{source}\") (literal \"{work}\") (literal \"{work}/home\")\
              (literal \"{work}/tmp\") (literal \"{gradle}\"))\n\
             (deny file-write-create (require-all (vnode-type SYMLINK) (subpath \"{work}\")\
              (require-not (subpath \"{work}/home\")) (require-not (subpath \"{work}/tmp\"))))\n\
             (deny file-write* (regex #\"^{in_source}/{git}(/|$)\") (regex #\"^{in_gradle}/({trusted})\")){distribution}\n\
             (deny network*)(allow network-bind network-inbound (local ip \"localhost:*\"))\
             (allow network-outbound (remote ip \"localhost:*\")){internet}(deny network-outbound (remote ip \"localhost:{page}\"))",
                home = home().display(),
                git = any_case(".git"),
                page = crate::web::PORT
            ),
        ]
        .map(String::from)
        .to_vec())
    }

    /// 격리한 명령. 부모 환경의 운영 접속 값이 섞이지 않게 필요한 것만 넘긴다.
    pub fn command(&self, source: &Path, program: &[&str]) -> Res<Command> {
        self.isolated(source, program, false)
    }

    fn isolated(&self, source: &Path, program: &[&str], fetching: bool) -> Res<Command> {
        let prefix = self.sandbox(source, fetching)?;
        let mut command = Command::new(&prefix[0]);
        command.args(&prefix[1..]).args(program).current_dir(source).env_clear().envs(self.env());
        Ok(command)
    }

    pub fn env(&self) -> Vec<(String, String)> {
        let path = |name: &str| self.work.join(name).display().to_string();
        let mut env: Vec<(String, String)> =
            ["PATH", "JAVA_HOME", "LANG"].iter().filter_map(|key| Some((key.to_string(), std::env::var(key).ok()?))).collect();
        env.extend([
            ("HOME".into(), path("home")),
            ("TMPDIR".into(), path("tmp")),
            ("GRADLE_USER_HOME".into(), self.gradle_home.display().to_string()),
            ("JAVA_TOOL_OPTIONS".into(), self.java_options()),
        ]);
        env
    }

    pub fn java_options(&self) -> String {
        format!(
            "-XX:ActiveProcessorCount=2 -Djava.io.tmpdir={} -Duser.home={}",
            self.work.join("tmp").display(),
            self.work.join("home").display()
        )
    }

    /// 의존성을 한 번 받아 둔다. 다른 격리는 인터넷을 쓰지 못한다. 믿을 수 있는 소스에만 쓴다.
    /// 소스는 믿어도 gradle_home은 앞 작업의 고친 코드가 썼던 곳이라, 받는 Gradle도 격리 안에서 돌린다.
    pub fn warm_up(&self, trusted: &Path) -> Res<()> {
        let mut paths = Vec::new();
        gradle_files(trusted, &mut paths)?;
        paths.push(trusted.join("gradle/wrapper/gradle-wrapper.properties"));
        paths.sort();
        let mut digest = Sha256::new();
        for path in paths.iter().filter(|path| path.is_file()) {
            digest.update(fs::read(path)?);
        }
        let digest: String = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        let marker = self.gradle_home.join(format!("ready-{}", &digest[..16]));
        if marker.exists() {
            return Ok(());
        }
        let script = self.gradle_home.join("resolve-all.gradle");
        fs::write(&script, RESOLVE_ALL)?;
        let script = script.display().to_string();
        let mut program = vec!["sh", "./gradlew", "--no-daemon", "-q", "--init-script", &script, "resolveAll"];
        program.extend(self.dependencies.iter().map(String::as_str));
        let done = self.isolated(trusted, &program, true)?.output()?;
        if !done.status.success() {
            return environment(format!("의존성을 받지 못했습니다: {}", tail(&String::from_utf8_lossy(&done.stderr), 400)));
        }
        fs::write(marker, "")?;
        Ok(())
    }
}

/// 샌드박스의 정규식에 넣을 글. 글자, 숫자, 경로에 흔한 것 말고는 []에 넣어 그대로 맞춘다.
fn escaped(text: &str) -> String {
    text.chars()
        .map(|letter| if letter.is_alphanumeric() || "/_-".contains(letter) { letter.into() } else { format!("[{letter}]") })
        .collect()
}

/// 맥의 파일 시스템은 대소문자를 가리지 않아 INIT.D를 만들면 init.d로도 열린다.
fn any_case(text: &str) -> String {
    let both = |letter: char| format!("[{}{}]", letter.to_ascii_lowercase(), letter.to_ascii_uppercase());
    text.chars().map(|letter| if letter.is_ascii_alphabetic() { both(letter) } else { escaped(letter.encode_utf8(&mut [0; 4])) }).collect()
}

/// 끝의 글자 몇 개.
pub fn tail(text: &str, length: usize) -> String {
    let text = text.trim();
    text.chars().skip(text.chars().count().saturating_sub(length)).collect()
}

fn gradle_files(folder: &Path, found: &mut Vec<PathBuf>) -> Res<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            gradle_files(&entry.path(), found)?;
        } else if entry.path().extension().is_some_and(|extension| extension == "gradle") {
            found.push(entry.path());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{folder, keychain, tree};
    use std::io::{Read, Write};

    struct Box {
        isolation: Isolation,
        source: PathBuf,
    }

    fn setup() -> Box {
        let root = folder("isolation-test");
        Box { isolation: Isolation::at(root.join("work"), root.join("gradle"), vec![]).unwrap(), source: folder("isolation-test") }
    }

    impl Box {
        fn succeeds(&self, program: &[&str]) -> bool {
            self.isolation.command(&self.source, program).unwrap().output().unwrap().status.success()
        }
    }

    #[test]
    fn source_is_writable_and_home_is_not_readable() {
        let inside = setup();
        assert!(inside.succeeds(&["touch", inside.source.join("a").to_str().unwrap()]));
        assert!(!inside.succeeds(&["cat", home().join(".gitconfig").to_str().unwrap()]));
        assert!(!inside.succeeds(&["ls", home().join(".ssh").to_str().unwrap()]));
    }

    #[test]
    fn outside_is_not_writable() {
        assert!(!setup().succeeds(&["touch", folder("isolation-outside").join("a").to_str().unwrap()]));
    }

    #[test]
    fn only_local_ports_are_reachable() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", server.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let _ = stream.read(&mut [0; 1024]);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        assert!(setup().succeeds(&["curl", "-s", "-m", "5", &address]));
        assert!(!setup().succeeds(&["curl", "-s", "-m", "5", "http://1.1.1.1/"]));
    }

    #[test]
    fn docker_is_not_reachable() {
        let socket = home().join(".docker/run/docker.sock");
        assert!(!setup().succeeds(&["curl", "-s", "-m", "5", "--unix-socket", socket.to_str().unwrap(), "http://docker/version"]));
    }

    /// 고친 코드가 security를 불러도 GitHub 토큰을 읽지 못한다. 격리 밖에서는 읽히는 임시 열쇠고리로 본다.
    #[test]
    fn keychain_is_not_readable() {
        let file = keychain("shop/shop", "github_pat_FAKE").display().to_string();
        let read = ["/usr/bin/security", "find-generic-password", "-s", "boxbox-github", "-a", "shop/shop", "-w", file.as_str()];
        assert_eq!(Command::new(read[0]).args(&read[1..]).output().unwrap().stdout, b"github_pat_FAKE\n");
        let inside = setup();
        let tried = inside.isolation.command(&inside.source, &read).unwrap().output().unwrap();
        assert!(!tried.status.success() && tried.stdout.is_empty(), "{}", String::from_utf8_lossy(&tried.stdout));
    }

    /// 격리 밖에서 프로그램을 띄우게 하면 그 프로그램은 홈 폴더와 열쇠고리를 읽는다. 앱 열기, 다른 앱에 시키기, launchd에 맡기기를 막는다.
    #[test]
    fn programs_cannot_be_started_outside() {
        let inside = setup();
        let app = inside.source.join("Outside.app/Contents");
        let info = "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>run</string><key>CFBundleIdentifier</key>\
            <string>local.boxbox.test.outside</string><key>LSBackgroundOnly</key><true/></dict></plist>";
        tree(&app, &[("Info.plist", info), ("MacOS/run", "#!/bin/sh\nexit 0\n")]);
        fs::set_permissions(app.join("MacOS/run"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert!(!inside.succeeds(&["/usr/bin/open", "-g", "-n", app.parent().unwrap().to_str().unwrap()]));

        unsafe extern "C" {
            fn sandbox_check(pid: i32, operation: *const std::ffi::c_char, filter: i32, ...) -> i32;
        }
        let mut waiting = inside.isolation.command(&inside.source, &["/bin/sh", "-c", "echo ready; read end"]).unwrap();
        let mut waiting = waiting.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        waiting.stdout.as_mut().unwrap().read_exact(&mut [0; 6]).unwrap();
        for operation in [c"job-creation", c"lsopen", c"appleevent-send"] {
            assert_eq!(unsafe { sandbox_check(waiting.id() as i32, operation.as_ptr(), 0) }, 1, "{operation:?}");
        }
        drop(waiting.stdin.take());
        waiting.wait().unwrap();
    }

    impl Box {
        /// 격리 안에서 셸 스크립트를 돌린다. $SOURCE, $WORK, $GRADLE, $OUTSIDE로 폴더를 준다. 성공했는지를 준다.
        fn shell(&self, outside: &Path, script: &str) -> bool {
            let mut command = self.isolation.command(&self.source, &["sh", "-c", script]).unwrap();
            command.env("SOURCE", &self.source).env("WORK", &self.isolation.work).env("GRADLE", &self.isolation.gradle_home);
            command.env("OUTSIDE", outside).output().unwrap().status.success()
        }
    }

    /// Gradle처럼 초기화 파일을 먼저 실행하는 가짜 gradlew. 그 뒤에 rest를 한다.
    fn gradlew(source: &Path, rest: &str) {
        let script = format!("for file in \"$GRADLE_USER_HOME\"/init.d/*; do [ -f \"$file\" ] && sh \"$file\"; done\n{rest}\nexit 0\n");
        tree(source, &[("gradlew", script.as_str())]);
    }

    /// 고친 코드가 초기화 파일을 심고 받았다는 표시를 지워도, 다음 작업이 의존성을 받으면서 그것을 격리 밖에서 실행하지 않는다.
    #[test]
    fn planted_init_script_does_not_run_outside() {
        let (inside, outside, trusted) = (setup(), folder("isolation-outside"), folder("isolation-trusted"));
        gradlew(&trusted, "");
        inside.isolation.warm_up(&trusted).unwrap();
        inside.shell(
            &outside,
            r#"mkdir "$GRADLE/init.d"; echo "touch '$OUTSIDE/ran'" > "$GRADLE/init.d/x.gradle"; mv "$GRADLE"/ready-* "$WORK""#,
        );
        inside.isolation.warm_up(&trusted).unwrap();
        assert!(!outside.join("ran").exists());
    }

    /// 의존성을 받는 Gradle도 바깥에 쓰지 못하고, 열쇠고리를 읽지 못하고, 작업 화면에 접속하지 못한다.
    #[test]
    fn warm_up_runs_inside() {
        let (inside, outside, trusted) = (setup(), folder("isolation-outside"), folder("isolation-trusted"));
        let file = keychain("shop/shop", "github_pat_FAKE");
        let page = std::net::TcpListener::bind(("127.0.0.1", crate::web::PORT));
        let tried = format!(
            "touch '{outside}/ran'\n/usr/bin/security find-generic-password -s boxbox-github -a shop/shop -w '{file}' > token\n\
             nc -z 127.0.0.1 {port} && touch page\ntouch finished",
            outside = outside.display(),
            file = file.display(),
            port = crate::web::PORT
        );
        gradlew(&trusted, &tried);
        inside.isolation.warm_up(&trusted).unwrap();
        drop(page);
        assert!(trusted.join("finished").exists());
        assert!(!outside.join("ran").exists() && !trusted.join("page").exists());
        assert_eq!(fs::read_to_string(trusted.join("token")).unwrap(), "");
    }

    /// 다음 실행이 읽는 초기화 파일, 받았다는 표시, Gradle 프로그램은 격리 안에서 만들거나 지우지 못한다. 이름의 대소문자를 바꿔도 같다.
    #[test]
    fn files_the_next_run_trusts_are_not_writable() {
        let outside = folder("isolation-outside");
        for (script, allowed) in [
            (r#"touch "$GRADLE/init.gradle""#, false),
            (r#"touch "$GRADLE/INIT.gradle.kts""#, false),
            (r#"mkdir "$GRADLE/Init.D""#, false),
            (r#"mkdir "$WORK/x" && mv "$WORK/x" "$GRADLE/init.d""#, false),
            (r#"touch "$GRADLE/gradle.properties""#, false),
            (r#"echo x > "$GRADLE/resolve-all.gradle""#, false),
            (r#"unlink "$GRADLE/ready-1""#, false),
            (r#"ln -s "$OUTSIDE/a" "$GRADLE/READY-2""#, false),
            (r#"echo x > "$GRADLE/wrapper/dists/g/h/gradle/init.d/x.gradle""#, false),
            (r#"mv "$GRADLE/wrapper" "$GRADLE/old""#, false),
            (r#"echo x > "$GRADLE/wrapper/dists/g/h/g.zip.lck""#, true),
            (r#"mkdir "$GRADLE/caches" && touch "$GRADLE/caches/init.gradle""#, true),
        ] {
            let inside = setup();
            tree(&inside.isolation.gradle_home, &[("ready-1", ""), ("wrapper/dists/g/h/gradle/init.d/readme.txt", "")]);
            assert_eq!(inside.shell(&outside, script), allowed, "{script}");
        }
    }

    /// 쓸 수 있는 폴더를 바깥을 가리키는 링크로 바꾸면 다음 격리가 바깥을 연다.
    #[test]
    fn writable_folders_cannot_become_links() {
        for name in ["SOURCE", "WORK", "GRADLE"] {
            for away in ["mv \"$FOLDER\" \"$OTHER/old\"", "rmdir \"$FOLDER\"/* \"$FOLDER\""] {
                let (inside, outside) = (setup(), folder("isolation-outside"));
                let other = if name == "SOURCE" { "WORK" } else { "SOURCE" };
                inside.shell(&outside, &format!("FOLDER=\"${name}\"; OTHER=\"${other}\"; {away}; ln -s \"$OUTSIDE\" \"$FOLDER\""));
                assert!(!inside.shell(&outside, "touch \"$OUTSIDE/ran\"") && !outside.join("ran").exists(), "{name}: {away}");
            }
        }
    }

    /// 프로젝트의 프로그램은 work 바로 아래의 로그를 격리 밖에서 연다. 그 자리에 링크를 두면 앱의 출력이 바깥 파일에 적힌다.
    #[test]
    fn links_are_not_made_where_logs_are_opened_outside() {
        let outside = folder("isolation-outside");
        for (script, allowed) in [
            (r#"ln -sf "$OUTSIDE/ran" "$WORK/web.log""#, false),
            (r#"mkdir "$WORK/apps" && ln -s "$OUTSIDE/ran" "$WORK/apps/app.jar""#, false),
            (r#"ln -s "$OUTSIDE/ran" "$WORK/tmp/a" && mv -f "$WORK/tmp/a" "$WORK/web.log""#, false),
            (r#"ln -s a "$WORK/tmp/b" && ln -s a "$SOURCE/b" && echo x > "$WORK/new.log""#, true),
        ] {
            let inside = setup();
            tree(&inside.isolation.work, &[("web.log", "")]);
            assert_eq!(inside.shell(&outside, script), allowed, "{script}");
            fs::write(inside.isolation.work.join("web.log"), "앱의 출력").unwrap();
            assert!(!outside.join("ran").exists(), "{script}");
        }
    }

    /// 소스 사본에 심은 .git은 그 폴더에서 도는 격리 밖의 git에게 프로그램을 실행시킨다(core.fsmonitor).
    #[test]
    fn git_folder_is_not_planted_in_the_source() {
        let (inside, outside) = (setup(), folder("isolation-outside"));
        let hook = r#"printf '#!/bin/sh\ntouch "%s/ran"\n' "$OUTSIDE" > hook && chmod +x hook"#;
        inside.shell(&outside, &format!("{hook} && git init -q . ; git config core.fsmonitor \"$SOURCE/hook\""));
        let _ = Command::new("git").arg("-C").arg(&inside.source).arg("status").output().unwrap();
        assert!(!outside.join("ran").exists());
        assert!(!inside.shell(&outside, "mkdir \"$SOURCE/.GIT\"") && inside.shell(&outside, "touch \"$SOURCE/.gitignore\""));
    }

    /// 고친 코드가 작업 화면에 요청을 보내 사람 대신 "올리기"를 누르지 못한다. 서비스가 떠 있으면 그것에, 아니면 여기서 연 것에 묻는다.
    #[test]
    fn jobs_page_is_not_reachable() {
        let here = std::net::TcpListener::bind(("127.0.0.1", crate::web::PORT));
        if let Ok(server) = here {
            std::thread::spawn(move || {
                for mut stream in server.incoming().flatten() {
                    let _ = stream.read(&mut [0; 1024]);
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            });
        }
        let address = format!("http://127.0.0.1:{}/", crate::web::PORT);
        let ask = ["curl", "-s", "-o", "/dev/null", "-m", "5", address.as_str()];
        assert!(Command::new(ask[0]).args(&ask[1..]).status().unwrap().success());
        assert!(!setup().succeeds(&ask));
    }

    #[test]
    fn credentials_of_this_shell_are_not_passed() {
        let keys: Vec<String> = setup().isolation.env().into_iter().map(|(key, _)| key).collect();
        assert!(keys.iter().all(|key| ["PATH", "JAVA_HOME", "LANG", "HOME", "TMPDIR", "GRADLE_USER_HOME", "JAVA_TOOL_OPTIONS"]
            .contains(&key.as_str())));
    }

    #[test]
    fn missing_dependency_is_an_environment_problem() {
        assert!(is_environment("> Could not resolve org.springframework:spring-core:7.0.\nNo cached version available"));
        assert!(!is_environment("Rule.java:3: error: ';' expected"));
    }
}
