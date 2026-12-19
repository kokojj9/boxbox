//! AI가 고친 소스의 Gradle 테스트를 격리해 돌린다. Docker는 docker_gate를 거친다.
use crate::docker_gate::Gate;
use crate::fault::Res;
use crate::isolation::{Isolation, is_environment};
use crate::machine::{self, POLITE};
use crate::process::{self, quoted};
use crate::project::{Project, home};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(2400);
const ASSERTIONS: [&str; 4] = ["AssertionError", "AssertionFailedError", "ComparisonFailure", "MultipleFailuresError"];

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Passed,
    Skipped,
    Failed { kind: String, message: String },
}

pub type Tests = BTreeMap<String, Outcome>;

impl Outcome {
    pub fn status(&self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Skipped => "skipped",
            Outcome::Failed { .. } => "failed",
        }
    }

    pub fn message(&self) -> &str {
        if let Outcome::Failed { message, .. } = self { message } else { "" }
    }

    pub fn kind(&self) -> &str {
        if let Outcome::Failed { kind, .. } = self { kind } else { "" }
    }

    /// 예외가 아니라 단언으로 실패했는지.
    pub fn is_assertion(&self) -> bool {
        ASSERTIONS.contains(&self.kind().rsplit('.').next().unwrap_or_default())
    }

    pub fn json(&self) -> Value {
        match self {
            Outcome::Failed { kind, message } => json!({"status": "failed", "type": kind, "message": message}),
            _ => json!({"status": self.status()}),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    /// 테스트가 돌았다. 실패한 테스트가 있을 수 있다.
    Ran,
    CompileError,
    Environment,
    Timeout,
    NoReport,
}

impl State {
    pub fn text(self) -> &'static str {
        match self {
            State::Ran => "ran",
            State::CompileError => "compile_error",
            State::Environment => "environment",
            State::Timeout => "timeout",
            State::NoReport => "no_report",
        }
    }
}

fn attribute(element: &BytesStart, name: &str) -> Res<String> {
    for attribute in element.attributes().flatten() {
        if attribute.key.as_ref() == name {
            return Ok(attribute.normalized_value(XmlVersion::Implicit1_0)?.into_owned());
        }
    }
    Ok(String::new())
}

/// JUnit 결과. 이름에서 인자 형식을 빼고, 같은 이름이 여럿이면 실패를 남긴다.
pub fn parse_report(text: &str) -> Res<Tests> {
    let mut tests = Tests::new();
    let mut current: Option<(String, Outcome)> = None;
    let mut reader = Reader::from_str(text);
    reader.config_mut().expand_empty_elements = true;
    loop {
        match reader.read_event()? {
            Event::Start(element) => match (element.name().as_ref(), &mut current) {
                ("testcase", _) => {
                    let name = attribute(&element, "name")?;
                    current = Some((name.split('(').next().unwrap_or_default().to_string(), Outcome::Passed));
                }
                ("failure" | "error", Some((_, outcome))) if !matches!(outcome, Outcome::Failed { .. }) => {
                    *outcome = Outcome::Failed { kind: attribute(&element, "type")?, message: attribute(&element, "message")? }
                }
                ("skipped", Some((_, outcome))) if *outcome == Outcome::Passed => *outcome = Outcome::Skipped,
                _ => {}
            },
            Event::End(element) if element.name().as_ref() == "testcase" => {
                if let Some((name, outcome)) = current.take()
                    && (outcome.status() == "failed" || tests.get(&name).is_none_or(|old| old.status() != "failed"))
                {
                    tests.insert(name, outcome);
                }
            }
            Event::Eof => return Ok(tests),
            _ => {}
        }
    }
}

