//! 소스 사본과 변경. 사본은 저장소 밖에 만들고 .git과 검사 폴더를 넣지 않는다.
//!
//! 실행 폴더의 사본은 한 건에 0.6GB쯤이다. 통과한 실행은 끝날 때, 나머지는 KEEP_DAYS가 지난 뒤 다음 실행이 지운다.
//! 로그와 결과 파일은 남긴다.
use crate::fault::{Res, other};
use crate::project::Project;
use similar::TextDiff;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

pub const RUN_MARK: &str = ".boxbox-run";
pub const KEEP_DAYS: f64 = 3.0;
/// 실행이 끝나도 남기는 폴더. 받아들인 수정의 고치기 전후 화면(screens)이 있다.
pub const SCREENS: &str = "screens";

pub fn git(repo: &Path, args: &[&str]) -> Res<Vec<u8>> {
    let done = Command::new("git").arg("-C").arg(repo).args(args).output()?;
    if !done.status.success() {
        return other(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(done.stdout)
}

/// 아직 없는 경로도 부모를 따라 실제 경로로 바꾼다.
pub fn resolved(path: &Path) -> Res<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut above = path.as_path();
    let mut rest = Vec::new();
    while !above.exists() {
        rest.push(above.file_name().map(PathBuf::from).unwrap_or_default());
        above = above.parent().unwrap_or(Path::new("/"));
    }
    Ok(rest.iter().rev().fold(above.canonicalize()?, |path, name| path.join(name)))
}

/// 커밋의 파일만 꺼낸다. hidden은 저장소 기준 경로이고, 폴더면 그 아래를 모두 뺀다.
/// 저장소 안에 두면 상위 폴더의 결함 기록이 보이므로 거절한다.
pub fn copy_source(repo: &Path, revision: &str, target: &Path, hidden: &[String]) -> Res<()> {
    let (repo, target) = (repo.canonicalize()?, resolved(target)?);
    let common = String::from_utf8(git(&repo, &["rev-parse", "--path-format=absolute", "--git-common-dir"])?)?;
    let common = Path::new(common.trim()).canonicalize()?;
    if target.starts_with(&repo) || target.starts_with(common.parent().expect("저장소 폴더")) {
        return other(format!("사본을 저장소 안에 둘 수 없습니다: {}", target.display()));
    }
    if target.exists() {
        return other(format!("이미 있는 폴더입니다: {}", target.display()));
    }
    fs::create_dir_all(&target)?;
    let packed = git(&repo, &["archive", "--format=tar", revision])?;
    for entry in tar::Archive::new(packed.as_slice()).entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_pax_global_extensions() {
            continue;
        }
        let path = entry.path()?.into_owned();
        if !hidden.iter().any(|name| path.starts_with(name)) && !entry.unpack_in(&target)? {
            return other(format!("사본 밖을 가리키는 경로입니다: {}", path.display()));
        }
    }
    Ok(())
}

/// 이 도구가 만든 실행 폴더라는 표시. 표시가 없는 폴더는 지우지 않는다.
pub fn mark_run(run: &Path) -> Res<()> {
    fs::create_dir_all(run)?;
    fs::write(run.join(RUN_MARK), "")?;
    Ok(())
}

