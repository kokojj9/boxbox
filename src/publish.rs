//! 받아들인 수정을 원격에 새 브랜치로 올리고, 원격이 GitHub면 이어서 PR을 만든다. 사람이 누를 때만 한다.
//! 다른 원격이면 PR은 만들지 않고 본문만 기록에 남긴다.
//!
//! - 올리기와 PR 만들기는 단계가 따로다. 브랜치가 올라간 뒤 PR이 실패하면 다시 누를 때 PR만 만든다(github).
//!   그사이 원격의 주소가 바뀌었거나 올린 브랜치가 사라졌으면 올리기부터 다시 한다
//! - 고친 코드가 컨테이너를 쓸 수 있는 동안에는 받지 않는다. 사람이 누른 것인지 알 수 없다(docker_gate의 quiet)
//! - 올리는 것은 검사를 통과한 변경 그대로다. 고친 직후의 지문(Fixed의 digest)과 받아들일 때 남긴 변경(ACCEPTED)의 지문이 같고,
//!   만든 커밋에서 꺼낸 파일이 그 변경과 같아야 올린다
//! - 사용자의 저장소에는 아무것도 쓰지 않는다. 커밋은 임시 폴더에 따로 만든 저장소(scratch)에서 만들어 올리고, 끝나면 지운다
//! - 새 브랜치(boxbox/fix-<작업 번호>) 하나에만 올린다. 이미 있는 브랜치에 쓰지 않고, 강제로 올리지 않는다
//! - 만든 이, 시각, 글이 작업마다 정해져 있어 다시 해도 같은 커밋이다. 올린 뒤 기록하기 전에 끊겨도 브랜치와 커밋이 하나다
use crate::containers::remove_leftovers;
use crate::docker_gate::quiet;
use crate::fault::{Res, other};
use crate::fix::{APP_AFTER, APP_BEFORE, CONFIRM, FIX, FULL_TESTS, NEW_TESTS, REVIEW, SCREENS};
use crate::github::{self, GitHub, Proposal, Repository};
use crate::jobs::work_in;
use crate::journal::{Journal, Key, once, recalled};
use crate::machine::LOCK;
use crate::privacy::kinds_in;
use crate::project::Project;
use crate::source::{self, changed_files};
use crate::steps::{AppResult, Confirmed, Fixed, Judgment, Problems, Published, PullRequest, Reviewed, Screens, Verdict};
use crate::store::{Job, Kind, Status, Store};
use crate::watch::{reach, reached};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use similar::{ChangeTag, TextDiff};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

pub const PUBLISH: &str = "올리기";
pub const PULL_REQUEST: &str = "PR 만들기";
/// 받아들인 변경을 남기는 파일. 폴더가 아니라서 소스 사본을 지울 때 남는다.
const ACCEPTED: &str = "accepted.json";
const AUTHOR: &str = "Boxbox";
const EMAIL: &str = "boxbox@localhost";
/// 사용자의 git 설정 가운데 쓰는 것의 첫머리. 줄바꿈과, GitHub가 아닌 원격에 닿는 설정이다. 훅, 태그, 서명 설정은 쓰지 않는다.
const LINE_ENDINGS: [&str; 2] = ["core.autocrlf", "core.eol"];
const REACHING: [&str; 4] = ["credential.", "http.", "url.", "protocol."];
/// 본문에 이름을 적는 실패 항목과 파일의 수, 글 하나의 길이. GitHub는 65,536자를 넘는 본문을 거절한다.
const SHOWN_CHECKS: usize = 20;
const SHOWN_FILES: usize = 100;
const SHOWN_TEXT: usize = 8000;
/// 올린 브랜치가 사라졌다는 까닭. 이때는 다시 누르지 않아도 올리기부터 한 번 더 한다.
const GONE: &str = "올린 브랜치가 GitHub에 없음. 다시 누르면 올리기부터 다시 함";
/// 한 번에 하나만 올린다. 두 번 누르면 뒤의 것은 앞의 결과를 읽는다.
static ONE: Mutex<()> = Mutex::new(());

/// 저장소 기준 경로와 바뀐 뒤의 내용. 지운 파일은 None이다.
type Changes = BTreeMap<String, Option<Vec<u8>>>;

/// AI가 고치거나 더할 수 있는 파일의 변경. 실행이 사본에 남긴 파일(로그 등)은 변경이 아니다.
/// 내용은 글자이고, UTF-8이 아니면 바이트의 목록, 지운 파일이면 null이다.
fn packed(project: &Project, base: &Path, source: &Path) -> Res<String> {
    let mut items = Map::new();
    for (name, (_, new)) in changed_files(base, source)? {
        if project.may_edit(&name) || project.may_add(&name) {
            let content = String::from_utf8(new).map_or_else(|error| json!(error.into_bytes()), Value::String);
            let kept = source.join(&name).exists();
            items.insert(name, if kept { content } else { Value::Null });
        }
    }
    Ok(Value::Object(items).to_string())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 변경의 지문. 한 바이트라도 다르면 달라진다.
pub fn digest(project: &Project, base: &Path, source: &Path) -> Res<String> {
    Ok(sha256(packed(project, base, source)?.as_bytes()))
}

/// 받아들인 변경을 실행 폴더에 남긴다.
pub fn keep(project: &Project, base: &Path, source: &Path, run: &Path) -> Res<()> {
    Ok(fs::write(run.join(ACCEPTED), packed(project, base, source)?)?)
}

/// 남겨 둔 변경. 고친 직후의 지문과 다르면 검사를 통과한 것이 아니다.
fn accepted(run: &Path, fixed: &Fixed) -> Res<Changes> {
    let Ok(bytes) = fs::read(run.join(ACCEPTED)) else {
        return other("검사를 통과한 변경이 남아 있지 않음. 변경을 남기기 전에 통과한 작업은 처음부터 다시 해야 올릴 수 있음");
    };
    if fixed.digest != Some(sha256(&bytes)) {
        return other("남겨 둔 변경이 검사를 통과한 것과 다름");
    }
    let content = |value: Value| match value {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text.into_bytes())),
        bytes => serde_json::from_value(bytes).map(Some),
    };
    let items: Map<String, Value> = serde_json::from_slice(&bytes)?;
    Ok(items.into_iter().map(|(name, value)| Ok((name, content(value)?))).collect::<Result<_, serde_json::Error>>()?)
}

/// 통과한 작업의 단계 결과 가운데 본문에 쓰는 것.
struct Passed {
    attempt: usize,
    fixed: Fixed,
    before: AppResult,
    after: AppResult,
    findings: usize,
    verdicts: Vec<Verdict>,
    /// 고친 뒤 화면을 찍은 수.
    screens: usize,
}

/// 마지막 고치기의 회차와 결과. 통과한 작업이면 받아들인 것이다.
fn last_fix(journal: &dyn Journal) -> Res<(usize, Option<Fixed>)> {
    let mut last = (0, None);
    while let Some(found) = recalled(journal, Key(last.0 + 1, FIX))? {
        last = (last.0 + 1, Some(found));
    }
    Ok(last)
}

fn passed(journal: &dyn Journal) -> Res<Passed> {
    fn needed<T: TryFrom<Value, Error = crate::fault::Fault>>(journal: &dyn Journal, key: Key) -> Res<T> {
        recalled(journal, key)?.map_or_else(|| other(format!("{} 기록이 없음", key.1)), Ok)
    }
    let (attempt, Some(fixed)) = last_fix(journal)? else { return other(format!("{FIX} 기록이 없음")) };
    for step in [NEW_TESTS, FULL_TESTS] {
        if !needed::<Problems>(journal, Key(attempt, step))?.0.is_empty() {
            return other(format!("{step}를 통과한 기록이 아님"));
        }
    }
    Ok(Passed {
        attempt,
        fixed,
        before: needed(journal, Key(0, APP_BEFORE))?,
        after: needed(journal, Key(attempt, APP_AFTER))?,
        findings: needed::<Reviewed>(journal, Key(attempt, REVIEW))?.findings.len(),
        verdicts: recalled::<Confirmed>(journal, Key(attempt, CONFIRM))?.map_or(vec![], |confirmed| confirmed.verdicts),
        screens: recalled::<Screens>(journal, Key(attempt, SCREENS))?
            .map_or(0, |taken| taken.screens.iter().filter(|screen| screen.after.as_ref().is_some_and(|shot| shot.file.is_some())).count()),
    })
}

/// 커밋을 만들고 올리는 저장소를 두는 곳. 한 번에 하나만 올려 겹치지 않는다(ONE).
/// 실행 폴더에 두면 다른 작업이 시작하면서 지울 수 있다(source의 drop_expired).
fn scratch() -> PathBuf {
    std::env::temp_dir().join(format!("boxbox-publish-{}", std::process::id()))
}

/// 파일의 (모드, 객체).
type Tree = BTreeMap<String, (String, String)>;

/// 커밋을 만들고 올리는 저장소. 사용자의 저장소에서는 객체를 읽기만 한다.
/// 사용자의 저장소에서 올리면, 주소로 올려도 git이 origin/에 새 브랜치를 적는다.
struct Git<'a> {
    root: &'a Path,
    scratch: PathBuf,
    /// 커밋에 적는 시각.
    at: String,
    /// 사용자의 설정 가운데 쓰는 것. GitHub면 토큰을 얻는 설정이 더 있다.
    settings: Vec<(String, String)>,
    ssh: String,
    /// GitHub에 올릴 때의 저장소. 사용자의 로그인 정보를 쓰지 않는다.
    repository: Option<&'a Repository<'a>>,
}

