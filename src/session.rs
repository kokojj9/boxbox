//! 수정 한 건의 실행. 소스 사본을 만들고, 격리된 Claude와 검사를 부른다. 순서는 fix, 판정은 gates가 정한다.
use crate::app_check;
use crate::cases::{check_target, field};
use crate::claude::{Question, ask, schema, text, texts};
use crate::fault::{Res, environment, other};
use crate::gates::{changed_modules_ran, first, new_test_problems, regressions};
use crate::gradle::{self, State, Tests};
use crate::isolation::Isolation;
use crate::privacy::sensitive;
use crate::project::{Project, Prompt};
use crate::publish::digest;
use crate::screens;
use crate::source::{added_tests, apply, changed_files, copy_source, copy_tree, diff_text, files, forbidden_changes, mark_run};
use crate::steps::{AppResult, Confirmed, Finding, Fixed, Reviewed, Screens, Work};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

const FIXER: &str = "claude-opus-5-5";
const REVIEWER: &str = "claude-fable-5-2";
const CONFIRMER: &str = "claude-fable-5-2";
const READ: &str = "Read,Grep,Glob";
/// 사본을 끝까지 만들었다는 표시.
const PREPARED: &str = "prepared";

/// 전체 테스트의 결과. 전체 테스트 관문과 결함 측정(judge)이 같은 기준을 쓴다.
pub enum Suite {
    /// 테스트가 돌지 못함(컴파일 오류, 결과 없음).
    NotRan(State),
    /// 정상 소스에서는 실패하지 않던 실패한 테스트의 이름과, 이 실행의 결과.
    Ran(Vec<String>, Tests),
}

pub struct Session<'a> {
    project: &'a Project,
    case: Value,
    cases_dir: PathBuf,
    pub work: PathBuf,
    pub isolation: Isolation,
    pub base: PathBuf,
    pub source: PathBuf,
}

