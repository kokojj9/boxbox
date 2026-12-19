//! 프로젝트 설정. 프로젝트마다 다른 것은 모두 그 저장소의 project.json과 그 옆의 파일에 있다.
//!
//! project.json의 항목
//!   name            프로젝트 이름(영문 소문자, 숫자, -). 작업 폴더와 캐시의 이름으로 쓴다
//!   editable        AI가 고쳐도 되는 파일의 정규식(저장소 기준 경로의 앞부분부터 맞춘다)
//!   addable         AI가 새로 만들어도 되는 파일의 정규식. editable에 더한다
//!   module          경로에서 Gradle 프로젝트를 찾는 정규식. 이름 붙은 그룹 module이 있어야 한다
//!   hidden          AI에게 보이지 않을 폴더와 파일(저장소 기준 경로). 검사와 기대값, 커밋된 비밀 파일
//!   dependencies    의존성을 모두 받고 컴파일하는 Gradle 작업
//!   docker_images   테스트가 띄워도 되는 컨테이너 이미지
//!   test_runner     테스트 실행 제한 스크립트. 원래 저장소 폴더 기준 경로이고, 없으면 ./gradlew를 그대로 쓴다
//!   app_check       앱을 띄워 확인하는 프로그램(project.json 기준 경로). Cargo.toml이나 .py
//!   guide           AI에게 줄 프로젝트 안내: 프레임워크, 설계 패턴, 의존성, 고칠 수 있는 범위(project.json 기준 경로)
//!   target_branch   AI가 병합할 수 있는 브랜치. 빈 글자면 어디에도 병합하지 않는다
//!   publish_remote  받아들인 수정을 새 브랜치로 올릴 원격의 이름(git remote의 이름). 없으면 올리지 않는다. 사람이 누를 때만 올리고, GitHub면 PR도 만든다(publish)
//!   required_checks 병합 전에 성공해야 하는 CI 작업
//!   screens         받아들인 수정의 고치기 전후 화면을 찍는지(true, false). 없으면 false. 앱 실행 확인 프로그램에 screens 명령이 있어야 한다(app_check)
use crate::fault::{Res, other};
use fancy_regex::Regex;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Project {
    pub name: String,
    pub root: PathBuf,
    pub editable: Regex,
    pub addable: Regex,
    pub module: Regex,
    pub hidden: Vec<String>,
    pub dependencies: Vec<String>,
    pub docker_images: Vec<String>,
    pub test_runner: Option<PathBuf>,
    pub app_check: PathBuf,
    pub guide: String,
    pub target_branch: String,
    pub publish_remote: Option<String>,
    pub required_checks: Vec<String>,
    pub screens: bool,
}

/// 공통 지시문.
#[derive(Clone, Copy)]
pub enum Prompt {
    Diagnose,
    Fix,
    Review,
    Confirm,
}

impl Prompt {
    fn text(self) -> &'static str {
        match self {
            Prompt::Diagnose => include_str!("../workflow/prompts/diagnose.md"),
            Prompt::Fix => include_str!("../workflow/prompts/fix.md"),
            Prompt::Review => include_str!("../workflow/prompts/review.md"),
            Prompt::Confirm => include_str!("../workflow/prompts/confirm.md"),
        }
    }
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME"))
}

impl Project {
    pub fn load(path: &Path) -> Res<Project> {
        let Ok(path) = path.canonicalize() else { return other(format!("프로젝트 설정 파일이 없습니다: {}", path.display())) };
        let folder = path.parent().expect("파일의 폴더");
        let values: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        let text = |key: &str| match values[key].as_str() {
            Some(value) => Ok(value.to_string()),
            None => other(format!("{}: {key}가 없습니다", path.display())),
        };
        let list = |key: &str| match values[key].as_array() {
            Some(items) => Ok(items.iter().filter_map(|item| item.as_str().map(String::from)).collect::<Vec<_>>()),
            None => other(format!("{}: {key}가 없습니다", path.display())),
        };
        let anchored = |key: &str| Ok::<_, crate::fault::Fault>(Regex::new(&format!("^(?:{})", text(key)?))?);
        let runner = match values["test_runner"].as_str() {
            Some(name) => Some(rev_parse(folder, "--git-common-dir")?.parent().expect("저장소 폴더").join(name)),
            None => None,
        };
        Ok(Project {
            name: text("name")?,
            root: rev_parse(folder, "--show-toplevel")?,
            editable: anchored("editable")?,
            addable: anchored("addable")?,
            module: anchored("module")?,
            hidden: list("hidden")?,
            dependencies: list("dependencies")?,
            docker_images: list("docker_images")?,
            test_runner: runner.filter(|path| path.exists()),
            app_check: folder.join(text("app_check")?),
            guide: std::fs::read_to_string(folder.join(text("guide")?))?,
            target_branch: text("target_branch")?,
            publish_remote: match &values["publish_remote"] {
                Value::Null => None,
                Value::String(name) => Some(name.clone()).filter(|name| !name.is_empty()),
                _ => return other(format!("{}: publish_remote는 원격의 이름이어야 합니다", path.display())),
            },
            required_checks: list("required_checks")?,
            screens: match &values["screens"] {
                Value::Null => false,
                Value::Bool(screens) => *screens,
                _ => return other(format!("{}: screens는 true나 false여야 합니다", path.display())),
            },
        })
    }