/// 실행 폴더 바로 아래의 폴더(소스 사본과 빌드 결과)를 지운다. 남기는 화면(SCREENS)은 두고, 지우지 못한 것은 다음 실행이 다시 지운다.
pub fn drop_copies(run: &Path) -> Res<()> {
    if !run.join(RUN_MARK).is_file() {
        return other(format!("이 도구가 만든 실행 폴더가 아닙니다: {}", run.display()));
    }
    for entry in fs::read_dir(run)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name() != SCREENS {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    Ok(())
}

pub fn drop_expired(work_dir: &Path) -> Res<()> {
    let Ok(entries) = fs::read_dir(work_dir) else { return Ok(()) };
    for entry in entries.flatten() {
        let Ok(mark) = fs::metadata(entry.path().join(RUN_MARK)) else { continue };
        let age = SystemTime::now().duration_since(mark.modified()?).unwrap_or(Duration::ZERO);
        if age.as_secs_f64() > KEEP_DAYS * 86400.0 {
            drop_copies(&entry.path())?;
        }
    }
    Ok(())
}

pub fn copy_tree(from: &Path, to: &Path) -> Res<()> {
    // APFS의 복제(-c)를 써서 시간과 자리를 아낀다.
    let done = Command::new("cp").args(["-Rpc"]).arg(from).arg(to).output()?;
    if !done.status.success() {
        return other(format!("복사하지 못함: {}", String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(())
}

/// 저장소가 아닌 사본에 패치를 붙인다.
pub fn apply(folder: &Path, patch: &Path) -> Res<()> {
    let done = Command::new("git")
        .args(["apply", "--whitespace=nowarn"])
        .arg(patch.canonicalize()?)
        .current_dir(folder)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/opt/homebrew/bin")
        .env("GIT_CEILING_DIRECTORIES", folder.parent().expect("상위 폴더"))
        .output()?;
    if !done.status.success() {
        return other(format!("패치를 붙이지 못함({}): {}", patch.display(), String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(())
}

/// 빌드 결과를 뺀 파일과 심볼릭 링크. 이름은 사본 기준 경로다.
pub fn files(root: &Path) -> Res<BTreeMap<String, PathBuf>> {
    fn walk(folder: &Path, above: &str, found: &mut BTreeMap<String, PathBuf>) -> Res<()> {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir() {
                found.insert(format!("{above}{name}"), entry.path());
            } else if name != "build" && name != ".gradle" {
                walk(&entry.path(), &format!("{above}{name}/"), found)?;
            }
        }
        Ok(())
    }
    let mut found = BTreeMap::new();
    walk(root, "", &mut found)?;
    Ok(found)
}

/// 허용하지 않은 변경의 경로. 바뀐 것, 새로 만든 것, 지운 것, 심볼릭 링크를 모두 본다.
pub fn forbidden_changes(project: &Project, base: &Path, source: &Path) -> Res<Vec<String>> {
    let (before, after) = (files(base)?, files(source)?);
    let mut found = Vec::new();
    for name in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let allowed = match (before.get(name), after.get(name)) {
            (_, Some(new)) if new.is_symlink() => false,
            (None, _) => project.may_edit(name) || project.may_add(name),
            (Some(old), Some(new)) if fs::read(old)? == fs::read(new)? => true,
            _ => project.may_edit(name),
        };
        if !allowed {
            found.push(name.clone());
        }
    }
    Ok(found)
}

type Change = (Vec<u8>, Vec<u8>);

pub fn changed_files(base: &Path, source: &Path) -> Res<BTreeMap<String, Change>> {
    let (before, after) = (files(base)?, files(source)?);
    let read = |path: Option<&PathBuf>| path.filter(|path| path.is_file()).map(fs::read).transpose();
    let mut found = BTreeMap::new();
    for name in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let (old, new) = (read(before.get(name))?, read(after.get(name))?);
        if old != new {
            found.insert(name.clone(), (old.unwrap_or_default(), new.unwrap_or_default()));
        }
    }
    Ok(found)
}

pub fn diff_text(base: &Path, source: &Path) -> Res<String> {
    let mut parts = String::new();
    for (name, (old, new)) in changed_files(base, source)? {
        let (old, new) = (String::from_utf8_lossy(&old), String::from_utf8_lossy(&new));
        parts +=
            &TextDiff::from_lines(old.as_ref(), new.as_ref()).unified_diff().header(&format!("a/{name}"), &format!("b/{name}")).to_string();
    }
    Ok(parts)
}

/// 새 테스트 파일 → (Gradle 프로젝트, 클래스 이름).
pub fn added_tests(project: &Project, base: &Path, source: &Path) -> Res<BTreeMap<String, (String, String)>> {
    let mut found = BTreeMap::new();
    for name in changed_files(base, source)?.into_keys() {
        let Some((_, class)) = name.split_once("/src/test/java/") else { continue };
        let Some(class) = class.strip_suffix(".java") else { continue };
        if project.may_add(&name)
            && !base.join(&name).exists()
            && let Some(module) = project.gradle_project(&name)
        {
            let class = class.replace('/', ".");
            found.insert(name, (module, class));
        }
    }
    Ok(found)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::{commit, folder, tree};
    use fancy_regex::Regex;

    pub fn project() -> Project {
        Project {
            name: "shop".into(),
            root: PathBuf::new(),
            editable: Regex::new(r"^(apps|modules)/[^/]+/src/main/(java/.+\.java|resources/(?!db/|application)[^.].*)$").unwrap(),
            addable: Regex::new(r"^(apps|modules)/[^/]+/src/test/java/.+\.java$").unwrap(),
            module: Regex::new(r"^(?:apps|modules)/(?P<module>[^/]+)/").unwrap(),
            hidden: vec![],
            dependencies: vec![],
            docker_images: vec![],
            test_runner: None,
            app_check: PathBuf::new(),
            guide: String::new(),
            target_branch: "develop".into(),
            publish_remote: None,
            required_checks: vec![],
            screens: false,
        }
    }

    const RULE: &str = "modules/pricing/src/main/java/p/Rule.java";
    const OLD_TEST: &str = "modules/pricing/src/test/java/p/RuleTest.java";
    const BASE: &[(&str, &str)] = &[
        ("build.gradle", "a"),
        ("modules/pricing/build.gradle", "a"),
        ("CLAUDE.md", "a"),
        (RULE, "a"),
        (OLD_TEST, "a"),
        ("modules/pricing/src/main/resources/application.yml", "a"),
        ("modules/pricing/src/main/resources/db/V1.sql", "a"),
    ];

    fn forbidden(change: impl Fn(&Path)) -> Vec<String> {
        let root = folder("verify-test");
        for side in ["base", "source"] {
            tree(&root.join(side), BASE);
        }
        change(&root.join("source"));
        forbidden_changes(&project(), &root.join("base"), &root.join("source")).unwrap()
    }

    #[test]
    fn production_code_and_new_tests_are_allowed() {
        assert!(
            forbidden(|source| tree(
                source,
                &[
                    (RULE, "b"),
                    ("modules/pricing/src/main/java/p/New.java", "a"),
                    ("modules/pricing/src/main/resources/text.txt", "a"),
                    ("modules/pricing/src/test/java/p/NewTest.java", "a"),
                    ("modules/pricing/build/classes/A.class", "a"),
                    (".gradle/x", "a"),
                ]
            ))
            .is_empty()
        );
    }

    #[test]
    fn existing_tests_settings_and_build_files_are_not() {
        for name in [
            OLD_TEST,
            "build.gradle",
            "modules/pricing/build.gradle",
            "CLAUDE.md",
            "modules/pricing/src/main/resources/application.yml",
            "modules/pricing/src/main/resources/db/V1.sql",
        ] {
            assert_eq!(forbidden(|source| tree(source, &[(name, "b")])), [name]);
            assert_eq!(forbidden(|source| fs::remove_file(source.join(name)).unwrap()), [name]);
        }
        for name in ["modules/pricing/src/main/resources/db/V2.sql", "modules/pricing/src/main/resources/.hidden", "tools/x"] {
            assert_eq!(forbidden(|source| tree(source, &[(name, "a")])), [name]);
        }
    }

    #[test]
    fn symbolic_link_is_refused_even_in_an_allowed_place() {
        let name = "modules/pricing/src/main/java/p/Link.java";
        assert_eq!(forbidden(|source| std::os::unix::fs::symlink("/etc/hosts", source.join(name)).unwrap()), [name]);
    }

    fn repository() -> PathBuf {
        let repo = folder("source-test").join("repo");
        tree(&repo, &[("a.txt", "old"), ("tools/secret", "s")]);
        crate::testing::git(&repo, &["init", "-q"]);
        commit(&repo, "first");
        tree(&repo, &[("a.txt", "new")]);
        commit(&repo, "second");
        repo
    }

    #[test]
    fn copy_has_the_commit_without_git_and_tools() {
        let repo = repository();
        let target = repo.parent().unwrap().join("copy");
        copy_source(&repo, "HEAD^", &target, &["tools".into()]).unwrap();
        assert_eq!(fs::read_to_string(target.join("a.txt")).unwrap(), "old");
        assert_eq!(files(&target).unwrap().into_keys().collect::<Vec<_>>(), ["a.txt"]);
    }

    #[test]
    fn hidden_names_folders_files_and_paths_below() {
        let repo = repository();
        tree(
            &repo,
            &[
                ("key.pem", "k"),
                ("app/config/dev.properties", "p"),
                ("app/config/prod.properties", "p"),
                ("app/key.pem", "k"),
                ("app/config-notes.txt", "n"),
            ],
        );
        commit(&repo, "more");
        let target = repo.parent().unwrap().join("copy");
        copy_source(&repo, "HEAD", &target, &["key.pem", "app/config/dev.properties", "app/conf", "tools"].map(String::from)).unwrap();
        assert_eq!(
            files(&target).unwrap().into_keys().collect::<Vec<_>>(),
            ["a.txt", "app/config-notes.txt", "app/config/prod.properties", "app/key.pem"]
        );
    }

    #[test]
    fn copy_inside_the_repository_is_refused() {
        let repo = repository();
        assert!(copy_source(&repo, "HEAD", &repo.join("inside"), &[]).is_err());
    }

    #[test]
    fn finds_added_test_classes_by_module() {
        let root = folder("fix-test");
        for side in ["base", "source"] {
            tree(&root.join(side), &[("modules/pricing/src/test/java/p/OldTest.java", "a")]);
        }
        tree(&root.join("source"), &[("modules/pricing/src/test/java/p/NewTest.java", "a")]);
        let found = added_tests(&project(), &root.join("base"), &root.join("source")).unwrap();
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            [("modules/pricing/src/test/java/p/NewTest.java".into(), (":pricing".into(), "p.NewTest".into()))]
        );
    }

    #[test]
    fn diff_can_be_applied_again() {
        let root = folder("diff-test");
        tree(&root.join("base"), &[("a.txt", "1\n2\n3\n"), ("end.txt", "끝 줄바꿈 없음")]);
        tree(&root.join("source"), &[("a.txt", "1\n둘\n3\n"), ("end.txt", "바뀜"), ("new/b.txt", "새 파일\n")]);
        let text = diff_text(&root.join("base"), &root.join("source")).unwrap();
        fs::write(root.join("x.patch"), text).unwrap();
        apply(&root.join("base"), &root.join("x.patch")).unwrap();
        assert!(changed_files(&root.join("base"), &root.join("source")).unwrap().is_empty());
    }

    fn run_folder(root: &Path, name: &str, days_ago: f64, marked: bool) -> PathBuf {
        let run = root.join(name);
        tree(&run, &[("source/build/x", "x"), ("source/A.java", "a"), ("app-after.json", "{}")]);
        if marked {
            mark_run(&run).unwrap();
            let at = SystemTime::now() - Duration::from_secs_f64(days_ago * 86400.0);
            fs::File::options().write(true).open(run.join(RUN_MARK)).unwrap().set_modified(at).unwrap();
        }
        run
    }

    #[test]
    fn copies_are_dropped_and_logs_stay() {
        let root = folder("run-test");
        let (run, outside) = (run_folder(&root, "F-01", 0.0, true), root.join("outside"));
        tree(&outside, &[("keep", "k")]);
        for link in ["link", "source/link"] {
            std::os::unix::fs::symlink(&outside, run.join(link)).unwrap();
        }
        drop_copies(&run).unwrap();
        assert!(!run.join("source").exists() && run.join("app-after.json").exists() && outside.join("keep").exists());
    }

    #[test]
    fn screens_stay_when_copies_are_dropped() {
        let run = run_folder(&folder("run-test"), "F-01", 0.0, true);
        tree(&run, &[("screens/01-after.png", "p")]);
        drop_copies(&run).unwrap();
        assert!(!run.join("source").exists() && run.join("screens/01-after.png").exists());
    }

    #[test]
    fn folder_this_tool_did_not_make_is_refused() {
        let run = run_folder(&folder("run-test"), "mine", 0.0, false);
        assert!(drop_copies(&run).is_err());
        assert!(run.join("source/A.java").exists());
    }

    #[test]
    fn only_old_runs_expire() {
        let root = folder("run-test");
        let runs = [
            run_folder(&root, "old", KEEP_DAYS + 0.1, true),
            run_folder(&root, "recent", KEEP_DAYS - 0.1, true),
            run_folder(&root, "other", 0.0, false),
        ];
        drop_expired(&root).unwrap();
        assert_eq!(runs.map(|run| run.join("source").exists()), [false, true, true]);
        drop_expired(&root.join("none")).unwrap();
    }
}