impl<'a> Session<'a> {
    /// 사본이 이미 있으면 이어서 쓴다. 만들다 끊겼으면 다시 만든다.
    pub fn open(project: &'a Project, case: Value, cases_dir: &Path, work: &Path) -> Res<Session<'a>> {
        let (base, source) = (work.join("base"), work.join("source"));
        mark_run(work)?;
        if !work.join(PREPARED).exists() {
            for folder in [&base, &source] {
                if folder.exists() {
                    fs::remove_dir_all(folder)?;
                }
            }
            copy_source(&project.root, field(&case, "sha")?, &base, &project.hidden)?;
            if let Some(patch) = case["patch"].as_str() {
                apply(&base, Path::new(patch))?;
            }
            copy_tree(&base, &source)?;
            fs::write(work.join(PREPARED), "")?;
        } else if !base.exists() || !source.exists() {
            return other("소스 사본이 정리되어 이어서 할 수 없습니다. 처음부터 다시 합니다");
        }
        Ok(Session { project, case, cases_dir: cases_dir.into(), work: work.into(), isolation: Isolation::new(project)?, base, source })
    }

    pub fn diff(&self) -> Res<String> {
        diff_text(&self.base, &self.source)
    }

    fn symptom(&self) -> &str {
        self.case["symptom"].as_str().unwrap_or_default()
    }

    /// 정해진 형식의 답에 비용을 더해 준다.
    fn claude(&self, model: &str, prompt: Prompt, text: &str, schema: &Value, tools: &str, options: &[&str]) -> Res<Value> {
        let reply =
            ask(&Question { source: &self.source, model, system: &self.project.prompt(prompt), prompt: text, schema, tools, options })?;
        let mut answer = reply["structured_output"].clone();
        answer["cost_usd"] = reply["total_cost_usd"].clone();
        Ok(answer)
    }

    fn material(&self) -> Res<String> {
        Ok(format!("증상:\n{}\n\n변경:\n{}", self.symptom(), self.diff()?))
    }

    /// 고치기 직전의 소스. 고치다 끊기면 여기서 다시 시작한다.
    fn rewind(&self, attempt: usize) -> Res<()> {
        let saved = self.work.join(format!("before-fix-{attempt}"));
        if saved.exists() {
            fs::remove_dir_all(&self.source)?;
            return copy_tree(&saved, &self.source);
        }
        let older = self.work.join(format!("before-fix-{}", attempt - 1));
        if older.exists() {
            fs::remove_dir_all(older)?;
        }
        let making = self.work.join("before-fix-making");
        if making.exists() {
            fs::remove_dir_all(&making)?;
        }
        copy_tree(&self.source, &making)?;
        fs::rename(making, saved)?;
        Ok(())
    }

    pub fn tests(&self, folder: &Path, name: &str, arguments: &[String]) -> Res<(State, Tests)> {
        let run = gradle::run(self.project, &self.isolation, folder, &self.work.join(format!("{name}.log")), arguments)?;
        if matches!(run.state, State::Environment | State::Timeout) {
            let refused: Vec<String> = run.refused.into_iter().take(3).collect();
            return environment(format!("{name}: {}, 중계가 거절한 요청 {refused:?}", run.state.text()));
        }
        Ok((run.state, run.tests))
    }

    /// 사본 root에 파일을 놓는다. 고친 코드가 돌았던 사본에는 바깥을 가리키는 링크가 있을 수 있어 격리 안에서 쓴다.
    fn put(&self, from: &Path, root: &Path, target: &Path) -> Res<()> {
        let script = r#"mkdir -p "$(dirname "$1")" && cat > "$1""#;
        let mut command = self.isolation.command(root, &["sh", "-c", script, "sh", &target.display().to_string()])?;
        let done = command.stdin(File::open(from)?).output()?;
        if !done.status.success() {
            return other(format!("사본에 쓰지 못함: {}", String::from_utf8_lossy(&done.stderr).trim()));
        }
        Ok(())
    }

    /// 사본의 테스트 파일이 돌아서 결과를 내야 하는 테스트 클래스인지.
    fn is_test_class(&self, name: &str, class: &str) -> Res<bool> {
        Ok(gradle::is_test_class(&String::from_utf8_lossy(&fs::read(self.source.join(name))?), class))
    }

    /// AI가 바꾼 파일이 있는 모듈. AI가 고치거나 더할 수 있는 파일만 본다. 실행이 사본에 남긴 파일(로그 등)은 바꾼 것이 아니다.
    fn changed_modules(&self) -> Res<BTreeSet<String>> {
        Ok(changed_files(&self.base, &self.source)?
            .into_keys()
            .filter(|name| self.project.may_edit(name) || self.project.may_add(name))
            .filter_map(|name| self.project.gradle_project(&name))
            .collect())
    }

    /// modules 가운데 사본에 테스트 클래스가 있는 것. 도움 클래스만 있는 모듈은 결과를 내지 않는다.
    fn tested_modules(&self, modules: &BTreeSet<String>) -> Res<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for name in files(&self.source)?.into_keys() {
            let Some(class) = name.split_once("/src/test/java/").and_then(|(_, class)| class.strip_suffix(".java")) else { continue };
            if let Some(module) = self.project.gradle_project(&name)
                && modules.contains(&module)
                && !found.contains(&module)
                && self.is_test_class(&name, &class.replace('/', "."))?
            {
                found.insert(module);
            }
        }
        Ok(found)
    }

    /// 사본(source)에서 전체 테스트를 돌리고, 실패한 테스트 가운데 정상 소스에서 실패하지 않던 것을 고른다(gates::regressions).
    /// before는 실패한 테스트의 (모듈, 클래스)를 받아 정상 소스의 결과를 준다.
    /// 새 실패가 없는데 바꾼 모듈의 테스트가 돌지 않았으면 환경 문제다. 돌지 않은 모듈은 고쳐도 나아지지 않는다.
    pub fn suite(&self, before: &mut dyn FnMut(Vec<(String, String)>) -> Res<Tests>) -> Res<Suite> {
        let (state, after) = self.tests(&self.source, "all-tests", &["test".into()])?;
        if state != State::Ran {
            return Ok(Suite::NotRan(state));
        }
        let reports: Vec<(Option<String>, String)> = gradle::reports(&self.source)?
            .iter()
            .map(|report| {
                let path = report.strip_prefix(&self.source).expect("사본 안의 경로").display().to_string();
                (self.project.gradle_project(&path), gradle::class_of(report))
            })
            .collect();
        let broken: Vec<&String> = after.iter().filter(|(_, test)| test.status() == "failed").map(|(name, _)| name).collect();
        if !broken.is_empty() {
            let mut filters = Vec::new();
            for (module, class) in &reports {
                if broken.iter().any(|test| test.starts_with(&format!("{class}.")))
                    && let Some(module) = module
                {
                    filters.push((module.clone(), class.clone()));
                }
            }
            let before = before(filters)?;
            let found: Vec<String> = regressions(&after, &before).into_iter().cloned().collect();
            if !found.is_empty() {
                return Ok(Suite::Ran(found, after));
            }
        }
        let changed = self.changed_modules()?;
        changed_modules_ran(&changed, &self.tested_modules(&changed)?, &reports.into_iter().filter_map(|(module, _)| module).collect())?;
        Ok(Suite::Ran(vec![], after))
    }