    pub fn work(&self) -> PathBuf {
        let temp = std::env::temp_dir();
        temp.canonicalize().unwrap_or(temp).join("boxbox").join(&self.name)
    }

    pub fn cache(&self) -> PathBuf {
        home().join("Library/Caches/boxbox").join(&self.name)
    }

    /// 이 도구만 쓰는 Gradle 폴더. AI가 고친 소스의 빌드가 평소 쓰는 ~/.gradle을 바꾸지 못하게 한다.
    pub fn gradle_home(&self) -> PathBuf {
        self.cache().join("gradle")
    }

    pub fn gradle_project(&self, path: &str) -> Option<String> {
        let found = self.module.captures(path).ok()??;
        Some(format!(":{}", found.name("module")?.as_str()))
    }

    pub fn may_edit(&self, path: &str) -> bool {
        self.editable.is_match(path).unwrap_or(false)
    }

    pub fn may_add(&self, path: &str) -> bool {
        self.addable.is_match(path).unwrap_or(false)
    }

    /// 공통 지시문에 프로젝트 안내를 붙인다.
    pub fn prompt(&self, prompt: Prompt) -> String {
        format!("{}\n# 이 프로젝트\n\n{}", prompt.text(), self.guide)
    }
}

fn rev_parse(folder: &Path, what: &str) -> Res<PathBuf> {
    let done = Command::new("git").arg("-C").arg(folder).args(["rev-parse", "--path-format=absolute", what]).output()?;
    if !done.status.success() {
        return other(String::from_utf8_lossy(&done.stderr).trim().to_string());
    }
    Ok(PathBuf::from(String::from_utf8(done.stdout)?.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{folder, git, tree};

    const VALUES: &str = r#"{"name": "shop", "editable": "^src/main/(?!db/)", "addable": "src/test/", "module": "^(?P<module>[^/]+)/",
        "hidden": ["tools"], "dependencies": ["testClasses"], "docker_images": [], "test_runner": "run/limit.sh",
        "app_check": "check.py", "guide": "guide.md", "target_branch": "develop", "required_checks": ["build"]}"#;

    fn repository() -> PathBuf {
        let root = folder("project-test");
        git(&root, &["init", "-q"]);
        tree(&root, &[("tools/guide.md", "프레임워크: Spring"), ("tools/project.json", VALUES)]);
        root
    }

    #[test]
    fn paths_come_from_the_repository_not_from_this_folder() {
        let root = repository();
        let loaded = Project::load(&root.join("tools/project.json")).unwrap();
        assert_eq!((&loaded.root, &loaded.app_check), (&root, &root.join("tools/check.py")));
        assert_eq!(loaded.gradle_project("web/build/x.xml").as_deref(), Some(":web"));
    }

    #[test]
    fn patterns_match_from_the_start_and_allow_exclusions() {
        let loaded = Project::load(&repository().join("tools/project.json")).unwrap();
        assert!(loaded.may_edit("src/main/A.java") && !loaded.may_edit("src/main/db/V1.sql"));
        assert!(loaded.may_add("src/test/A.java") && !loaded.may_add("web/src/test/A.java"));
    }

    #[test]
    fn missing_test_runner_falls_back_to_gradlew() {
        let root = repository();
        assert_eq!(Project::load(&root.join("tools/project.json")).unwrap().test_runner, None);
        tree(&root, &[("run/limit.sh", "")]);
        assert_eq!(Project::load(&root.join("tools/project.json")).unwrap().test_runner, Some(root.join("run/limit.sh")));
    }

    #[test]
    fn screens_are_taken_only_when_asked() {
        let file = repository().join("tools/project.json");
        assert!(!Project::load(&file).unwrap().screens);
        for (given, expected) in [("true", Some(true)), ("false", Some(false)), ("\"true\"", None)] {
            std::fs::write(&file, VALUES.replacen('{', &format!("{{\"screens\": {given}, "), 1)).unwrap();
            assert_eq!(Project::load(&file).ok().map(|loaded| loaded.screens), expected, "{given}");
        }
    }

    /// 병합할 브랜치가 적혀 있어도, 올릴 원격을 따로 적지 않으면 올리기는 꺼져 있다.
    #[test]
    fn publishing_is_off_until_a_remote_is_named() {
        let file = repository().join("tools/project.json");
        let loaded = Project::load(&file).unwrap();
        assert_eq!((loaded.target_branch.as_str(), loaded.publish_remote), ("develop", None));
        for (given, expected) in [("\"origin\"", Some(Some("origin"))), ("\"\"", Some(None)), ("true", None)] {
            std::fs::write(&file, VALUES.replacen('{', &format!("{{\"publish_remote\": {given}, "), 1)).unwrap();
            let found = Project::load(&file).ok().map(|loaded| loaded.publish_remote);
            assert_eq!(found, expected.map(|name| name.map(String::from)), "{given}");
        }
    }

    #[test]
    fn prompt_ends_with_the_project_guide() {
        let loaded = Project::load(&repository().join("tools/project.json")).unwrap();
        for prompt in [Prompt::Diagnose, Prompt::Fix, Prompt::Review, Prompt::Confirm] {
            assert!(loaded.prompt(prompt).ends_with("프레임워크: Spring"));
        }
    }

    #[test]
    fn common_folder_has_no_personal_path() {
        let home = ["/Us", "ers/"].concat();
        for folder in ["src", "src/web", "workflow/prompts"] {
            for entry in std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join(folder)).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(!text.contains(&home), "{}", path.display());
            }
        }
    }
}