/// 모듈마다의 테스트 결과 파일.
pub fn reports(source: &Path) -> Res<Vec<PathBuf>> {
    fn walk(folder: &Path, found: &mut Vec<PathBuf>) -> Res<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if entry.file_name() != "build" {
                walk(&entry.path(), found)?;
            } else if let Ok(results) = fs::read_dir(entry.path().join("test-results/test")) {
                found.extend(
                    results.flatten().map(|result| result.path()).filter(|path| path.extension().is_some_and(|kind| kind == "xml")),
                );
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(source, &mut found)?;
    found.sort();
    Ok(found)
}

/// JUnit이 돌리는 메서드의 어노테이션. 줄 앞에 있는 것만 본다(주석 안의 글자는 보지 않는다).
static TEST_ANNOTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*@(?:[\w.]+\.)?(?:Test|ParameterizedTest|RepeatedTest|TestFactory|TestTemplate)\b").unwrap());

/// 돌아서 결과를 내야 하는 테스트 클래스인지. class는 전체 이름이다.
/// 테스트 어노테이션이 있고 추상 클래스가 아닌 클래스다. 이름은 보지 않는다. Test로 끝나는 기반 클래스와 @Suite 클래스는 결과를 내지 않는다.
pub fn is_test_class(text: &str, class: &str) -> bool {
    let name = regex::escape(class.rsplit('.').next().unwrap_or_default());
    let declared = |pattern: &str| Regex::new(&format!(r"\b{pattern}class\s+{name}\b")).expect("이름은 escape했다").is_match(text);
    TEST_ANNOTATION.is_match(text) && declared("") && !declared(r"abstract\s+(?:\w+\s+)*")
}

/// 결과 파일의 클래스 이름.
pub fn class_of(report: &Path) -> String {
    report.file_stem().unwrap_or_default().to_string_lossy().trim_start_matches("TEST-").to_string()
}

/// (프로젝트, 클래스) 목록을 Gradle 인자로. 같은 작업을 두 번 적으면 뒤의 조건만 남으므로 프로젝트마다 한 번만 적는다.
pub fn arguments(tests: impl IntoIterator<Item = (String, String)>) -> Vec<String> {
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for (project, class) in tests {
        match grouped.iter_mut().find(|(name, _)| *name == project) {
            Some((_, classes)) => classes.push(class),
            None => grouped.push((project, vec![class])),
        }
    }
    grouped
        .into_iter()
        .flat_map(|(project, classes)| {
            std::iter::once(format!("{project}:test")).chain(classes.into_iter().flat_map(|class| ["--tests".to_string(), class]))
        })
        .collect()
}

/// Mockito가 실행 중인 JVM에 스스로 붙는 동작은 샌드박스가 막는다(다른 프로그램의 JVM에도 붙을 수 있다). 시작할 때 붙인다.
/// Mockito를 쓰지 않는 프로젝트에는 에이전트가 없다. 그때는 빈 글자다.
fn mockito_agent(gradle_home: &Path) -> String {
    let mut found = Vec::new();
    let folder = gradle_home.join("caches/modules-2/files-2.1/net.bytebuddy/byte-buddy-agent");
    for version in fs::read_dir(folder).into_iter().flatten().flatten() {
        for hash in fs::read_dir(version.path()).into_iter().flatten().flatten() {
            found.extend(fs::read_dir(hash.path()).into_iter().flatten().flatten().map(|jar| jar.path()).filter(|jar| {
                let stem = jar.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                jar.extension().is_some_and(|kind| kind == "jar") && !stem.ends_with("sources") && !stem.ends_with("javadoc")
            }));
        }
    }
    found.sort();
    found.last().map(|jar| format!("-javaagent:{}", jar.display())).unwrap_or_default()
}

pub struct Run {
    pub state: State,
    pub tests: Tests,
    /// 중계가 거절한 요청.
    pub refused: Vec<String>,
}

/// Gradle 인자를 그대로 넘긴다. 한 모듈의 테스트가 실패해도 다른 모듈의 테스트를 돌린다(--continue).
pub fn run(project: &Project, isolation: &Isolation, source: &Path, log: &Path, arguments: &[String]) -> Res<Run> {
    // 동시 실행을 제한하는 스크립트(project.json의 test_runner)는 지금 폴더의 ./gradlew를 부른다.
    // 둘 다 격리 밖에서 돈다. 그 폴더(log의 옆)와 HOME, TMPDIR은 격리 안에서 쓸 수 없는 자리이고, 격리의 값은 ./gradlew가 넣는다.
    let shim = log.with_extension("start");
    fs::create_dir_all(&shim)?;
    let path = source.display().to_string();
    let mut command = isolation.prefix(source)?;
    command.extend(
        ["sh", &format!("{path}/gradlew"), "-p", &path, "--no-daemon", "--offline", "--no-build-cache", "--console=plain", "--continue"]
            .map(String::from),
    );
    let (own, shared): (Vec<_>, Vec<_>) = isolation.env().into_iter().partition(|(key, _)| matches!(key.as_str(), "HOME" | "TMPDIR"));
    let own: String = own.into_iter().map(|(key, value)| format!("{key}={} ", quoted(&[value]))).collect();
    let agent = quoted(&[mockito_agent(&isolation.gradle_home)]);
    let start = format!("export {own}JAVA_TOOL_OPTIONS=\"$JAVA_TOOL_OPTIONS \"{agent}\nexec {} \"$@\"", quoted(&command));
    fs::write(shim.join("gradlew"), format!("#!/bin/sh\n{start}\n"))?;
    fs::set_permissions(shim.join("gradlew"), fs::Permissions::from_mode(0o755))?;
    for old in reports(source)? {
        fs::remove_file(old)?;
    }
    let _heavy = machine::heavy(&format!("{} test", project.name))?;
    let gate = Gate::open(&project.docker_images)?;
    let runner = project.test_runner.as_ref().map_or("./gradlew".into(), |path| path.display().to_string());
    let output = File::create(log)?;
    let mut command = machine::command(&POLITE, &runner);
    command
        .args(arguments)
        .current_dir(&shim)
        .env_clear()
        .envs(shared)
        .env("HOME", home())
        .env("TMPDIR", std::env::temp_dir())
        .env("DOCKER_HOST", gate.address())
        .env("TESTCONTAINERS_RYUK_DISABLED", "true")
        .stdout(output.try_clone()?)
        .stderr(output);
    let status = process::run(command, LIMIT)?;
    let refused = gate.refused();
    drop(gate);
    let mut tests = Tests::new();
    let Some(status) = status else { return Ok(Run { state: State::Timeout, tests, refused }) };
    for report in reports(source)? {
        let class = class_of(&report);
        tests.extend(parse_report(&fs::read_to_string(&report)?)?.into_iter().map(|(name, outcome)| (format!("{class}.{name}"), outcome)));
    }
    let text = String::from_utf8_lossy(&fs::read(log)?).into_owned();
    // 의존성이 캐시에 없을 때도 Gradle은 "compileJava FAILED"를 찍는다. 컴파일 오류의 출력에는 "No cached version"이 없다.
    let state = if text.contains("Java FAILED") && !text.contains("No cached version") {
        State::CompileError
    } else if is_environment(&text) || (!status.success() && tests.is_empty()) {
        State::Environment
    } else {
        State::Ran
    };
    Ok(Run { state, tests, refused })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::tests::held_elsewhere;
    use crate::session::tests::{gradle_home, project, report};
    use crate::testing::{folder, tree};

    /// 의존성이 캐시에 없을 때 Gradle 8.14의 출력을 줄인 것. 컴파일 작업도 FAILED로 나온다.
    const NO_DEPENDENCY: &str = "> Task :user:compileTestJava FAILED

* What went wrong:
Execution failed for task ':user:compileTestJava'.
> Could not resolve all files for configuration ':user:testCompileClasspath'.
   > Could not resolve org.junit:junit-bom:5.10.2.
      > No cached version of org.junit:junit-bom:5.10.2 available for offline mode.
";

    /// 컴파일 오류일 때 Gradle 8.14의 출력을 줄인 것.
    const COMPILE_ERROR: &str = "> Task :user:compileJava FAILED
modules/user/src/main/java/p/User.java:36: error: ';' expected

* What went wrong:
Execution failed for task ':user:compileJava'.
> Compilation failed; see the compiler output below.
";

    /// 가짜 gradlew를 실제 run으로 돌린 결과와, 그때 받은 JAVA_TOOL_OPTIONS. log가 있으면 그 글을 찍고 실패하고, 없으면 테스트 하나가 통과한다.
    fn ran(gradle_home: PathBuf, log: Option<&str>) -> (Run, String) {
        let source = folder("gradle-test");
        let script = r#"printf '%s' "$JAVA_TOOL_OPTIONS" > "$2/options"
if [ -f "$2/log" ]; then
    cat "$2/log"
    exit 1
fi
mkdir -p "$2/modules/user/build/test-results/test"
cp "$2/result.xml" "$2/modules/user/build/test-results/test/TEST-p.UserTest.xml"
"#;
        tree(&source, &[("gradlew", script), ("result.xml", report("p.UserTest", false).as_str())]);
        if let Some(log) = log {
            tree(&source, &[("log", log)]);
        }
        let project = project(&source);
        let mut isolation = Isolation::new(&project).unwrap();
        isolation.gradle_home = gradle_home;
        let done = run(&project, &isolation, &source, &folder("gradle-log").join("test.log"), &["test".into()]).unwrap();
        (done, fs::read_to_string(source.join("options")).unwrap())
    }

    /// Mockito를 쓰지 않는 프로젝트의 Gradle 폴더에는 에이전트가 없다.
    #[test]
    fn tests_run_without_the_agent_when_there_is_none() {
        let _held = held_elsewhere();
        let (done, options) = ran(folder("gradle-home"), None);
        assert_eq!((done.state, done.tests.get("p.UserTest.a")), (State::Ran, Some(&Outcome::Passed)));
        assert!(options.contains("-Duser.home=") && !options.contains("-javaagent"), "{options}");
    }

    #[test]
    fn agent_is_attached_from_the_start_when_there_is_one() {
        let _held = held_elsewhere();
        let home = gradle_home();
        let jar = home.join("caches/modules-2/files-2.1/net.bytebuddy/byte-buddy-agent/1/h/byte-buddy-agent-1.jar");
        let (done, options) = ran(home, None);
        assert_eq!((done.state, done.tests.get("p.UserTest.a")), (State::Ran, Some(&Outcome::Passed)));
        assert!(options.ends_with(&format!(" -javaagent:{}", jar.display())), "{options}");
    }

    /// 실행 제한 스크립트는 격리 밖에서 돈다. 그것이 부르는 ./gradlew와 그것의 HOME, TMPDIR은 격리 안에서 바꾸지 못하는 자리다.
    /// gradlew는 격리의 HOME과, 스크립트가 더한 JAVA_TOOL_OPTIONS를 받는다.
    #[test]
    fn what_runs_outside_is_not_writable_inside() {
        let _held = held_elsewhere();
        let (source, told) = (folder("gradle-test"), folder("gradle-runner"));
        tree(&source, &[("gradlew", "printf '%s\\n' \"$HOME\" \"$TMPDIR\" \"$JAVA_TOOL_OPTIONS\" > \"$2/inner\"\n")]);
        let runner = "#!/bin/sh\nprintf '%s\\n' \"$(pwd)/gradlew\" \"$HOME/a\" \"$TMPDIR/a\" > \"$(dirname \"$0\")/outer\"\n\
            JAVA_TOOL_OPTIONS=\"$JAVA_TOOL_OPTIONS -Dfrom=runner\" ./gradlew \"$@\"\n";
        tree(&told, &[("limit.sh", runner)]);
        fs::set_permissions(told.join("limit.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        let project = Project { test_runner: Some(told.join("limit.sh")), ..project(&source) };
        let mut isolation = Isolation::new(&project).unwrap();
        isolation.gradle_home = gradle_home();
        run(&project, &isolation, &source, &folder("gradle-log").join("test.log"), &["test".into()]).unwrap();
        for path in fs::read_to_string(told.join("outer")).unwrap().lines() {
            let tried = isolation.command(&source, &["sh", "-c", "echo x >> \"$1\"", "sh", path]).unwrap().output().unwrap();
            assert!(!tried.status.success(), "{path}");
        }
        let inner = fs::read_to_string(source.join("inner")).unwrap();
        let inner: Vec<&str> = inner.lines().collect();
        assert_eq!(inner[..2], [isolation.work.join("home"), isolation.work.join("tmp")].map(|path| path.display().to_string()));
        assert!(
            inner[2].contains("-Duser.home=") && inner[2].contains("-Dfrom=runner") && inner[2].contains("-javaagent:"),
            "{}",
            inner[2]
        );
    }

    /// 의존성을 받지 못한 것은 코드를 고쳐도 나아지지 않는다. 에이전트가 있는지와 관계없다.
    #[test]
    fn missing_dependency_is_not_a_compile_error() {
        let _held = held_elsewhere();
        for home in [gradle_home(), folder("gradle-home")] {
            assert_eq!(ran(home, Some(NO_DEPENDENCY)).0.state, State::Environment);
        }
    }

    #[test]
    fn compile_error_is_still_a_compile_error() {
        let _held = held_elsewhere();
        for home in [gradle_home(), folder("gradle-home")] {
            assert_eq!(ran(home, Some(COMPILE_ERROR)).0.state, State::CompileError);
        }
    }

    fn parse(body: &str) -> Vec<(String, Value)> {
        let tests = parse_report(&format!("<?xml version=\"1.0\"?><testsuite name=\"s\">{body}</testsuite>")).unwrap();
        tests.into_iter().map(|(name, outcome)| (name, outcome.json())).collect()
    }

    #[test]
    fn reads_pass_fail_and_skip() {
        let tests = parse(
            "<testcase name=\"a()\" classname=\"C\"/><testcase name=\"b()\"><failure message=\"&#10;expected: &lt;3&gt;\" type=\"T\">trace</failure></testcase>\
                           <testcase name=\"c()\"><skipped/></testcase><testcase name=\"d(CapturedOutput)\"><error message=\"m\" type=\"E\"/></testcase>",
        );
        assert_eq!(
            tests,
            [
                ("a".into(), json!({"status": "passed"})),
                ("b".into(), json!({"status": "failed", "type": "T", "message": "\nexpected: <3>"})),
                ("c".into(), json!({"status": "skipped"})),
                ("d".into(), json!({"status": "failed", "type": "E", "message": "m"}))
            ]
        );
    }

    #[test]
    fn same_name_keeps_the_failure() {
        for body in [
            "<testcase name=\"a()\"><failure message=\"m\" type=\"T\"/></testcase><testcase name=\"a()\"/>",
            "<testcase name=\"a()\"/><testcase name=\"a()\"><failure message=\"m\" type=\"T\"/></testcase>",
        ] {
            assert_eq!(parse(body)[0].1["status"], "failed");
        }
    }

    #[test]
    fn helpers_and_abstract_classes_are_not_test_classes() {
        assert!(is_test_class("class NewTest {\n    @Test\n    void a() {}\n}\n", "p.NewTest"));
        assert!(is_test_class(
            "class PriceRule {\n    @ParameterizedTest\n    @ValueSource(ints = 1)\n    void a(int x) {}\n}\n",
            "p.PriceRule"
        ));
        assert!(is_test_class(
            "class Outer {\n    @Nested\n    class Inner {\n        @org.junit.jupiter.api.Test\n        void a() {}\n    }\n}\n",
            "p.Outer"
        ));
        for (text, class) in [
            ("class Fixture {\n    /** @Test 메서드가 쓴다 */\n    static int one() { return 1; }\n}\n", "p.Fixture"),
            ("class TestUtils {}\n", "p.TestUtils"),
            ("@TestConfiguration\nclass TestConfig {}\n", "p.TestConfig"),
            ("public abstract class AbstractApiTest {\n    @Test\n    void a() {}\n}\n", "p.AbstractApiTest"),
            ("abstract public class BaseTests {}\n", "p.BaseTests"),
            ("interface OrderTest {}\n", "p.OrderTest"),
            ("@SpringBootTest\npublic class ApiTest {\n    @Autowired\n    MockMvc mvc;\n}\n", "p.ApiTest"),
            ("@Suite\n@SelectClasses(ATest.class)\nclass AllTests {}\n", "p.AllTests"),
            ("public final class NoMethodsTest {\n    void a() {}\n}\n", "p.NoMethodsTest"),
        ] {
            assert!(!is_test_class(text, class), "{class}");
        }
    }

    #[test]
    fn tests_of_one_project_go_to_one_task() {
        let added =
            [(":web", "p.A"), (":web", "p.B"), (":pricing", "p.C")].map(|(project, class)| (project.to_string(), class.to_string()));
        assert_eq!(arguments(added), [":web:test", "--tests", "p.A", "--tests", "p.B", ":pricing:test", "--tests", "p.C"]);
    }
}