    pub fn app(&self, folder: &Path, name: &str) -> Res<AppResult> {
        let (mut result, pace) = app_check::check(self.project, folder, Some(&self.base), &self.work.join(format!("{name}.json")))?;
        result.pace = Some(pace.text().into());
        Ok(result)
    }
}

impl Work for Session<'_> {
    fn fix(&mut self, attempt: usize, problems: &[String]) -> Res<Fixed> {
        self.rewind(attempt)?;
        let before = self.diff()?;
        let mut prompt = format!("증상:\n{}", self.symptom());
        if !problems.is_empty() {
            prompt += &format!(
                "\n\n네가 앞서 고친 결과가 지금 폴더에 있다. 밖의 검사에서 나온 문제:\n{}\n\n지금까지의 변경:\n{before}",
                problems.join("\n")
            );
        }
        let blocked = json!({"type": "string", "description": "고치지 않은 까닭. 고쳤으면 빈 글자"});
        let schema = schema(&[("blocked", blocked), ("cause", text()), ("change", text()), ("tests", texts())]);
        let options = ["--permission-mode", "acceptEdits"];
        let mut answer = self.claude(FIXER, Prompt::Fix, &prompt, &schema, "Read,Grep,Glob,Edit,Write", &options)?;
        answer["forbidden"] = json!(forbidden_changes(self.project, &self.base, &self.source)?);
        answer["changed"] = json!(self.diff()? != before);
        answer["digest"] = json!(digest(self.project, &self.base, &self.source)?);
        Fixed::try_from(answer)
    }

    fn new_tests(&mut self) -> Res<Vec<String>> {
        let problems = sensitive(&self.diff()?);
        if !problems.is_empty() {
            return Ok(problems);
        }
        let added = added_tests(self.project, &self.base, &self.source)?;
        if added.is_empty() {
            return Ok(vec!["새 테스트가 없음".into()]);
        }
        let probe = self.work.join("probe");
        if probe.exists() {
            for name in added_tests(self.project, &self.base, &probe)?.keys() {
                fs::remove_file(probe.join(name))?;
            }
        } else {
            let making = self.work.join("probe-making");
            if making.exists() {
                fs::remove_dir_all(&making)?;
            }
            copy_tree(&self.base, &making)?;
            fs::rename(making, &probe)?;
        }
        for name in added.keys() {
            self.put(&self.source.join(name), &probe, &probe.join(name))?;
        }
        let mut classes = Vec::new();
        for (name, (_, class)) in &added {
            if self.is_test_class(name, class)? {
                classes.push(class.clone());
            }
        }
        let arguments = gradle::arguments(added.into_values());
        let (after_state, after) = self.tests(&self.source, "new-tests-after", &arguments)?;
        let (before_state, before) = self.tests(&probe, "new-tests-before", &arguments)?;
        Ok(new_test_problems(before_state, &before, after_state, &after, &classes))
    }

    fn app_before(&mut self) -> Res<AppResult> {
        self.app(&self.base, "app-before")
    }

    fn app_after(&mut self) -> Res<AppResult> {
        self.app(&self.source, "app-after")
    }

    fn review(&mut self) -> Res<Reviewed> {
        let finding = schema(&[("file", text()), ("problem", text()), ("scenario", text())]);
        let schema = schema(&[("findings", json!({"type": "array", "items": finding}))]);
        Reviewed::try_from(self.claude(REVIEWER, Prompt::Review, &self.material()?, &schema, READ, &[])?)
    }

    fn confirm(&mut self, findings: &[Finding]) -> Res<Confirmed> {
        let verdict = schema(&[
            ("problem", text()),
            ("verdict", json!({"type": "string", "enum": ["real", "not_real", "unsure"]})),
            ("reason", text()),
        ]);
        let schema = schema(&[("verdicts", json!({"type": "array", "items": verdict}))]);
        let findings: Vec<Value> = findings.iter().cloned().map(Value::from).collect();
        let prompt = format!("{}\n\n지적:\n{}", self.material()?, serde_json::to_string_pretty(&findings)?);
        Confirmed::try_from(self.claude(CONFIRMER, Prompt::Confirm, &prompt, &schema, READ, &[])?)
    }

    /// 실패한 테스트의 클래스만 고치기 전 소스에서 다시 돌려 견준다.
    fn full_tests(&mut self) -> Res<Vec<String>> {
        let rerun = &mut |filters| Ok(self.tests(&self.base, "failed-tests-before", &gradle::arguments(filters))?.1);
        match self.suite(rerun)? {
            Suite::NotRan(state) => Ok(vec![format!("전체 테스트: {}", state.text())]),
            Suite::Ran(found, after) => {
                Ok(found.iter().map(|name| format!("기존 테스트가 실패로 바뀜: {name} {}", first(after[name].message(), 300))).collect())
            }
        }
    }

    fn takes_screens(&self) -> bool {
        self.project.screens
    }

    fn screens(&mut self, before: &AppResult) -> Res<Screens> {
        screens::take(self.project, &self.base, &self.source, before, &self.work)
    }

    /// 비공개 검사로 채점한다. AI가 고친 사본에 검사를 더해 돌린다. 비공개 검사가 없는 문제면 None.
    fn grade(&mut self) -> Res<Option<bool>> {
        if self.case["check"].is_null() {
            return Ok(None);
        }
        if changed_files(&self.base, &self.source)?.is_empty() {
            return Ok(Some(false));
        }
        let target = self.work.join("graded");
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        copy_tree(&self.source, &target)?;
        let place = check_target(&target, &self.case)?;
        self.put(&self.cases_dir.join("checks").join(field(&self.case, "check")?), &target, &place)?;
        let arguments = [format!("{}:test", field(&self.case, "project")?), "--tests".into(), field(&self.case, "test_class")?.to_string()];
        let (state, tests) = self.tests(&target, "hidden", &arguments)?;
        Ok(Some(state == State::Ran && !tests.is_empty() && tests.values().all(|test| test.status() == "passed")))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::fault::Fault;
    use crate::machine::tests::held_elsewhere;
    use crate::project::home;
    use crate::steps::AppVerdict;
    use crate::testing::{commit, folder, git, tree};

    /// 이름이 임시 폴더의 절대 경로라서 작업 폴더와 캐시(Project::work, Project::cache)가 모두 그 폴더다.
    /// join은 절대 경로를 받으면 앞의 경로를 버린다.
    pub fn project(root: &Path) -> Project {
        Project { root: root.into(), name: folder("session-project").display().to_string(), ..crate::source::tests::project() }
    }

    fn opened<'a>(project: &'a Project, work: &Path) -> Res<Session<'a>> {
        Session::open(project, json!({"sha": "HEAD"}), work, work)
    }

    fn repository() -> PathBuf {
        let repo = folder("session-test");
        tree(&repo, &[("a.txt", "처음")]);
        git(&repo, &["init", "-q"]);
        commit(&repo, "a");
        repo
    }

    /// 세션을 열면 Gradle 폴더가 만들어진다. 테스트가 연 세션의 것은 실제 캐시 폴더에 생기지 않는다.
    #[test]
    fn session_of_a_test_makes_nothing_in_the_real_cache() {
        let project = project(&repository());
        let session = opened(&project, &folder("session-work")).unwrap();
        let made = &session.isolation.gradle_home;
        assert!(made.is_dir() && !made.starts_with(home().join("Library/Caches/boxbox")), "{}", made.display());
    }

    /// 앱 실행 확인 프로그램. 첫 번째는 통과 결과를 쓰고, 그 뒤로는 later를 쓰고(없으면 쓰지 않고) 종료 코드 2로 끝난다.
    fn checker(later: Option<&str>) -> PathBuf {
        let root = folder("session-check");
        let script = r#"import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
out = sys.argv[sys.argv.index("--json") + 1]
count = os.path.join(here, "count")
runs = int(open(count).read()) if os.path.exists(count) else 0
open(count, "w").write(str(runs + 1))
if runs == 0:
    json.dump({"verdict": "pass", "passed": 5, "failed": [], "problem": None, "metrics": {}, "completed": True}, open(out, "w"))
    sys.exit(0)
later = os.path.join(here, "later.txt")
if os.path.exists(later):
    open(out, "w").write(open(later).read())
sys.exit(2)
"#;
        tree(&root, &[("check.py", script)]);
        if let Some(text) = later {
            tree(&root, &[("later.txt", text)]);
        }
        root.join("check.py")
    }

    #[test]
    fn result_of_an_earlier_run_is_not_taken_for_this_one() {
        let _held = held_elsewhere();
        let project = Project { app_check: checker(None), ..project(&repository()) };
        let session = opened(&project, &folder("session-work")).unwrap();
        assert_eq!(session.app(&session.source, "app-after").unwrap().verdict, AppVerdict::Pass);
        let again = session.app(&session.source, "app-after");
        assert!(matches!(&again, Err(Fault::Environment(message)) if message.contains("app-after")), "{again:?}");
    }

    #[test]
    fn result_file_that_is_not_json_is_an_environment_problem() {
        let _held = held_elsewhere();
        let project = Project { app_check: checker(Some(r#"{"verdict": "pass", "#)), ..project(&repository()) };
        let session = opened(&project, &folder("session-work")).unwrap();
        session.app(&session.source, "app-after").unwrap();
        let again = session.app(&session.source, "app-after");
        assert!(matches!(&again, Err(Fault::Environment(message)) if message.contains("JSON이 아님")), "{again:?}");
    }

    /// 가짜 Gradle. 모듈마다 results/의 JUnit 결과를 결과 폴더로 옮긴다. test는 모든 모듈을 이름 순서로, :모듈:test는 그 모듈만 돌린다.
    /// --tests를 주면 그 클래스의 결과만 옮긴다. 진짜처럼 --continue가 없으면 테스트가 실패한 모듈에서 멈춘다.
    /// 소스에 broken 파일이 있으면 컴파일 오류로 끝난다.
    const GRADLEW: &str = r#"root=$2
shift 2
if [ -f "$root/broken" ]; then
    echo "> Task :user:compileJava FAILED"
    exit 1
fi
go_on=no
modules=
chosen=
next=
for word in "$@"; do
    if [ "$next" = tests ]; then
        chosen="$chosen $word "
        next=
        continue
    fi
    case $word in
        --continue) go_on=yes ;;
        --tests) next=tests ;;
        test) modules=$(ls "$root/modules") ;;
        :*:test) word=${word#:}; modules="$modules ${word%:test}" ;;
    esac
done
failed=no
for module in $modules; do
    for result in "$root/modules/$module/results/"*.xml; do
        [ -f "$result" ] || continue
        case "$chosen" in
            ''|*" $(basename "$result" .xml) "*) ;;
            *) continue ;;
        esac
        mkdir -p "$root/modules/$module/build/test-results/test"
        cp "$result" "$root/modules/$module/build/test-results/test/TEST-$(basename "$result")"
        grep -q '<failure' "$result" && failed=yes
    done
    echo "> Task :$module:test"
    [ $failed = yes ] && [ $go_on = no ] && exit 1