impl Git<'_> {
    fn open<'a>(root: &'a Path, scratch: PathBuf, at: i64, repository: Option<&'a Repository>) -> Res<Git<'a>> {
        if scratch.exists() {
            fs::remove_dir_all(&scratch)?;
        }
        let read = |arguments: &[&str]| -> Res<String> { Ok(String::from_utf8(source::git(root, arguments)?)?) };
        let place = |name: &str| read(&["rev-parse", "--path-format=absolute", "--git-path", name]);
        let (objects, shallow) = (place("objects")?, place("shallow")?);
        let listed = read(&["config", "--list", "-z"])?;
        let rows: Vec<(&str, &str)> =
            listed.split('\0').filter(|row| !row.is_empty()).map(|row| row.split_once('\n').unwrap_or((row, "true"))).collect();
        let ssh = rows.iter().rfind(|(key, _)| *key == "core.sshcommand").map_or("ssh", |(_, command)| command);
        let ssh = format!("{ssh} -oBatchMode=yes");
        let reaching = if repository.is_some() { &[][..] } else { &REACHING };
        let used = rows.into_iter().filter(|(key, _)| LINE_ENDINGS.iter().chain(reaching).any(|group| key.starts_with(group)));
        let mut settings: Vec<(String, String)> = used.map(|(key, value)| (key.into(), value.into())).collect();
        // 파일 이름의 한글을 다시 조합하지 않고, 만드는 동안 뒤에서 정리하지 않는다.
        settings
            .extend([("core.precomposeunicode", "false"), ("maintenance.auto", "false")].map(|(key, value)| (key.into(), value.into())));
        settings.extend(repository.into_iter().flat_map(Repository::git_settings));
        let git = Git { root, scratch, at: format!("{at} +0000"), settings, ssh, repository };
        git.bytes(&["init", "--quiet", "--bare", "--template="])?;
        fs::create_dir_all(git.scratch.join("objects/info"))?;
        fs::write(git.scratch.join("objects/info/alternates"), objects)?;
        // 최근 커밋만 받은 저장소는 어디서 끊겼는지가 이 파일에 있다.
        if Path::new(shallow.trim()).exists() {
            fs::copy(shallow.trim(), git.scratch.join("shallow"))?;
        }
        Ok(git)
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new("git");
        if self.repository.is_some() {
            // ~/.netrc의 로그인, 암호를 묻는 프로그램, 요청을 적는 설정(GIT_TRACE_CURL 등)이 끼어들지 않게 한다. 까닭은 영어의 글로 나눈다.
            for (key, _) in std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("GIT_")) {
                command.env_remove(key);
            }
            command.env("HOME", &self.scratch).env("GIT_ASKPASS", "").env("LC_ALL", "C");
        }
        command.arg("-C").arg(self.root).arg("--literal-pathspecs").args(arguments).env("GIT_DIR", &self.scratch);
        command
            .env("GIT_SSH_COMMAND", &self.ssh)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", self.settings.len().to_string());
        for (at, (key, value)) in self.settings.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{at}"), key).env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
        for who in ["AUTHOR", "COMMITTER"] {
            command.env(format!("GIT_{who}_NAME"), AUTHOR).env(format!("GIT_{who}_EMAIL"), EMAIL).env(format!("GIT_{who}_DATE"), &self.at);
        }
        command
    }

    /// 원격에 닿는 명령.
    fn reach(&self, arguments: &[&str], failed: &str) -> Res<String> {
        let command = self.command(arguments);
        match self.repository {
            Some(repository) => reached(command)?.or_else(|said| other(repository.git_problem(&said))),
            None => reach(command, failed),
        }
    }

    fn bytes(&self, arguments: &[&str]) -> Res<Vec<u8>> {
        finished(self.command(arguments))
    }

    fn line(&self, arguments: &[&str]) -> Res<String> {
        Ok(String::from_utf8(self.bytes(arguments)?)?.trim().to_string())
    }

    fn tree(&self, commit: &str) -> Res<Tree> {
        let listed = String::from_utf8(self.bytes(&["ls-tree", "-r", "-z", commit])?)?;
        let row = |row: &str| {
            let (about, name) = row.split_once('\t')?;
            let mut words = about.split(' ');
            Some((name.to_string(), (words.next()?.to_string(), words.nth(1)?.to_string())))
        };
        Ok(listed.split('\0').filter_map(row).collect())
    }

    /// 꺼낼 때 내용이 바뀌고 되돌릴 수 없는 파일. LFS 같은 바깥 프로그램(filter)과 커밋 정보를 채우는 설정(export-subst)이다.
    /// 검사한 내용을 그대로 커밋하면 원래와 다른 모양이 된다.
    fn altered(&self, sha: &str, changes: &Changes) -> Res<Option<String>> {
        let source = format!("--attr-source={sha}");
        let arguments = [source.as_str(), "check-attr", "-z", "filter", "export-subst", "--"];
        let arguments: Vec<&str> = arguments.into_iter().chain(changes.keys().map(String::as_str)).collect();
        let listed = String::from_utf8(self.bytes(&arguments)?)?;
        let words: Vec<&str> = listed.split('\0').collect();
        let (rows, _) = words.as_chunks::<3>();
        Ok(rows.iter().find(|[_, _, value]| !matches!(*value, "unspecified" | "unset")).map(|[name, ..]| name.to_string()))
    }

    /// 원본 커밋 위에 변경을 얹은 커밋. 어느 브랜치에도 붙지 않는다. 꺼낼 때 바꾼 줄바꿈은 git add처럼 되돌려 넣는다.
    fn commit(&self, sha: &str, tree: &Tree, changes: &Changes, message: &str) -> Res<String> {
        let (file, list) = (self.scratch.join("content"), self.scratch.join("changes"));
        let mut rows = String::new();
        for (name, content) in changes {
            rows += &match content {
                None => format!("0 {}\t{name}\0", "0".repeat(sha.len())),
                Some(content) => {
                    fs::write(&file, content)?;
                    let blob = self.line(&[
                        &format!("--attr-source={sha}"),
                        "hash-object",
                        "-w",
                        &format!("--path={name}"),
                        &file.display().to_string(),
                    ])?;
                    format!("{} {blob}\t{name}\0", tree.get(name).map_or("100644", |(mode, _)| mode))
                }
            };
        }
        fs::write(&list, rows)?;
        self.bytes(&["read-tree", sha])?;
        let mut command = self.command(&["update-index", "-z", "--index-info"]);
        command.stdin(fs::File::open(list)?);
        finished(command)?;
        let made = self.line(&["write-tree"])?;
        self.line(&["commit-tree", &made, "-p", sha, "-m", message])
    }

    /// 새 브랜치로만 올린다. lease의 빈 값은 "원격에 이 브랜치가 없을 때만"이다.
    /// 이것이 없으면, 조회한 뒤에 누가 만든 같은 이름의 브랜치가 앞으로 옮겨질 수 있다.
    fn push(&self, url: &str, commit: &str, branch: &str) -> Res<()> {
        let name = format!("refs/heads/{branch}");
        let arguments = ["push", "--quiet", &format!("--force-with-lease={name}:"), url, &format!("{commit}:{name}")];
        self.reach(&arguments, "원격에 올리지 못함").map(|_| ())
    }

    /// 원격의 브랜치가 가리키는 커밋. 브랜치가 없으면 None.
    fn tip(&self, url: &str, branch: &str) -> Res<Option<String>> {
        let listed = self.reach(&["ls-remote", url, &format!("refs/heads/{branch}")], "원격 저장소를 조회하지 못함")?;
        Ok(listed.split_once('\t').map(|(commit, _)| commit.into()))
    }

    /// GitHub의 PR에 이 커밋이 들어 있는지. 사람이 그 위에 커밋을 더한 PR에도 들어 있다.
    fn pull_has(&self, url: &str, number: u64, commit: &str) -> Res<bool> {
        self.reach(&["fetch", "--quiet", "--no-tags", url, &format!("refs/pull/{number}/head")], "원격 저장소를 조회하지 못함")?;
        Ok(self.command(&["merge-base", "--is-ancestor", commit, "FETCH_HEAD"]).output()?.status.success())
    }

    /// 만든 커밋이 검사를 통과한 소스와 같은지. 바뀐 경로가 변경과 같고, 꺼낸 파일이 한 바이트도 다르지 않아야 한다.
    /// 검사한 사본도 커밋에서 꺼낸 것이라 같은 방법(archive)으로 꺼내 견준다.
    fn holds(&self, sha: &str, commit: &str, changes: &Changes) -> Res<bool> {
        let changed = String::from_utf8(self.bytes(&["diff-tree", "-r", "-z", "--no-renames", "--name-only", sha, commit])?)?;
        let changed: BTreeSet<&str> = changed.split('\0').filter(|name| !name.is_empty()).collect();
        if changed != changes.keys().map(String::as_str).collect() {
            return Ok(false);
        }
        let mut left: BTreeMap<&str, &Vec<u8>> =
            changes.iter().filter_map(|(name, content)| Some((name.as_str(), content.as_ref()?))).collect();
        if left.is_empty() {
            return Ok(true);
        }
        let arguments: Vec<&str> = ["archive", "--format=tar", commit].into_iter().chain(left.keys().copied()).collect();
        let archived = self.bytes(&arguments)?;
        for entry in tar::Archive::new(archived.as_slice()).entries()? {
            let mut entry = entry?;
            if !entry.header().entry_type().is_file() {
                continue;
            }
            let (name, mut content) = (entry.path()?.display().to_string(), Vec::new());
            entry.read_to_end(&mut content)?;
            if left.remove(name.as_str()) != Some(&content) {
                return Ok(false);
            }
        }
        Ok(left.is_empty())
    }
}