done
[ $failed = no ]
"#;

    pub fn report(class: &str, failed: bool) -> String {
        let failure = if failed { r#"<failure message="m" type="org.opentest4j.AssertionFailedError"/>"# } else { "" };
        format!(r#"<?xml version="1.0"?><testsuite name="{class}"><testcase name="a()">{failure}</testcase></testsuite>"#)
    }

    /// admin의 테스트는 늘 실패하고, user의 테스트는 통과하고, common에는 테스트 없이 도움 클래스만 있다.
    pub fn modules() -> PathBuf {
        let repo = folder("session-test");
        let (admin, user) = (report("p.AdminTest", true), report("p.UserTest", false));
        tree(
            &repo,
            &[
                ("gradlew", GRADLEW),
                ("modules/admin/src/test/java/p/AdminTest.java", "class AdminTest {\n    @Test\n    void a() {}\n}\n"),
                ("modules/admin/results/p.AdminTest.xml", admin.as_str()),
                ("modules/common/src/main/java/p/Common.java", "class Common {}"),
                ("modules/common/src/test/java/p/CommonFixture.java", "class CommonFixture {}"),
                ("modules/user/src/main/java/p/User.java", "class User {}"),
                ("modules/user/src/test/java/p/UserTest.java", "class UserTest {\n    @Test\n    void a() {}\n}\n"),
                ("modules/user/results/p.UserTest.xml", user.as_str()),
            ],
        );
        git(&repo, &["init", "-q"]);
        commit(&repo, "a");
        repo
    }

    /// 가짜 Gradle이 쓰는 Gradle 폴더. Mockito 에이전트는 빈 파일이다.
    pub fn gradle_home() -> PathBuf {
        let home = folder("session-gradle");
        tree(&home, &[("caches/modules-2/files-2.1/net.bytebuddy/byte-buddy-agent/1/h/byte-buddy-agent-1.jar", "")]);
        home
    }

    /// 가짜 Gradle을 실제 gradle::run으로 돌리는 세션.
    fn with_gradle(project: &Project) -> Session<'_> {
        let mut session = opened(project, &folder("session-work")).unwrap();
        session.isolation.gradle_home = gradle_home();
        session
    }

    /// 앞 모듈에 늘 실패하는 테스트가 있어도 뒤 모듈의 테스트가 돌아서, 바꾼 모듈의 새 실패를 잡는다.
    #[test]
    fn failure_in_one_module_does_not_hide_the_next_module() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let mut session = with_gradle(&project);
        tree(&session.source, &[("modules/user/src/main/java/p/User.java", "class User { int a; }")]);
        assert_eq!(session.full_tests().unwrap(), Vec::<String>::new());
        let broken = report("p.UserTest", true);
        tree(&session.source, &[("modules/user/results/p.UserTest.xml", broken.as_str())]);
        let found = session.full_tests().unwrap();
        assert!(found.len() == 1 && found[0].contains("p.UserTest.a"), "{found:?}");
    }

    /// AI가 바꾼 모듈에 테스트 클래스가 있는데 이번 실행의 결과가 없으면 통과가 아니다.
    /// 도움 클래스만 있는 모듈과 실행이 사본에 남긴 파일(로그)은 보지 않는다.
    #[test]
    fn changed_module_without_results_is_an_environment_problem() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let mut session = with_gradle(&project);
        tree(&session.source, &[("modules/common/src/main/java/p/Common.java", "class Common { int a; }")]);
        assert_eq!(session.full_tests().unwrap(), Vec::<String>::new());
        tree(&session.source, &[("modules/user/logs/app.log", "started")]);
        fs::remove_file(session.source.join("modules/user/results/p.UserTest.xml")).unwrap();
        assert_eq!(session.full_tests().unwrap(), Vec::<String>::new());
        tree(&session.source, &[("modules/user/src/main/java/p/User.java", "class User { int a; }")]);
        let found = session.full_tests();
        assert!(matches!(&found, Err(Fault::Environment(message)) if message.contains(":user")), "{found:?}");
    }

    /// 결과가 없는 모듈이 있어도, 고칠 수 있는 새 실패가 있으면 그것을 먼저 알린다.
    #[test]
    fn regression_is_told_before_a_module_without_results() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let mut session = with_gradle(&project);
        let broken = report("p.UserTest", true);
        tree(
            &session.source,
            &[
                ("modules/admin/src/main/java/p/Admin.java", "class Admin {}"),
                ("modules/user/src/main/java/p/User.java", "class User { int a; }"),
                ("modules/user/results/p.UserTest.xml", broken.as_str()),
            ],
        );
        fs::remove_file(session.source.join("modules/admin/results/p.AdminTest.xml")).unwrap();
        let found = session.full_tests();
        assert!(found.as_ref().is_ok_and(|found| found.len() == 1 && found[0].contains("p.UserTest.a")), "{found:?}");
    }

    /// 실패한 테스트만 다시 돌리거나 새 테스트를 돌릴 때도 앞 모듈의 실패에서 멈추지 않는다.
    #[test]
    fn chosen_tests_of_every_module_run() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let session = with_gradle(&project);
        let chosen = [(":admin", "p.AdminTest"), (":user", "p.UserTest")].map(|(module, class)| (module.to_string(), class.to_string()));
        let (_, tests) = session.tests(&session.base, "failed-tests-before", &gradle::arguments(chosen)).unwrap();
        assert_eq!(tests.keys().collect::<Vec<_>>(), ["p.AdminTest.a", "p.UserTest.a"]);
    }

    /// 더한 테스트 클래스 가운데 고친 뒤 실행의 결과가 없는 것은 문제다. 테스트가 아닌 도움 클래스는 결과를 보지 않는다.
    #[test]
    fn added_test_class_without_results_is_a_problem() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let mut session = with_gradle(&project);
        let (before, after) = (report("p.OtherTest", true), report("p.OtherTest", false));
        tree(&session.base, &[("modules/user/results/p.OtherTest.xml", before.as_str())]);
        tree(
            &session.source,
            &[
                ("modules/user/results/p.OtherTest.xml", after.as_str()),
                ("modules/user/src/test/java/p/OtherTest.java", "class OtherTest {\n    @Test\n    void a() {}\n}\n"),
                ("modules/user/src/test/java/p/Fixture.java", "class Fixture {\n    static int one() { return 1; }\n}\n"),
                ("modules/user/src/test/java/p/NewTest.java", "class NewTest {\n    @Test\n    void a() {}\n}\n"),
            ],
        );
        let found = session.new_tests().unwrap();
        assert!(found.len() == 1 && found[0].contains("p.NewTest"), "{found:?}");
        fs::remove_file(session.source.join("modules/user/src/test/java/p/NewTest.java")).unwrap();
        assert_eq!(session.new_tests().unwrap(), Vec::<String>::new());
    }

    /// 고친 코드가 돌았던 사본에는 바깥을 가리키는 링크가 있을 수 있다. 새 테스트를 놓을 때 그 링크를 따라 바깥에 쓰지 않는다.
    #[test]
    fn new_test_is_not_written_through_a_planted_link() {
        let _held = held_elsewhere();
        let project = project(&modules());
        let mut session = with_gradle(&project);
        let test = |name: &str| format!("class {name} {{\n    @Test\n    void a() {{}}\n}}\n");
        tree(&session.source, &[("modules/user/src/test/java/p/NewTest.java", test("NewTest").as_str())]);
        session.new_tests().unwrap();
        let (probe, outside) = (session.work.join("probe"), folder("session-outside").join("made"));
        let planted = probe.join("modules/user/src/test/java/p/LaterTest.java").display().to_string();
        let link = ["ln", "-s", outside.to_str().unwrap(), planted.as_str()];
        assert!(session.isolation.command(&probe, &link).unwrap().status().unwrap().success());
        tree(&session.source, &[("modules/user/src/test/java/p/LaterTest.java", test("LaterTest").as_str())]);
        let found = session.new_tests();
        assert!(!outside.exists(), "{found:?}");
        assert!(found.is_err(), "{found:?}");
    }

    #[test]
    fn copies_are_reused_and_half_made_ones_are_made_again() {
        let project = project(&repository());
        let work = folder("session-work");
        tree(&work, &[("base/half", "x")]);
        let session = opened(&project, &work).unwrap();
        assert!(!session.base.join("half").exists());
        fs::write(session.source.join("a.txt"), "고침").unwrap();
        assert!(opened(&project, &work).unwrap().diff().unwrap().contains("고침"));
        fs::remove_dir_all(work.join("source")).unwrap();
        assert!(opened(&project, &work).is_err());
    }

    #[test]
    fn interrupted_edit_starts_again_from_the_saved_source() {
        let project = project(&repository());
        let session = opened(&project, &folder("session-work")).unwrap();
        session.rewind(1).unwrap();
        fs::write(session.source.join("a.txt"), "고치다 끊김").unwrap();
        session.rewind(1).unwrap();
        assert_eq!(session.diff().unwrap(), "");
        fs::write(session.source.join("a.txt"), "첫 번째 수정").unwrap();
        session.rewind(2).unwrap();
        fs::write(session.source.join("a.txt"), "두 번째에서 끊김").unwrap();
        session.rewind(2).unwrap();
        assert!(session.diff().unwrap().contains("첫 번째 수정"));
        assert!(!session.work.join("before-fix-1").exists());
    }
}