/// 이 맥 안에서 끝나는 git.
fn finished(mut command: Command) -> Res<Vec<u8>> {
    let done = command.output()?;
    if !done.status.success() {
        return other(format!("커밋을 만들지 못함: {}", String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(done.stdout)
}

impl Drop for Git<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

/// 커밋이 더한 줄의 개인정보나 키처럼 보이는 값. 원래 있던 줄은 보지 않는다.
fn leaks(git: &Git, before: &Tree, after: &Tree, changes: &Changes) -> Res<Vec<String>> {
    let content = |tree: &Tree, name: &str| -> Res<String> {
        let Some((_, blob)) = tree.get(name) else { return Ok(String::new()) };
        Ok(String::from_utf8_lossy(&git.bytes(&["cat-file", "blob", blob])?).into_owned())
    };
    let mut found = Vec::new();
    for name in changes.keys() {
        let (old, new) = (content(before, name)?, content(after, name)?);
        let diff = TextDiff::from_lines(&old, &new);
        let kinds: BTreeSet<&str> =
            diff.iter_all_changes().filter(|line| line.tag() == ChangeTag::Insert).flat_map(|line| kinds_in(line.value())).collect();
        found.extend(kinds.into_iter().map(|kind| format!("{name}에 {kind}처럼 보이는 값이 더해짐")));
    }
    Ok(found)
}

/// 올릴 원격의 주소. 사용자가 적은 그대로다.
fn address(project: &Project, remote: &str) -> Res<String> {
    Ok(String::from_utf8(source::git(&project.root, &["remote", "get-url", "--push", "--", remote])?)?.trim().into())
}

/// 커밋과 PR의 제목.
fn subject(job: &Job) -> String {
    format!("fix: {}", job.title)
}

/// 올리기 전에 다시 보고 올린다. 하나라도 걸리면 올리지 않고 까닭을 준다. repository가 있으면 GitHub다.
fn upload(store: &Store, job: &Job, project: &Project, url: &str, repository: Option<&Repository>, run: &Path) -> Res<Published> {
    let passed = passed(&store.journal(job.id))?;
    let changes = accepted(run, &passed.fixed)?;
    if let Some(name) = changes.keys().find(|name| project.hidden.iter().any(|hidden| Path::new(name).starts_with(hidden))) {
        return other(format!("AI에게 보이지 않은 자리의 파일을 바꿈: {name}"));
    }
    let target = project.target_branch.as_str();
    if target.is_empty() {
        return other("대상 브랜치가 정해지지 않음(project.json의 target_branch)");
    }
    let (sha, branch) = (job.detail["sha"].as_str().unwrap_or_default(), format!("boxbox/fix-{}", job.id));
    if let Some(repository) = repository {
        repository.token()?;
    }
    let git = Git::open(&project.root, scratch(), job.finished.unwrap_or(job.created), repository)?;
    let name = |branch: &str| format!("refs/heads/{branch}");
    let listed = git.reach(&["ls-remote", url, &name(target), &name(&branch)], "원격 저장소를 조회하지 못함")?;
    let there: BTreeMap<&str, &str> = listed.lines().filter_map(|line| line.split_once('\t')).map(|(sha, name)| (name, sha)).collect();
    let Some(tip) = there.get(name(target).as_str()) else { return other(format!("원격에 {target} 브랜치가 없음")) };
    git.reach(&["fetch", "--quiet", "--no-tags", url, &name(target)], "원격 저장소를 조회하지 못함")?;
    let counted = git.line(&["rev-list", "--left-right", "--count", &format!("{sha}...{tip}")])?;
    let (ahead, behind) = counted.split_once('\t').unwrap_or_default();
    if ahead != "0" {
        return other(format!("원본 커밋이 원격의 {target}에 없음. 올리면 다른 커밋 {ahead}개가 함께 올라감"));
    }
    let behind: u64 = behind.parse().unwrap_or_default();
    if let Some(name) = git.altered(sha, &changes)? {
        return other(format!("git이 꺼낼 때 내용을 바꾸는 파일이라 검사한 그대로 커밋할 수 없음(.gitattributes): {name}"));
    }
    let tree = git.tree(sha)?;
    let message = format!("{}\n\nBoxbox 작업 {}번. 원본 커밋 {sha}", subject(job), job.id);
    let commit = git.commit(sha, &tree, &changes, &message)?;
    if !git.holds(sha, &commit, &changes)? {
        return other("만든 커밋이 검사를 통과한 소스와 다름");
    }
    let found = leaks(&git, &tree, &git.tree(&commit)?, &changes)?;
    if !found.is_empty() {
        return other(found.join(", "));
    }
    let body = body(job, &passed, &changes, &tree, target, behind);
    if let Some(kind) = kinds_in(&format!("{message}\n{body}")).first() {
        return other(format!("커밋 메시지나 PR 본문에 {kind}처럼 보이는 글자가 있음"));
    }
    match there.get(name(&branch).as_str()) {
        // 올린 뒤 기록하기 전에 끊겼다.
        Some(found) if *found == commit => {}
        Some(_) => return other(format!("원격에 이름이 같은 브랜치 {branch}가 있고 내용이 다름")),
        None => {
            git.push(url, &commit, &branch)?;
        }
    }
    let repository = repository.map(|repository| repository.name.clone());
    Ok(Published { repository, branch, commit, target: target.into(), behind, body, problem: None })
}

/// 앞서 실패한 단계면 다시 하게 한다.
fn reopen(journal: &mut dyn Journal, key: Key) -> Res<()> {
    if journal.recall(key)?.is_some_and(|value| value["problem"].is_string()) {
        journal.begin(key)?;
    }
    Ok(())
}

/// 이 작업의 PR. 없으면 만든다. 올린 커밋이 든 PR만 이 작업의 것이다. 작업 번호를 따로 매기는 다른 맥도 같은 이름의 브랜치를 쓴다.
fn pull_request(job: &Job, project: &Project, repository: &Repository, up: &Published) -> Res<PullRequest> {
    let token = repository.token()?;
    let pulls = repository.pulls(&token, &up.branch)?;
    let (git, url) = (Git::open(&project.root, scratch(), job.created, Some(repository))?, repository.url());
    for (head, found) in pulls {
        if head == up.commit || git.pull_has(&url, found.number, &up.commit)? {
            return Ok(found);
        }
    }
    match git.tip(&url, &up.branch)? {
        None => other(GONE),
        Some(tip) if tip == up.commit => {
            repository.propose(&token, &Proposal { branch: &up.branch, target: &up.target, title: &subject(job), body: &up.body })
        }
        Some(_) => other(format!(
            "GitHub의 브랜치 {}가 올린 커밋과 다름. 덮지 않았고 PR도 만들지 않음. GitHub에서 그 브랜치를 지우거나 이름을 바꾸고 다시 누르면 됨",
            up.branch
        )),
    }
}

/// 같은 저장소인지. 이름이 없는 것은 GitHub가 아닌 원격이다. GitHub는 대소문자를 가리지 않는다.
fn same(one: Option<&str>, other: Option<&str>) -> bool {
    one.map(str::to_lowercase) == other.map(str::to_lowercase)
}

/// 사람이 누른 올리기. 하지 못했으면 까닭을 그 단계의 기록에 남기고 오류로 알린다. 다시 누르면 하지 못한 단계부터 다시 해 본다.
pub fn publish(store: &Store, runs: &Path, github: &GitHub, id: i64) -> Res<i64> {
    // 앞의 올리기를 기다리기 전에, 요청이 온 때의 상태로 본다. 기다리는 사이에 테스트가 끝날 수 있다.
    quiet(&runs.with_file_name(LOCK), remove_leftovers)?;
    let job = store.job(id)?;
    if job.kind != Kind::Fix || job.status != Status::Done {
        return other("통과한 수정 작업만 올릴 수 있습니다");
    }
    let project = Project::load(&job.project_file)?;
    let Some(remote) = &project.publish_remote else {
        return other("올릴 원격이 정해지지 않았습니다(project.json의 publish_remote)");
    };
    let place = address(&project, remote).and_then(|url| {
        let repository = github::name_of(&url)?.map(|name| Repository { github, name });
        Ok((repository.as_ref().map_or(url, Repository::url), repository))
    });
    let _one = ONE.lock().unwrap_or_else(|broken| broken.into_inner());
    let mut journal = store.journal(id);
    let attempt = last_fix(&journal)?.0;
    let (going_up, pulling) = (Key(attempt, PUBLISH), Key(attempt, PULL_REQUEST));
    if recalled::<PullRequest>(&journal, pulling)?.is_some_and(|made| made.problem.is_none()) {
        return Ok(id);
    }
    // 다른 저장소에 올린 기록이면 지금 원격에는 브랜치가 없다.
    let elsewhere = |up: &Published| {
        let now = place.as_ref().map(|(_, repository)| repository.as_ref().map(|repository| repository.name.as_str()));
        now.is_ok_and(|now| !same(up.repository.as_deref(), now))
    };
    if recalled::<Published>(&journal, going_up)?.is_some_and(|up| up.problem.is_some() || elsewhere(&up)) {
        journal.begin(going_up)?;
    }
    let mut again = false;
    loop {
        let up = once(&mut journal, going_up, || {
            let place = place.as_ref().map_err(Clone::clone);
            let done = place.and_then(|(url, repository)| upload(store, &job, &project, url, repository.as_ref(), &work_in(runs, id)));
            Ok(done.unwrap_or_else(|error| Published { problem: Some(error.to_string()), ..Default::default() }))
        })?;
        if let Some(problem) = up.problem {
            return other(problem);
        }
        let (_, Some(repository)) = place.as_ref().map_err(Clone::clone)? else { return Ok(id) };
        reopen(&mut journal, pulling)?;
        let made = once(&mut journal, pulling, || {
            let done = pull_request(&job, &project, repository, &up);
            Ok(done.unwrap_or_else(|error| PullRequest { problem: Some(error.to_string()), ..Default::default() }))
        })?;
        let Some(problem) = made.problem else { return Ok(id) };
        if again || problem != GONE {
            return other(problem);
        }
        again = true;
        journal.begin(going_up)?;
    }
}

/// 올리기 단추를 보일지. 올릴 원격을 적은 프로젝트의 통과한 수정 가운데, 아직 올리지 않았거나, GitHub에 올리고 PR이 없거나,
/// 올린 뒤 원격의 주소가 바뀐 것이다.
pub fn offered(job: &Job, steps: &[Value]) -> bool {
    let value =
        |name: &str, key: &str| steps.iter().find(|step| step["name"] == name && !step["value"][key].is_null()).map(|step| &step["value"]);
    if job.kind != Kind::Fix || job.status != Status::Done || value(PULL_REQUEST, "number").is_some() {
        return false;
    }
    let Ok(project) = Project::load(&job.project_file) else { return false };
    let Some(remote) = &project.publish_remote else { return false };
    let Some(up) = value(PUBLISH, "commit") else { return true };
    let now = address(&project, remote).and_then(|url| github::name_of(&url));
    now.is_ok_and(|now| now.is_some() || up["repository"].is_string())
}

/// 글이 본문의 모양을 바꾸거나 GitHub에서 사람을 부르지 않게, 안의 것보다 긴 울타리에 넣는다. 길면 뒤를 줄인다.
fn fenced(text: &str) -> String {
    let (text, more) = match text.char_indices().nth(SHOWN_TEXT) {
        Some((end, _)) => (&text[..end], "\n\n뒤를 줄임. 전체는 Boxbox의 작업 화면에 있음"),
        None => (text, ""),
    };
    let longest = text.split(|letter| letter != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{}\n{fence}{more}", text.trim_end())
}

fn origin(job: &Job) -> String {
    let origin = job.origin();
    let first = match origin["route"].as_str() {
        Some("watch") => format!("원격 {}의 새 커밋 자동 확인", origin["branch"].as_str().unwrap_or_default()),
        Some("check") => format!("확인 작업 {}번의 실패에서 넘김", origin["job"]),
        Some("screen") => "사람이 화면에서 등록".into(),
        _ => "사람이 등록".into(),
    };
    if origin["again"].is_null() { first } else { format!("{first}, 작업 {}번을 다시 실행", origin["again"]) }
}

/// 항목의 이름. 많으면 앞의 것만 쓴다.
fn listed(ids: &[&str]) -> String {
    let shown: Vec<String> = ids.iter().take(SHOWN_CHECKS).map(|id| format!("`{id}`")).collect();
    let more = if ids.len() > SHOWN_CHECKS { format!(" 외 {}개", ids.len() - SHOWN_CHECKS) } else { String::new() };
    shown.join(", ") + &more
}

/// 증상. 확인 작업에서 넘긴 것은 화면이 검사의 기대값과 예외의 글로 채운 것이라, 실패한 항목의 이름만 쓴다.
fn symptom(job: &Job) -> String {
    let origin = job.origin();
    if origin["route"] != "check" {
        return fenced(job.detail["symptom"].as_str().unwrap_or_default());
    }
    let failed = job.detail["received"]["failed"].as_array();
    let ids: Vec<&str> = failed.into_iter().flatten().filter_map(|check| check["id"].as_str()).collect();
    let what = if ids.is_empty() { "이 도중에 멈춤".into() } else { format!("에서 실패한 항목: {}", listed(&ids)) };
    format!("확인 작업 {}번{what}. 자세한 내용은 Boxbox의 작업 화면에 있음", origin["job"])
}

/// PR 본문. 정해 둔 값만 골라 쓴다. 검사의 기대값과 실제 값, 로그와 예외의 글, 비공개 검사는 넣지 않는다.
fn body(job: &Job, passed: &Passed, changes: &Changes, tree: &Tree, target: &str, behind: u64) -> String {
    let mut files: Vec<String> = (changes.iter().take(SHOWN_FILES))
        .map(|(name, content)| {
            let what = if content.is_none() {
                "삭제"
            } else if tree.contains_key(name) {
                "수정"
            } else {
                "추가"
            };
            format!("- `{name}` {what}")
        })
        .collect();
    if changes.len() > SHOWN_FILES {
        files.push(format!("- 외 {}개", changes.len() - SHOWN_FILES));
    }
    let counts = |result: &AppResult| format!("{}개 통과, {}개 실패", result.passed, result.failed.len());
    let still: BTreeSet<&str> = passed.after.failed.iter().map(|check| check.id.as_str()).collect();
    let gone: Vec<&str> = passed.before.failed.iter().map(|check| check.id.as_str()).filter(|id| !still.contains(id)).collect();
    let mut notes = Vec::new();
    if !gone.is_empty() {
        notes.push(format!("- 고친 뒤 사라진 앱 실행 확인의 실패: {}", listed(&gone)));
    }
    let wrong = passed.verdicts.iter().filter(|verdict| verdict.verdict == Judgment::NotReal).count();
    notes.push(match passed.findings {
        0 => "- 다른 AI의 검토: 지적 없음".into(),
        found => format!("- 다른 AI의 검토: 지적 {found}건, 다시 확인해 틀린 지적으로 판정 {wrong}건"),
    });
    if passed.screens > 0 {
        notes.push(format!("- 화면 캡처: {}개. Boxbox의 작업 화면에서 볼 수 있음", passed.screens));
    }
    let ahead = match behind {
        0 => "원본 커밋과 같음".into(),
        behind => format!("원본 커밋보다 {behind}개 커밋 앞서 있음. 앞선 커밋과 합친 상태는 검사하지 않음"),
    };
    let mut parts = vec![
        "## 증상".into(),
        symptom(job),
        "## 출처와 기준".into(),
        [
            format!("- 출처: {}", origin(job)),
            format!("- 원본 커밋: {}", job.detail["sha"].as_str().unwrap_or_default()),
            format!("- 대상 브랜치: `{target}`. {ahead}"),
            format!("- Boxbox 작업 {}번, 고친 횟수 {}번", job.id, passed.attempt),
        ]
        .join("\n"),
        "## 바뀐 파일".into(),
        files.join("\n"),
        "## 검사 결과".into(),
        [
            "| 검사 | 고치기 전 | 고친 뒤 |".into(),
            "|---|---|---|".into(),
            "| 새 테스트 | 단언으로 실패하는 테스트 있음 | 모두 통과 |".into(),
            format!("| 앱 실행 확인 | {} | {} |", counts(&passed.before), counts(&passed.after)),
            "| 전체 테스트 | 견주는 기준 | 새로 실패한 테스트 없음 |".into(),
        ]
        .join("\n"),
        notes.join("\n"),
        "## AI의 설명".into(),
        "AI가 쓴 글이며 검사로 확인한 내용이 아님".into(),
    ];
    for (title, text) in [("원인", &passed.fixed.cause), ("바뀐 동작", &passed.fixed.change)] {
        if !text.is_empty() {
            parts.extend([format!("### {title}"), fenced(text)]);
        }
    }
    if !passed.verdicts.is_empty() {
        let told: Vec<String> =
            passed.verdicts.iter().map(|verdict| format!("지적: {}\n판정: {}", verdict.problem, verdict.reason)).collect();
        parts.extend(["### 검토의 지적과 판정".into(), fenced(&told.join("\n\n"))]);
    }
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fix::GRADE;
    use crate::github::tests::{Mock, Reply, Seen};
    use crate::jobs::add;
    use crate::jobs::tests::pass;
    use crate::session::Session;
    use crate::source::{copy_source, copy_tree, files, git};
    use crate::testing::{commit, folder, git as run_git, tree};
    use crate::web::tests::{get, post, post_with, read};
    use std::collections::BTreeMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    const RULE: &str = "modules/a/src/main/java/p/Rule.java";
    const NEW_TEST: &str = "modules/a/src/test/java/p/RuleTest.java";
    const OLD: &str = "modules/a/src/main/resources/old.txt";
    const SCRIPT: &str = "modules/a/src/main/resources/run.sh";
    const HIDDEN: &str = "modules/a/src/main/resources/hidden.txt";
    const SETTINGS: &str = r#"{"name": "shop", "publish_remote": "origin", "editable": "modules/[^/]+/src/main/(java|resources)/",
        "addable": "modules/[^/]+/src/test/java/.+\\.java$", "module": "modules/(?P<module>[^/]+)/",
        "hidden": ["tools", "modules/a/src/main/resources/hidden.txt"], "dependencies": [], "docker_images": [],
        "app_check": "x.py", "guide": "guide.md", "target_branch": "develop", "required_checks": []}"#;

    /// 사용자의 저장소(local), bare 원격(remote), 기록 폴더(state).
    struct Shop {
        state: PathBuf,
        store: Store,
        remote: PathBuf,
        local: PathBuf,
        github: GitHub,
    }

    fn shop() -> Shop {
        let (local, remote, state) =
            (folder("publish-local").join("repo"), folder("publish-remote").join("shop.git"), folder("publish-state"));
        tree(
            &local,
            &[
                ("gradlew", "exit 0\n"),
                (RULE, "class Rule {}\n"),
                (OLD, "old\n"),
                (SCRIPT, "echo 1\n"),
                (HIDDEN, "숨김\n"),
                ("tools/guide.md", "g"),
                ("tools/project.json", SETTINGS),
            ],
        );
        let script = local.join(SCRIPT);
        fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        run_git(&local, &["init", "-q", "-b", "develop"]);
        commit(&local, "처음");
        run_git(&local, &["clone", "-q", "--bare", local.to_str().unwrap(), remote.to_str().unwrap()]);
        run_git(&remote, &["branch", "main"]);
        run_git(&local, &["remote", "add", "origin", remote.to_str().unwrap()]);
        run_git(&local, &["fetch", "-q", "origin"]);
        let store = Store::open(&state).unwrap();
        Shop { state, store, remote, local, github: GitHub::nowhere() }
    }

    /// 원격의 주소가 GitHub인 저장소. 받는 것은 mock 서버이고, 브랜치는 그 뒤의 bare 저장소(remote)에 생긴다.
    /// 이 저장소에서 origin으로 push나 fetch를 하면 실제 GitHub에 닿는다. 테스트는 하지 않는다.
    fn on_github() -> (Shop, Mock) {
        let mut shop = shop();
        let mock = Mock::start(&shop.remote);
        run_git(&shop.local, &["remote", "set-url", "origin", "https://github.com/shop/shop.git"]);
        shop.github = mock.github.clone();
        (shop, mock)
    }

    impl Shop {
        fn settings(&self) -> PathBuf {
            self.local.join("tools/project.json")
        }

        fn run(&self, id: i64) -> PathBuf {
            work_in(&self.state.join("runs"), id)
        }

        /// 작업 폴더와 캐시가 임시 폴더인 프로젝트.
        fn project(&self) -> Project {
            Project { name: folder("publish-cache").display().to_string(), ..Project::load(&self.settings()).unwrap() }
        }

        fn added(&self) -> i64 {
            add(&self.store, &self.settings(), Kind::Fix, "HEAD", "", "검색이 500을 낸다", None).unwrap()
        }

        /// 통과한 수정 작업과, 검사를 통과한 소스를 따로 남긴 것.
        fn passed(&self, change: impl Fn(&Path)) -> (i64, PathBuf) {
            self.passed_then(change, |_| {})
        }

        /// later는 고친 뒤 검사가 도는 동안 소스에 생긴 일이다.
        fn passed_then(&self, change: impl Fn(&Path), later: impl Fn(&Path)) -> (i64, PathBuf) {
            let id = self.added();
            (id, self.pass(id, change, later))
        }

        fn pass(&self, id: i64, change: impl Fn(&Path), later: impl Fn(&Path)) -> PathBuf {
            let (project, run) = (self.project(), self.run(id));
            let session = Session::open(&project, self.store.job(id).unwrap().detail, &run, &run).unwrap();
            change(&session.source);
            self.record(
                id,
                1,
                FIX,
                &json!({"blocked": "", "cause": "AI가 쓴 원인", "change": "AI가 쓴 변경", "tests": [], "cost_usd": 0.1,
                "forbidden": [], "changed": true, "digest": digest(&project, &session.base, &session.source).unwrap()}),
            );
            let failed = json!([{"id": "user.search", "expected": "기대값-원문", "actual": "실제값-원문", "reproduce": "재현-원문",
                "error": {"message": "예외-원문", "log": {"path": "로그-경로"}}}, {"id": "user.old"}]);
            self.record(id, 1, NEW_TESTS, &json!([]));
            self.record(id, 0, APP_BEFORE, &json!({"verdict": "fail", "passed": 745, "failed": failed, "completed": true}));
            self.record(id, 1, APP_AFTER, &json!({"verdict": "fail", "passed": 746, "failed": [{"id": "user.old"}], "completed": true}));
            self.record(id, 1, REVIEW, &json!({"findings": [{"file": "Rule.java", "problem": "AI의 지적", "scenario": "s"}]}));
            self.record(id, 1, CONFIRM, &json!({"verdicts": [{"problem": "AI의 지적", "verdict": "not_real", "reason": "AI의 판정"}]}));
            self.record(id, 1, FULL_TESTS, &json!([]));
            self.record(id, 1, GRADE, &json!({"check": "비공개-검사"}));
            later(&session.source);
            let tested = folder("publish-tested").join("source");
            copy_tree(&session.source, &tested).unwrap();
            pass(&self.store, id, &project, &run);
            assert!(!run.join("source").exists());
            tested
        }

        /// 사용자의 저장소와 원격의 대상 브랜치에 커밋을 더한다.
        fn base(&self, files: &[(&str, &str)]) {
            tree(&self.local, files);
            commit(&self.local, "더함");
            run_git(&self.local, &["push", "-q", "origin", "develop"]);
        }

        fn record(&self, id: i64, attempt: usize, step: &str, value: &Value) {
            let mut journal = self.store.journal(id);
            journal.begin(Key(attempt, step)).unwrap();
            journal.record(Key(attempt, step), value).unwrap();
        }

        fn press(&self, id: i64) -> (u16, Value) {
            press(&self.state, &self.github, id)
        }

        fn shown(&self, id: i64) -> Value {
            read(get(&self.state, &format!("/api/jobs/{id}"))).1
        }

        /// 작업에 남은 단계의 값.
        fn value(&self, id: i64, name: &str) -> Value {
            let steps = self.shown(id)["steps"].as_array().unwrap().clone();
            steps.into_iter().find(|step| step["name"] == name).map_or(Value::Null, |step| step["value"].clone())
        }

        /// 올리기 단계의 값.
        fn recorded(&self, id: i64) -> Value {
            self.value(id, PUBLISH)
        }

        /// PR 만들기 단계의 값.
        fn pull(&self, id: i64) -> Value {
            self.value(id, PULL_REQUEST)
        }

        /// 브랜치는 올라갔는데 PR이 없고, 까닭이 이것이다. 답, 기록, 화면의 응답에 같은 글이 남고 다시 누를 수 있다.
        fn pull_failed(&self, id: i64, why: &str) {
            let (status, answer) = self.press(id);
            assert_eq!(status, 400, "{answer}");
            assert!(answer["message"].as_str().unwrap().contains(why), "{why}: {answer}");
            assert_eq!(self.pull(id), json!({"problem": answer["message"]}));
            assert_eq!(self.recorded(id)["commit"], self.refs()[&format!("refs/heads/boxbox/fix-{id}")]);
            assert_eq!(self.shown(id)["publishable"], true);
        }

        /// 기록 폴더의 모든 파일과 화면의 응답에 이 글이 없다.
        fn holds_none_of(&self, id: i64, words: &[&str]) {
            let mut kept = contents(&self.state);
            kept.insert("화면의 응답".into(), self.shown(id).to_string().into_bytes());
            for (name, bytes) in kept {
                let text = String::from_utf8_lossy(&bytes);
                assert!(!words.iter().any(|word| text.contains(word)), "{name}에 토큰이나 응답의 글이 있음");
            }
        }

        /// 원격의 모든 브랜치와 태그, 그 커밋.
        fn refs(&self) -> BTreeMap<String, String> {
            let text = String::from_utf8(
                git(&self.remote, &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads", "refs/tags"]).unwrap(),
            )
            .unwrap();
            text.lines().map(|line| line.split_once(' ').unwrap()).map(|(name, sha)| (name.into(), sha.into())).collect()
        }

        /// 눌러도 올라가지 않고, 원격이 그대로이고, 까닭에 이 글이 있다.
        fn refused(&self, id: i64, why: &str) -> Value {
            let before = self.refs();
            let (status, answer) = self.press(id);
            assert_eq!(status, 400, "{answer}");
            assert!(answer["message"].as_str().unwrap().contains(why), "{answer}");
            assert_eq!(self.refs(), before);
            answer["message"].clone()
        }

        /// refused와 같고, 작업의 기록에도 까닭이 남는다.
        fn refused_and_kept(&self, id: i64, why: &str) {
            let message = self.refused(id, why);
            assert_eq!(self.recorded(id), json!({"problem": message}));
            assert_eq!(self.shown(id)["status"], "done");
        }
    }

    fn press(state: &Path, github: &GitHub, id: i64) -> (u16, Value) {
        post_with(state, github, &format!("/api/jobs/{id}/publish"), &json!({}))
    }

    fn rule(source: &Path) {
        tree(source, &[(RULE, "class Rule { int a; }\n"), (NEW_TEST, "class RuleTest {}\n")]);
    }

    /// 원격의 from 위에 다른 사람의 커밋 하나를 얹어 브랜치 to에 둔다. 그 커밋을 준다.
    fn commit_on(remote: &Path, from: &str, to: &str) -> String {
        let here = folder("publish-person").join("repo");
        run_git(remote, &["clone", "-q", "--branch", from, remote.to_str().unwrap(), here.to_str().unwrap()]);
        tree(&here, &[("person.txt", "사람이 더함")]);
        commit(&here, "사람의 커밋");
        run_git(&here, &["push", "-q", "origin", &format!("+HEAD:refs/heads/{to}")]);
        String::from_utf8(git(&here, &["rev-parse", "HEAD"]).unwrap()).unwrap().trim().into()
    }

    fn contents(root: &Path) -> BTreeMap<String, Vec<u8>> {
        files(root).unwrap().into_iter().map(|(name, path)| (name, fs::read(path).unwrap_or_default())).collect()
    }

    /// 글 파일, CRLF, 끝 줄바꿈이 없는 파일, UTF-8이 아닌 파일, 지운 파일, 실행 파일이 모두 검사한 그대로 올라간다.
    #[test]
    fn accepted_fix_goes_up_as_a_new_branch_with_the_tested_source() {
        let shop = shop();
        let (id, tested) = shop.passed(|source| {
            rule(source);
            tree(source, &[("modules/a/src/main/java/p/Crlf.java", "class Crlf {\r\n}\r\n끝 줄바꿈 없음"), (SCRIPT, "echo 2\n")]);
            fs::write(source.join("modules/a/src/main/resources/raw.bin"), [0xff, 0xfe, 0, 10, 13, 10]).unwrap();
            fs::remove_file(source.join(OLD)).unwrap();
        });
        assert_eq!(shop.shown(id)["publishable"], true);
        let before = shop.refs();
        let (status, answer) = shop.press(id);
        assert_eq!((status, &answer), (200, &json!({"id": id})));
        let (mut after, name) = (shop.refs(), format!("refs/heads/boxbox/fix-{id}"));
        let made = after.remove(&name).expect("새 브랜치");
        assert_eq!(after, before);
        let show =
            |format: &str| String::from_utf8(git(&shop.remote, &["show", "-s", &format!("--format={format}"), &made]).unwrap()).unwrap();
        assert_eq!(show("%P").trim(), shop.store.job(id).unwrap().detail["sha"]);
        assert_eq!(show("%an <%ae>, %cn <%ce>").trim(), "Boxbox <boxbox@localhost>, Boxbox <boxbox@localhost>");
        assert!(show("%s").contains("검색이 500을 낸다"), "{}", show("%B"));
        let up = folder("publish-up").join("source");
        copy_source(&shop.remote, &made, &up, &shop.project().hidden).unwrap();
        assert_eq!(contents(&up), contents(&tested));
        assert_eq!(git(&shop.remote, &["show", &format!("{made}:{HIDDEN}")]).unwrap(), "숨김\n".as_bytes());
        let mode = git(&shop.remote, &["ls-tree", &made, SCRIPT]).unwrap();
        assert!(mode.starts_with(b"100755"), "{}", String::from_utf8_lossy(&mode));
        let saved = shop.recorded(id);
        assert_eq!(
            (&saved["branch"], &saved["commit"], &saved["target"]),
            (&json!(format!("boxbox/fix-{id}")), &json!(made), &json!("develop"))
        );
        assert_eq!(shop.shown(id)["publishable"], false);
        assert!(!shop.shown(id)["steps"].as_array().unwrap().iter().any(|step| step["name"] == PULL_REQUEST));
        let folders = fs::read_dir(shop.run(id)).unwrap().flatten().filter(|entry| entry.path().is_dir()).count();
        assert_eq!(folders, 0);
    }

    #[test]
    fn project_without_a_remote_has_no_button_and_is_refused() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        fs::write(shop.settings(), SETTINGS.replace(r#""publish_remote": "origin", "#, "")).unwrap();
        assert_eq!(shop.shown(id)["publishable"], false);
        shop.refused(id, "올릴 원격");
        assert_eq!(shop.recorded(id), Value::Null);
    }

    #[test]
    fn only_a_passed_fix_goes_up() {
        let shop = shop();
        let check = add(&shop.store, &shop.settings(), Kind::Check, "HEAD", "", "", None).unwrap();
        shop.store.finish(check, Status::Done, &[], None).unwrap();
        for status in [Status::Stopped, Status::Paused, Status::Running, Status::Waiting] {
            let (id, _) = shop.passed(rule);
            shop.store.finish(id, status, &["까닭".into()], None).unwrap();
            assert_eq!(shop.shown(id)["publishable"], false);
            shop.refused(id, "통과한 수정 작업");
        }
        assert_eq!(shop.shown(check)["publishable"], false);
        shop.refused(check, "통과한 수정 작업");
    }

    /// 남겨 둔 변경이 한 글자라도 바뀌었거나, 검사가 도는 동안 소스가 바뀌었으면 올리지 않는다.
    #[test]
    fn change_that_is_not_the_tested_one_is_refused() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        let file = shop.run(id).join(ACCEPTED);
        let text = fs::read_to_string(&file).unwrap();
        fs::write(&file, text.replace("int a", "int b")).unwrap();
        shop.refused_and_kept(id, "검사를 통과한 것과 다름");
        let (id, _) = shop.passed_then(rule, |source| tree(source, &[(RULE, "class Rule { int tests_wrote_this; }\n")]));
        shop.refused_and_kept(id, "검사를 통과한 것과 다름");
        // 실행이 남긴 로그는 변경이 아니다.
        let (id, _) = shop.passed_then(rule, |source| tree(source, &[("modules/a/logs/app.log", "started")]));
        assert_eq!(shop.press(id).0, 200);
        assert!(git(&shop.remote, &["cat-file", "-e", &format!("boxbox/fix-{id}:modules/a/logs/app.log")]).is_err());
    }

    /// 변경을 남기기 전에 통과한 작업은 까닭을 알려 준다.
    #[test]
    fn fix_that_passed_before_changes_were_kept_tells_why() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        fs::remove_file(shop.run(id).join(ACCEPTED)).unwrap();
        shop.refused_and_kept(id, "남아 있지 않음");
    }

    #[test]
    fn personal_or_secret_values_in_the_change_are_refused() {
        let shop = shop();
        for line in ["// kim@example.com", "++count; // 010-1234-5678", "String apiKey = \"abcdefgh1234\";"] {
            let (id, _) = shop.passed(|source| tree(source, &[(RULE, &format!("class Rule {{}}\n{line}\n")), (NEW_TEST, "t")]));
            shop.refused_and_kept(id, "처럼 보이는 값");
        }
        let (id, _) = shop.passed(|source| tree(source, &[(RULE, "a"), ("modules/a/src/main/resources/kim@example.com.txt", "t")]));
        shop.refused_and_kept(id, "처럼 보이는 글자");
    }

    /// AI에게 보이지 않은 파일은 검사한 소스에 없다. 같은 자리에 만든 파일이 원래 파일을 덮지 않는다.
    #[test]
    fn file_hidden_from_the_ai_is_not_overwritten() {
        let shop = shop();
        let (id, _) = shop.passed(|source| tree(source, &[(HIDDEN, "덮어씀")]));
        shop.refused_and_kept(id, HIDDEN);
    }

    #[test]
    fn different_branch_of_the_same_name_is_left_alone() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        run_git(&shop.remote, &["branch", &format!("boxbox/fix-{id}"), "develop"]);
        shop.refused_and_kept(id, "내용이 다름");
    }

    /// 원본 커밋이 원격의 대상 브랜치에 없으면, 올릴 때 사용자가 아직 올리지 않은 커밋이 함께 올라간다.
    #[test]
    fn commits_the_person_has_not_pushed_do_not_go_up() {
        let shop = shop();
        tree(&shop.local, &[("note.txt", "아직 올리지 않음")]);
        commit(&shop.local, "내 커밋");
        let (id, _) = shop.passed(rule);
        shop.refused_and_kept(id, "develop에 없음");
    }

    /// 줄바꿈을 바꾸어 꺼내는 파일은 원래 줄바꿈으로 커밋한다. 고친 줄만 바뀐다.
    #[test]
    fn line_endings_changed_by_git_are_put_back() {
        let shop = shop();
        let script = "modules/a/src/main/resources/run.bat";
        shop.base(&[(".gitattributes", "*.bat text eol=crlf\n"), (script, "rem kim@example.com\necho 1\necho 2\n")]);
        let (id, tested) = shop.passed(|source| {
            assert_eq!(fs::read(source.join(script)).unwrap(), b"rem kim@example.com\r\necho 1\r\necho 2\r\n");
            tree(source, &[(script, "rem kim@example.com\r\necho 1\r\necho 3\r\n")]);
        });
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        let branch = format!("boxbox/fix-{id}");
        assert_eq!(git(&shop.remote, &["show", &format!("{branch}:{script}")]).unwrap(), b"rem kim@example.com\necho 1\necho 3\n");
        let up = folder("publish-up").join("source");
        copy_source(&shop.remote, &branch, &up, &shop.project().hidden).unwrap();
        assert_eq!(contents(&up), contents(&tested));
    }

    /// 바깥 프로그램이 바꾸어 꺼내는 파일(LFS 등)은 검사한 내용에서 원래 모양을 알 수 없다.
    #[test]
    fn file_changed_by_a_git_filter_is_refused() {
        let shop = shop();
        shop.base(&[(".gitattributes", "*.big filter=custom\n"), ("modules/a/src/main/resources/a.big", "1\n")]);
        let (id, _) = shop.passed(|source| tree(source, &[("modules/a/src/main/resources/a.big", "2\n")]));
        shop.refused_and_kept(id, "a.big");
    }

    #[test]
    fn shallow_clone_can_publish() {
        let mut shop = shop();
        shop.base(&[("b.txt", "b")]);
        let local = folder("publish-shallow").join("repo");
        let url = format!("file://{}", shop.remote.display());
        run_git(&shop.local, &["clone", "-q", "--depth", "1", "--branch", "develop", &url, local.to_str().unwrap()]);
        shop.base(&[("c.txt", "c")]);
        shop.local = local;
        let (id, _) = shop.passed(rule);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert_eq!(shop.recorded(id)["behind"], 1);
    }

    /// 조회한 뒤에 누가 같은 이름의 브랜치를 만들어도, 앞으로 옮길 수 있는 커밋이라도 그 브랜치에 쓰지 않는다.
    #[test]
    fn branch_made_in_between_is_not_moved() {
        let shop = shop();
        run_git(&shop.local, &["branch", "boxbox/fix-9", "develop"]);
        run_git(&shop.local, &["push", "-q", "origin", "boxbox/fix-9"]);
        tree(&shop.local, &[("b.txt", "b")]);
        commit(&shop.local, "둘째");
        let made = String::from_utf8(git(&shop.local, &["rev-parse", "HEAD"]).unwrap()).unwrap();
        let before = shop.refs();
        let repository = Git::open(&shop.local, folder("publish-scratch").join("git"), 0, None).unwrap();
        assert!(repository.push(shop.remote.to_str().unwrap(), made.trim(), "boxbox/fix-9").is_err());
        assert_eq!(shop.refs(), before);
        repository.push(shop.remote.to_str().unwrap(), made.trim(), "boxbox/fix-10").unwrap();
        assert_eq!(shop.refs().len(), before.len() + 1);
    }

    /// 저장소마다 다른 SSH 키를 쓰는 설정(core.sshCommand)으로 올린다. 가짜 ssh는 명령을 이 맥에서 돌린다.
    #[test]
    fn ssh_command_of_the_person_is_used() {
        let shop = shop();
        let here = folder("publish-ssh");
        tree(&here, &[("ssh", "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/called\"\nfor last; do :; done\nexec sh -c \"$last\"\n")]);
        fs::set_permissions(here.join("ssh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        run_git(&shop.local, &["config", "core.sshCommand", &format!("{} -i work_key", here.join("ssh").display())]);
        run_git(&shop.local, &["remote", "set-url", "origin", &format!("ssh://host{}", shop.remote.display())]);
        let (id, _) = shop.passed(rule);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        let called = fs::read_to_string(here.join("called")).unwrap();
        assert!(called.lines().all(|line| line.contains("-i work_key -oBatchMode=yes")), "{called}");
        assert!(called.contains("git-receive-pack"), "{called}");
    }

    /// 확인 작업에서 넘긴 수정의 증상에는 화면이 채운 기대값과 예외의 글이 있다. 본문에는 실패한 항목의 이름만 쓴다.
    #[test]
    fn symptom_filled_from_a_check_is_not_copied_to_the_body() {
        let shop = shop();
        let check = add(&shop.store, &shop.settings(), Kind::Check, "HEAD", "", "", None).unwrap();
        let failed = json!([{"id": "order.list", "expected": "기대값-원문", "actual": 500, "error": {"message": "예외-원문"}}]);
        shop.record(check, 0, "앱 확인", &json!({"verdict": "fail", "passed": 3, "failed": failed, "completed": true}));
        shop.store.finish(check, Status::Stopped, &["까닭".into()], None).unwrap();
        let symptom = "앱 확인에서 아래 문제가 나온다.\n- 예외-원문\n- order.list: 기대 기대값-원문, 실제 500";
        let id = add(&shop.store, &shop.settings(), Kind::Fix, "HEAD", "", symptom, Some(check)).unwrap();
        shop.pass(id, rule, |_| {});
        assert_eq!(shop.press(id).0, 200);
        let saved = shop.recorded(id);
        let body = saved["body"].as_str().unwrap();
        assert!(body.contains(&format!("확인 작업 {check}번")) && body.contains("`order.list`"), "{body}");
        assert!(!body.contains("원문"), "{body}");
    }

    #[test]
    fn missing_target_branch_is_refused() {
        let shop = shop();
        for (name, why) in [("", "대상 브랜치"), ("release", "release 브랜치가 없음")] {
            let (id, _) = shop.passed(rule);
            fs::write(shop.settings(), SETTINGS.replace(r#""target_branch": "develop""#, &format!(r#""target_branch": "{name}""#)))
                .unwrap();
            shop.refused_and_kept(id, why);
            fs::write(shop.settings(), SETTINGS).unwrap();
        }
    }

    /// 두 번 누르기, 함께 누르기, 올린 뒤 기록하기 전에 끊긴 것을 이어 하기.
    #[test]
    fn pressing_again_or_after_a_cut_makes_no_second_branch_or_commit() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        std::thread::scope(|scope| {
            let pressed: Vec<_> = (0..2).map(|_| scope.spawn(|| press(&shop.state, &shop.github, id))).collect();
            for answer in pressed {
                assert_eq!(answer.join().unwrap().0, 200);
            }
        });
        let (first, saved) = (shop.refs(), shop.recorded(id));
        assert_eq!(first.len(), 3);
        assert_eq!(shop.press(id).0, 200);
        shop.store.journal(id).begin(Key(1, PUBLISH)).unwrap();
        assert_eq!(shop.recorded(id), Value::Null);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert_eq!((shop.refs(), shop.recorded(id)), (first, saved));
    }

    #[test]
    fn failed_publishing_can_be_tried_again() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        run_git(&shop.local, &["remote", "set-url", "origin", "/없는/저장소"]);
        shop.refused_and_kept(id, "원격 저장소를 조회하지 못함");
        assert_eq!(shop.shown(id)["publishable"], true);
        run_git(&shop.local, &["remote", "set-url", "origin", shop.remote.to_str().unwrap()]);
        assert_eq!(shop.press(id).0, 200);
        assert!(shop.recorded(id)["commit"].is_string());
    }

    /// 사용자의 저장소는 .git 안까지 올리기 앞뒤로 같다. 사용자의 훅과 태그 설정도 쓰지 않는다.
    #[test]
    fn repository_of_the_person_is_not_touched() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        // 원격만 앞서 나가 있어, 올리면서 새 커밋을 받아 와야 한다.
        let other = folder("publish-other").join("repo");
        run_git(&shop.local, &["clone", "-q", shop.remote.to_str().unwrap(), other.to_str().unwrap()]);
        tree(&other, &[("b.txt", "b")]);
        commit(&other, "둘째");
        run_git(&other, &["push", "-q", "origin", "HEAD:develop"]);
        run_git(&shop.local, &["tag", "-a", "v1", "-m", "v1"]);
        run_git(&shop.local, &["config", "push.followTags", "true"]);
        let hook = shop.local.join(".git/hooks/pre-push");
        tree(&shop.local, &[(".git/hooks/pre-push", "#!/bin/sh\nexit 1\n"), ("work.txt", "고치는 중"), (RULE, "고치는 중")]);
        fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let (mine, theirs) = (contents(&shop.local), shop.refs());
        let (status, answer) = shop.press(id);
        assert_eq!(status, 200, "{answer}");
        let now = contents(&shop.local);
        let changed: Vec<&String> = mine.keys().chain(now.keys()).filter(|name| mine.get(*name) != now.get(*name)).collect();
        assert!(changed.is_empty(), "사용자의 저장소가 바뀜: {changed:?}");
        let mut after = shop.refs();
        assert!(after.remove(&format!("refs/heads/boxbox/fix-{id}")).is_some());
        assert_eq!(after, theirs);
    }

    #[test]
    fn body_tells_what_was_checked_and_nothing_private() {
        let shop = shop();
        let (id, _) = shop.passed(|source| {
            rule(source);
            fs::remove_file(source.join(OLD)).unwrap();
        });
        let other = folder("publish-other").join("repo");
        run_git(&shop.local, &["clone", "-q", shop.remote.to_str().unwrap(), other.to_str().unwrap()]);
        for name in ["b", "c"] {
            tree(&other, &[(name, name)]);
            commit(&other, name);
        }
        run_git(&other, &["push", "-q", "origin", "HEAD:develop"]);
        assert_eq!(shop.press(id).0, 200);
        let saved = shop.recorded(id);
        let body = saved["body"].as_str().unwrap();
        assert_eq!(saved["behind"], 2);
        let sha = shop.store.job(id).unwrap().detail["sha"].as_str().unwrap().to_string();
        for needed in [
            "검색이 500을 낸다",
            "사람이 화면에서 등록",
            &sha,
            "`develop`",
            "2개 커밋",
            &format!("`{RULE}` 수정"),
            &format!("`{NEW_TEST}` 추가"),
            &format!("`{OLD}` 삭제"),
            "745개 통과, 2개 실패",
            "746개 통과, 1개 실패",
            "`user.search`",
            "AI의 설명",
        ] {
            assert!(body.contains(needed), "{needed}\n{body}");
        }
        let (facts, told) = body.split_once("## AI의 설명").unwrap();
        for text in ["AI가 쓴 원인", "AI가 쓴 변경", "AI의 지적", "AI의 판정"] {
            assert!(told.contains(text) && !facts.contains(text), "{text}\n{body}");
        }
        for private in ["원문", "로그-경로", "비공개-검사", "채점"] {
            assert!(!body.contains(private), "{private}\n{body}");
        }
    }

    /// GitHub가 거절하는 답. 남으면 안 되는 글(토큰과 응답의 원문)을 담는다.
    fn refusing(mock: &Mock, status: u16, headers: &[&str], message: &str) -> Reply {
        let body = json!({"message": format!("{message} 응답-원문 {}", mock.token), "errors": [{"message": "응답-원문"}]});
        Reply::Answer(status, headers.iter().map(|header| header.to_string()).collect(), body.to_string())
    }

    /// 받은 PR 요청의 본문.
    fn asked(seen: &[Seen]) -> Vec<Value> {
        seen.iter().filter(|seen| seen.line.starts_with("POST /api/")).map(|seen| seen.body.clone()).collect()
    }

    #[test]
    fn github_remote_gets_the_branch_and_one_draft_pull_request() {
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        assert_eq!(shop.shown(id)["publishable"], true);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        let (saved, seen) = (shop.recorded(id), mock.seen());
        let commit = shop.refs()[&format!("refs/heads/boxbox/fix-{id}")].clone();
        assert_eq!(saved["commit"], commit);
        let title = String::from_utf8(git(&shop.remote, &["show", "-s", "--format=%s", &commit]).unwrap()).unwrap();
        assert_eq!(title.trim(), "fix: 검색이 500을 낸다");
        let wanted = json!({"title": title.trim(), "head": saved["branch"], "base": saved["target"], "body": saved["body"], "draft": true});
        assert_eq!(asked(&seen), [wanted]);
        // 조회와 만들기만 한다. 병합, 검토자, 라벨, 댓글의 주소는 부르지 않는다.
        let api: Vec<&str> = seen.iter().map(|seen| seen.line.as_str()).filter(|line| line.contains(" /api/")).collect();
        let pulls = "/api/repos/shop/shop/pulls";
        assert_eq!(api, [format!("GET {pulls}?head=shop:boxbox/fix-{id}&state=all"), format!("POST {pulls}")]);
        assert_eq!(mock.pulls().len(), 1);
        assert_eq!(shop.pull(id), json!({"number": 41, "url": format!("{}/shop/shop/pull/41", shop.github.address()), "draft": true}));
        assert_eq!(shop.shown(id)["publishable"], false);
        shop.holds_none_of(id, &[&mock.token]);
    }

    /// 주소의 모양과 관계없이 열쇠고리의 토큰만 쓴다. 사용자의 git 로그인, SSH, 주소에 적힌 암호로 넘어가지 않는다.
    #[test]
    fn only_the_token_is_used_for_github() {
        let (shop, mock) = on_github();
        let mine = folder("publish-login");
        tree(&mine, &[("login", "#!/bin/sh\ntouch \"$(dirname \"$0\")/called\"\nexit 1\n")]);
        let login = mine.join("login").display().to_string();
        fs::set_permissions(&login, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        for key in ["credential.helper", "core.sshCommand", "core.askPass"] {
            run_git(&shop.local, &["config", key, &login]);
        }
        run_git(&shop.local, &["config", "http.extraHeader", "Authorization: Basic bWU6bXktbG9naW4="]);
        for url in ["git@github.com:shop/shop.git", "ssh://git@github.com/shop/shop", "https://me:my-login@github.com/shop/shop.git"] {
            run_git(&shop.local, &["remote", "set-url", "origin", url]);
            let (id, _) = shop.passed(rule);
            assert_eq!(shop.press(id), (200, json!({"id": id})), "{url}");
            assert!(shop.pull(id)["number"].is_u64());
            shop.holds_none_of(id, &["my-login"]);
        }
        assert!(!mine.join("called").exists());
        let logins = mock.logins();
        let used: BTreeSet<String> = mock.seen().into_iter().filter_map(|seen| seen.login).collect();
        assert_eq!(used, logins.into_iter().collect());
    }

    /// 올리는 git은 ~/.netrc, 암호를 묻는 프로그램, 요청을 적는 설정을 사용자의 것으로 쓰지 않는다.
    #[test]
    fn git_for_github_does_not_see_the_logins_of_the_person() {
        let shop = shop();
        let repository = Repository { github: &shop.github, name: "shop/shop".into() };
        let here = folder("publish-scratch").join("git");
        let git = Git::open(&shop.local, here.clone(), 0, Some(&repository)).unwrap();
        let command = git.command(&["ls-remote"]);
        let given: BTreeMap<_, _> = command.get_envs().collect();
        let value = |key: &str| given.get(std::ffi::OsStr::new(key)).copied().flatten();
        assert_eq!((value("HOME"), value("GIT_ASKPASS")), (Some(here.as_os_str()), Some(std::ffi::OsStr::new(""))));
        // 다른 원격은 사용자의 로그인 정보를 쓴다.
        let git = Git::open(&shop.local, here, 0, None).unwrap();
        assert!(!git.command(&["ls-remote"]).get_envs().any(|(key, _)| key == "HOME" || key == "GIT_ASKPASS"));
    }

    /// 요청이 오가는 동안 이 맥의 프로그램 목록(인자와 환경 변수)에 토큰이 보이지 않는다.
    #[test]
    fn token_is_not_in_the_process_list() {
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        let (token, found) = (mock.token.clone(), Arc::new(Mutex::new(BTreeSet::new())));
        let notes = found.clone();
        mock.answer(move |_| {
            let listed = Command::new("ps").args(["-Axww", "-E", "-o", "command"]).output().unwrap().stdout;
            let listed = String::from_utf8_lossy(&listed).into_owned();
            for name in ["curl -q --silent --config -", "git remote-http", token.as_str()] {
                if listed.contains(name) {
                    notes.lock().unwrap().insert(name.to_string());
                }
            }
            None
        });
        assert_eq!(shop.press(id).0, 200);
        assert_eq!(*found.lock().unwrap(), BTreeSet::from(["curl -q --silent --config -".to_string(), "git remote-http".to_string()]));
    }

    /// 저장소가 초안을 받지 않는다고 답한 때만 보통 PR로 만들고, 초안이 아니라고 남긴다.
    #[test]
    fn repository_without_drafts_gets_a_plain_pull_request() {
        let (shop, mock) = on_github();
        for status in [422, 403] {
            let (id, _) = shop.passed(rule);
            let answer = json!({"message": "Draft pull requests are not supported in this repository."}).to_string();
            mock.answer(move |seen| (seen.body["draft"] == true).then(|| Reply::Answer(status, vec![], answer.clone())));
            assert_eq!(shop.press(id), (200, json!({"id": id})));
            let drafts: Vec<Value> = asked(&mock.seen()).iter().map(|body| body["draft"].clone()).collect();
            assert_eq!(drafts, [true, false]);
            assert_eq!(shop.pull(id)["draft"], false);
            assert!(shop.pull(id)["number"].is_u64());
        }
        assert_eq!(mock.pulls().len(), 2);
    }

    /// 이 작업의 PR이 있으면 닫힌 것이라도 새로 만들지 않는다. 사람이 그 브랜치에 커밋을 더했어도 이 작업의 것이다.
    #[test]
    fn pull_request_of_this_fix_is_recorded_not_made_again() {
        let (shop, mock) = on_github();
        for (closed, added) in [(false, false), (true, false), (false, true), (true, true)] {
            let (id, _) = shop.passed(rule);
            assert_eq!(shop.press(id).0, 200);
            let (saved, branch) = (shop.pull(id), format!("boxbox/fix-{id}"));
            if added {
                commit_on(&shop.remote, &branch, &branch);
            }
            mock.refresh();
            if closed {
                mock.close_pulls();
            }
            mock.seen();
            shop.store.journal(id).begin(Key(1, PULL_REQUEST)).unwrap();
            assert_eq!(shop.press(id).0, 200, "닫힘 {closed}, 커밋 더함 {added}");
            assert!(asked(&mock.seen()).is_empty());
            assert_eq!(shop.pull(id), saved);
        }
    }

    /// 작업 번호가 처음부터 다시 매겨져 브랜치의 이름만 같은 지난 PR은 이 작업의 것이 아니다. GitHub가 브랜치 조건을 무시하고 모두 준 때도 같다.
    #[test]
    fn earlier_pull_request_of_the_same_name_is_not_this_one() {
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        let branch = format!("boxbox/fix-{id}");
        commit_on(&shop.remote, "develop", &branch);
        mock.add_pull("shop", &branch, "closed");
        run_git(&shop.remote, &["branch", "-D", &branch]);
        commit_on(&shop.remote, "develop", "other");
        mock.add_pull("shop", "other", "open");
        let all = json!(mock.pulls()).to_string();
        mock.answer(move |seen| seen.line.starts_with("GET /api/").then(|| Reply::Answer(200, vec![], all.clone())));
        assert_eq!(shop.press(id).0, 200);
        assert_eq!(asked(&mock.seen()).len(), 1);
        assert_eq!(shop.pull(id)["number"], 43);
    }

    /// 브랜치를 올린 뒤 PR이 실패한 작업. 토큰의 권한이 모자란 때다.
    fn up_without_a_pull_request(shop: &Shop, mock: &Mock) -> i64 {
        let (id, _) = shop.passed(rule);
        let refusal = std::sync::Mutex::new(Some(refusing(mock, 403, &[], "")));
        mock.answer(move |seen| seen.line.starts_with("POST /api/").then(|| refusal.lock().unwrap().take()).flatten());
        shop.pull_failed(id, "(403)");
        mock.answer_normally();
        mock.seen();
        id
    }

    /// shop/moved. 원격의 주소를 바꾼 곳이다. 이 작업의 브랜치는 아직 없다.
    fn moved(shop: &Shop, id: i64) -> PathBuf {
        let moved = shop.remote.with_file_name("moved.git");
        run_git(&shop.remote, &["clone", "-q", "--bare", shop.remote.to_str().unwrap(), moved.to_str().unwrap()]);
        run_git(&moved, &["branch", "-D", &format!("boxbox/fix-{id}")]);
        moved
    }

    /// 사람이 GitHub에서 그 브랜치를 지우고 다시 누르면 같은 커밋을 다시 올리고 PR을 만든다.
    #[test]
    fn branch_deleted_after_going_up_goes_up_again() {
        let (shop, mock) = on_github();
        let id = up_without_a_pull_request(&shop, &mock);
        let (branch, up) = (format!("boxbox/fix-{id}"), shop.recorded(id));
        run_git(&shop.remote, &["branch", "-D", &branch]);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert_eq!(up["commit"], shop.refs()[&format!("refs/heads/{branch}")]);
        assert_eq!(shop.recorded(id)["commit"], up["commit"]);
        assert_eq!((shop.pull(id)["number"].clone(), mock.pulls().len()), (json!(41), 1));
        assert_eq!(shop.shown(id)["publishable"], false);
    }

    /// 올린 뒤 원격의 주소가 다른 저장소로 바뀌었으면 그곳에 올리기부터 다시 한다. PR까지 끝난 작업은 주소가 바뀌어도 그대로다.
    #[test]
    fn remote_changed_after_going_up_gets_the_branch_and_the_pull_request() {
        let (shop, mock) = on_github();
        let id = up_without_a_pull_request(&shop, &mock);
        assert_eq!(shop.recorded(id)["repository"], "shop/shop");
        let (moved, first) = (moved(&shop, id), shop.refs());
        run_git(&shop.local, &["remote", "set-url", "origin", "git@github.com:shop/moved.git"]);
        assert_eq!(shop.shown(id)["publishable"], true);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        let up = shop.recorded(id);
        let tip = git(&moved, &["rev-parse", &format!("boxbox/fix-{id}")]).unwrap();
        assert_eq!((&up["repository"], &up["commit"]), (&json!("shop/moved"), &json!(String::from_utf8(tip).unwrap().trim())));
        assert_eq!((mock.pulls().len(), &mock.pulls()[0]["base"]["repo"]["full_name"]), (1, &json!("shop/moved")));
        assert_eq!(shop.pull(id)["url"], format!("{}/shop/moved/pull/41", shop.github.address()));
        assert_eq!(shop.refs(), first);
        mock.seen();
        run_git(&shop.local, &["remote", "set-url", "origin", "https://github.com/shop/shop"]);
        assert_eq!((shop.press(id).0, &shop.shown(id)["publishable"]), (200, &json!(false)));
        assert!(mock.seen().is_empty() && shop.recorded(id) == up);
    }

    /// 작업 번호를 따로 매기는 다른 맥이 같은 이름의 브랜치와 PR을 만든 곳. 그 PR을 이 작업의 것으로 적지 않고 브랜치를 덮지 않는다.
    #[test]
    fn open_pull_request_of_another_fix_is_not_taken() {
        for name in ["shop", "moved"] {
            let (shop, mock) = on_github();
            let id = up_without_a_pull_request(&shop, &mock);
            let branch = format!("boxbox/fix-{id}");
            let there = if name == "shop" { shop.remote.clone() } else { moved(&shop, id) };
            let theirs = commit_on(&there, "develop", &branch);
            mock.add_pull(name, &branch, "open");
            run_git(&shop.local, &["remote", "set-url", "origin", &format!("https://github.com/shop/{name}")]);
            for _ in 0..2 {
                let (status, answer) = shop.press(id);
                assert!(status == 400 && answer["message"].as_str().unwrap().contains("다름"), "{name}: {answer}");
                assert!(shop.pull(id)["number"].is_null() && asked(&mock.seen()).is_empty(), "{name}");
                assert_eq!(git(&there, &["rev-parse", &branch]).unwrap(), format!("{theirs}\n").as_bytes());
                assert_eq!(shop.shown(id)["publishable"], true);
            }
        }
    }

    /// 사람이 브랜치에 커밋을 더했고 PR은 없으면, 검사하지 않은 커밋이 든 PR을 만들지 않고 까닭을 알린다.
    #[test]
    fn branch_with_commits_of_a_person_and_no_pull_request_is_left_alone() {
        let (shop, mock) = on_github();
        let id = up_without_a_pull_request(&shop, &mock);
        let branch = format!("boxbox/fix-{id}");
        commit_on(&shop.remote, &branch, &branch);
        let refs = shop.refs();
        let (status, answer) = shop.press(id);
        assert!(status == 400 && answer["message"].as_str().unwrap().contains("다름"), "{answer}");
        assert_eq!((shop.pull(id), shop.refs()), (json!({"problem": answer["message"]}), refs));
        assert!(asked(&mock.seen()).is_empty());
    }

    /// GitHub가 아닌 원격에 올린 기록에는 저장소의 이름이 없다. 그대로 읽고, 원격이 GitHub로 바뀌면 그곳에 올린다.
    #[test]
    fn record_without_a_repository_is_read() {
        let (shop, mock) = on_github();
        run_git(&shop.local, &["remote", "set-url", "origin", shop.remote.to_str().unwrap()]);
        let (id, _) = shop.passed(rule);
        assert_eq!(shop.press(id).0, 200);
        let up = shop.recorded(id);
        assert!(up.get("repository").is_none() && mock.seen().is_empty());
        assert_eq!((shop.press(id).0, &shop.shown(id)["publishable"]), (200, &json!(false)));
        run_git(&shop.local, &["remote", "set-url", "origin", "https://github.com/shop/shop"]);
        assert_eq!(shop.shown(id)["publishable"], true);
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert_eq!((&shop.recorded(id)["repository"], &shop.recorded(id)["commit"]), (&json!("shop/shop"), &up["commit"]));
        assert_eq!(mock.pulls().len(), 1);
    }

    /// 맥 전체의 잠금을 쥔 다른 프로그램.
    fn working(lock: &Path) -> std::process::Child {
        let script =
            r#"open(F, ">>", $ARGV[0]) or die; flock(F, 2) or die; syswrite(F, "shop test pid=$$\n"); syswrite(STDOUT, "ok\n"); sleep 60;"#;
        let mut child = Command::new("perl").args(["-e", script]).arg(lock).stdout(std::process::Stdio::piped()).spawn().unwrap();
        child.stdout.as_mut().unwrap().read_exact(&mut [0; 3]).unwrap();
        child
    }

    /// 고친 코드의 테스트나 앱 확인이 도는 동안에는 컨테이너가 사람 대신 누를 수 있어 올리지 않는다. 다른 단추는 그대로 쓴다.
    /// 그 실행이 강제로 끝나면 막힌 채로 남지 않는다.
    #[test]
    fn nothing_goes_up_while_changed_code_may_use_containers() {
        assert_eq!(crate::jobs::runs().with_file_name(LOCK), crate::machine::lock_file());
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        let mut work = working(&shop.state.join(LOCK));
        for _ in 0..2 {
            let message = shop.refused(id, "shop test");
            assert!(message.as_str().unwrap().contains("끝나면"), "{message}");
            assert!(shop.recorded(id).is_null() && mock.seen().is_empty());
            assert_eq!(shop.shown(id)["publishable"], true);
        }
        let made = post(&shop.state, "/api/jobs", &json!({"project": "shop", "kind": "fix", "revision": "HEAD", "symptom": "s"}));
        assert_eq!(made.0, 200);
        assert_eq!(post(&shop.state, &format!("/api/jobs/{}/stop", made.1["id"]), &json!({})).0, 200);
        assert_eq!(post(&shop.state, &format!("/api/jobs/{id}/again"), &json!({})).0, 200);
        work.kill().unwrap();
        work.wait().unwrap();
        // 이 맥에 끊긴 실행의 컨테이너가 정말 남아 있으면 한 번은 그것을 지우고 거절한다.
        assert!(shop.press(id).0 == 200 || shop.press(id).0 == 200);
        assert!(shop.pull(id)["number"].is_u64());
    }

    /// GitHub는 65,536자를 넘는 본문을 거절한다. 긴 글과 많은 파일은 줄여 싣는다.
    #[test]
    fn long_texts_are_cut_to_fit_the_pull_request() {
        let (shop, mock) = on_github();
        let id = add(&shop.store, &shop.settings(), Kind::Fix, "HEAD", "", &"가`나\n".repeat(30_000), None).unwrap();
        shop.pass(
            id,
            |source| {
                for at in 0..400 {
                    tree(source, &[(&format!("modules/a/src/main/java/p/{}{at}.java", "Long".repeat(40)), "class A {}\n")]);
                }
            },
            |_| {},
        );
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        let body = shop.recorded(id)["body"].as_str().unwrap().to_string();
        assert!(body.contains("뒤를 줄임") && body.contains("외 300개"), "{}", body.chars().count());
        assert_eq!(asked(&mock.seen())[0]["body"], body);
    }

    /// 원격의 주소를 읽지 못한 까닭도 단계에 남는다.
    #[test]
    fn remote_that_cannot_be_read_is_refused() {
        let shop = shop();
        let (id, _) = shop.passed(rule);
        run_git(&shop.local, &["remote", "set-url", "origin", "https://github.com/shop"]);
        shop.refused_and_kept(id, "저장소의 이름을 읽지 못함");
        run_git(&shop.local, &["remote", "remove", "origin"]);
        shop.refused_and_kept(id, "origin");
        assert_eq!(shop.shown(id)["publishable"], true);
    }

    /// 두 번 누르기, 함께 누르기, 만든 뒤 기록하기 전에 끊긴 것을 이어 하기.
    #[test]
    fn pressing_again_or_after_a_cut_makes_no_second_pull_request() {
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        std::thread::scope(|scope| {
            let pressed: Vec<_> = (0..2).map(|_| scope.spawn(|| press(&shop.state, &shop.github, id))).collect();
            for answer in pressed {
                assert_eq!(answer.join().unwrap().0, 200);
            }
        });
        let saved = shop.pull(id);
        assert!(saved["number"].is_u64());
        assert_eq!(shop.press(id).0, 200);
        shop.store.journal(id).begin(Key(1, PULL_REQUEST)).unwrap();
        assert_eq!((shop.pull(id), &shop.shown(id)["publishable"]), (Value::Null, &json!(true)));
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert_eq!((shop.pull(id), mock.pulls().len()), (saved, 1));
    }

    /// 브랜치가 올라간 뒤 PR이 실패하면, 다시 누를 때 PR만 만든다.
    #[test]
    fn only_the_pull_request_is_made_when_the_branch_is_already_up() {
        let (shop, mock) = on_github();
        let (id, _) = shop.passed(rule);
        let refusal = std::sync::Mutex::new(Some(refusing(&mock, 500, &[], "")));
        mock.answer(move |seen| seen.line.starts_with("POST /api/").then(|| refusal.lock().unwrap().take()).flatten());
        shop.pull_failed(id, "(500)");
        let (up, refs) = (shop.recorded(id), shop.refs());
        mock.seen();
        assert_eq!(shop.press(id), (200, json!({"id": id})));
        assert!(!mock.seen().iter().any(|seen| seen.line.contains("receive-pack")));
        assert_eq!((shop.recorded(id), shop.refs()), (up, refs));
        assert_eq!((shop.pull(id)["number"].clone(), mock.pulls().len()), (json!(41), 1));
    }

    /// 토큰이 없으면 아무것도 올리지 않고 아무 데도 묻지 않는다. 넣는 명령을 알린다.
    #[test]
    fn without_a_token_nothing_goes_up() {
        let (mut shop, mock) = on_github();
        shop.github = mock.without_token();
        let (id, _) = shop.passed(rule);
        shop.refused_and_kept(id, "security add-generic-password -U -s boxbox-github -a shop/shop -w");
        assert!(mock.seen().is_empty() && shop.pull(id).is_null());
        shop.github = mock.github.clone();
        assert_eq!(shop.press(id).0, 200);
    }

    /// 실패마다 할 일을 알린다. 응답의 글과 토큰은 답과 기록 어디에도 없다.
    #[test]
    fn each_failure_of_the_pull_request_tells_what_to_do() {
        let (shop, mock) = on_github();
        let elsewhere = Mock::start(&shop.remote);
        let moved = format!("Location: {}/api/repositories/1/pulls", elsewhere.github.address());
        for (method, status, headers, why) in [
            ("GET", 401, &[][..], "받지 않음(401)"),
            ("POST", 401, &[], "받지 않음(401)"),
            ("GET", 403, &[], "권한이 없음(403)"),
            ("POST", 403, &[], "권한이 없음(403)"),
            ("POST", 403, &["X-RateLimit-Remaining: 0"], "호출량 제한"),
            ("GET", 429, &["Retry-After: 60"], "호출량 제한"),
            ("POST", 403, &[], "호출량 제한"),
            ("GET", 404, &[], "찾지 못함(404)"),
            ("POST", 422, &[], "거절함(422)"),
            ("GET", 301, &[moved.as_str()], "바뀜(301)"),
            ("POST", 307, &[moved.as_str()], "바뀜(307)"),
            ("GET", 503, &[], "답하지 못함(503)"),
            ("GET", 200, &[], "읽지 못함"),
            ("POST", 201, &[], "읽지 못함"),
        ] {
            let (id, _) = shop.passed(rule);
            // 호출량 제한을 머리말 없이 글로만 알리기도 한다.
            let message = if why == "호출량 제한" { "You have exceeded a secondary rate limit" } else { "Validation Failed" };
            let refusal = std::sync::Mutex::new(Some(refusing(&mock, status, headers, message)));
            mock.answer(move |seen| seen.line.starts_with(&format!("{method} /api/")).then(|| refusal.lock().unwrap().take()).flatten());
            shop.pull_failed(id, why);
            assert!(asked(&mock.seen()).len() <= 1, "초안이 아닌 것으로 바꿔 시도함: {status}");
            shop.holds_none_of(id, &[&mock.token, "응답-원문"]);
        }
        assert!(mock.pulls().is_empty() && elsewhere.seen().is_empty());
        let (id, _) = shop.passed(rule);
        mock.answer(|seen| seen.line.contains(" /api/").then_some(Reply::Silence));
        shop.pull_failed(id, "연결하지 못함");
        mock.answer_normally();
        assert_eq!(shop.press(id).0, 200);
    }

    /// 브랜치를 올리다 실패한 것도 같은 까닭으로 나눈다. PR은 묻지도 만들지도 않는다.
    #[test]
    fn each_failure_of_the_push_tells_what_to_do() {
        let (shop, mock) = on_github();
        let elsewhere = Mock::start(&shop.remote);
        let moved = format!("Location: {}/shop/shop.git", elsewhere.github.address());
        for (at, status, headers, why) in [
            ("upload-pack", 401, &[][..], "받지 않음(401)"),
            ("upload-pack", 403, &[], "권한이 없음(403)"),
            ("upload-pack", 404, &[], "찾지 못함(404)"),
            ("upload-pack", 301, &[moved.as_str()], "바뀜(301)"),
            ("receive-pack", 401, &[], "받지 않음(401)"),
            ("receive-pack", 403, &[], "권한이 없음(403)"),
            ("receive-pack", 500, &[], "답하지 못함(500)"),
        ] {
            let (id, _) = shop.passed(rule);
            let token = mock.token.clone();
            let headers: Vec<String> = headers.iter().map(|header| header.to_string()).collect();
            mock.answer(move |seen| seen.line.contains(at).then(|| Reply::Answer(status, headers.clone(), format!("응답-원문 {token}"))));
            shop.refused_and_kept(id, why);
            assert!(shop.pull(id).is_null() && !mock.seen().iter().any(|seen| seen.line.contains(" /api/")));
            shop.holds_none_of(id, &[&mock.token, "응답-원문"]);
        }
        assert!(elsewhere.seen().is_empty());
        mock.answer_normally();
        let hook = shop.remote.join("hooks/pre-receive");
        tree(&shop.remote, &[("hooks/pre-receive", "#!/bin/sh\necho 응답-원문\nexit 1\n")]);
        fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let (id, _) = shop.passed(rule);
        shop.refused_and_kept(id, "받지 않음");
        shop.holds_none_of(id, &["응답-원문"]);
        let mut shop = shop;
        shop.github = mock.unreachable();
        let (id, _) = shop.passed(rule);
        shop.refused_and_kept(id, "연결하지 못함");
    }

    /// 글이 본문의 모양을 바꾸거나 GitHub에서 사람을 부르지 않게, 울타리 안에 넣는다.
    #[test]
    fn fence_is_longer_than_any_inside() {
        assert_eq!(fenced("a @name\n"), "```text\na @name\n```");
        assert_eq!(fenced("````\n# 제목"), "`````text\n````\n# 제목\n`````");
    }
}
