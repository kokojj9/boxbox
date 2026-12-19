//! 원격 브랜치에 새 커밋이 들어오면 확인 작업을 더한다. 고치는 작업은 스스로 시작하지 않는다.
//!
//! - 새 커밋이 있을 때만 받아 온다. 이 도구만 쓰는 이름(refs/boxbox/)으로 받아, 사용자의 브랜치와 작업 중인 파일을 바꾸지 않는다.
//! - 아직 시작하지 않은 자동 확인이 있으면 새로 더하지 않고 가장 새 커밋으로 바꾼다.
use crate::fault::{Res, other};
use crate::isolation::tail;
use crate::process;
use crate::project::Project;
use crate::source::git;
use crate::store::{Store, Watched};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const EVERY: i64 = 10 * 60;
const LIMIT: Duration = Duration::from_secs(120);
/// 앞서 통과한 뒤 들어온 커밋을 보여 주는 수.
const SHOWN_COMMITS: usize = 20;

fn remote(root: &Path, arguments: &[&str]) -> Res<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(root).args(arguments).env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    reach(command, "원격 저장소를 조회하지 못함")
}

/// 원격에 닿는 명령. 계정을 묻지 않고, 오래 걸리면 멈춘다. ssh가 묻지 않게 하는 것은 부르는 쪽이 정한다(GIT_SSH_COMMAND).
/// failed는 실패했을 때 까닭 앞에 붙이는 글이다.
pub fn reach(command: Command, failed: &str) -> Res<String> {
    reached(command)?.or_else(|said| {
        let reason = tail(&said, 200);
        other(format!("{failed}: {}", if reason.is_empty() { "응답 없음" } else { &reason }))
    })
}

/// reach와 같고, 실패하면 git이 낸 글을 그대로 준다.
pub fn reached(mut command: Command) -> Res<Result<String, String>> {
    command.env("GIT_TERMINAL_PROMPT", "0");
    let done = process::capture_group(command, LIMIT)?;
    Ok(if done.status.is_some_and(|status| status.success()) { Ok(done.stdout) } else { Err(done.stderr) })
}

/// 프로젝트 하나를 조회한다. 확인 작업을 더하거나 바꿨으면 그 번호.
pub fn look(store: &Store, watched: &Watched) -> Res<Option<i64>> {
    let (project, branch) = (Project::load(&watched.file)?, &watched.branch);
    let name = format!("refs/heads/{branch}");
    let found = remote(&project.root, &["ls-remote", "origin", &name])?;
    let Some(sha) = found.split_whitespace().next().filter(|sha| sha.len() == 40) else {
        return other(format!("원격에 {branch} 브랜치가 없습니다"));
    };
    if watched.seen.as_deref() == Some(sha) {
        return Ok(None);
    }
    let into = format!("+{name}:refs/boxbox/{branch}");
    remote(&project.root, &["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--refmap=", "origin", &into])?;
    let mut job = None;
    if !store.is_checked(&watched.name, sha)? {
        let log = |arguments: &[&str]| -> Res<Vec<String>> {
            Ok(String::from_utf8_lossy(&git(&project.root, arguments)?).lines().map(String::from).collect())
        };
        let subject = log(&["log", "-1", "--format=%s", sha])?.join("");
        let commits = match store.passed_check(&watched.name)? {
            Some(passed) => log(&["log", "--format=%h %s", &format!("{passed}..{sha}")]).unwrap_or_default(),
            None => vec![],
        };
        let detail = json!({"sha": sha, "revision": branch, "symptom": "", "auto": true, "commits": commits.iter().take(SHOWN_COMMITS).collect::<Vec<_>>(),
            "more_commits": commits.len().saturating_sub(SHOWN_COMMITS), "origin": {"route": "watch", "branch": branch, "commit": sha}});
        job = Some(store.queue_check(&watched.name, &format!("{branch} {} {subject}", &sha[..7]), &detail)?);
    }
    store.saw(&watched.name, sha)?;
    Ok(job)
}

/// 때가 된 프로젝트를 차례로 조회한다.
pub fn tick(store: &Store, now: i64) -> Res<()> {
    for watched in store.watched()? {
        if watched.checked.is_some_and(|checked| now - checked < EVERY) {
            continue;
        }
        let trouble = look(store, &watched).err().map(|error| error.to_string());
        store.looked(&watched.name, now, trouble.as_deref())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Status;
    use crate::testing::{commit, folder, git as run_git, tree};
    use std::path::PathBuf;

    const SETTINGS: &str = r#"{"name": "shop", "editable": "a", "addable": "a", "module": "a", "hidden": [], "dependencies": [], "docker_images": [],
        "app_check": "x.py", "guide": "guide.md", "target_branch": "", "required_checks": []}"#;

    /// 원격과 그 복제본.
    fn setup() -> (PathBuf, PathBuf, Store) {
        let (remote, local) = (folder("watch-remote"), folder("watch-local").join("repo"));
        tree(&remote, &[("tools/guide.md", "g"), ("tools/project.json", SETTINGS)]);
        run_git(&remote, &["init", "-q", "-b", "develop"]);
        commit(&remote, "첫 커밋");
        run_git(&remote, &["clone", "-q", remote.to_str().unwrap(), local.to_str().unwrap()]);
        let store = Store::open(&folder("watch-state")).unwrap();
        store.add_project("shop", &local.join("tools/project.json")).unwrap();
        store.watch("shop", "develop").unwrap();
        (remote, local, store)
    }

    fn push(remote: &Path, message: &str) {
        tree(remote, &[("a.txt", message)]);
        commit(remote, message);
    }

    fn looked(store: &Store) -> Option<i64> {
        look(store, &store.watched().unwrap()[0]).unwrap()
    }

    #[test]
    fn new_commit_is_checked_once() {
        let (remote, _, store) = setup();
        let first = looked(&store).unwrap();
        assert!(store.job(first).unwrap().title.ends_with("첫 커밋"));
        assert_eq!(looked(&store), None);
        store.finish(first, Status::Done, &[], None).unwrap();
        push(&remote, "둘째");
        let second = store.job(looked(&store).unwrap()).unwrap();
        assert!(second.id != first && second.detail["auto"] == true);
        assert_eq!(second.detail["commits"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn waiting_check_moves_to_the_newest_commit() {
        let (remote, _, store) = setup();
        let first = looked(&store);
        push(&remote, "둘째");
        push(&remote, "셋째");
        assert_eq!(looked(&store), first);
        assert!(store.job(first.unwrap()).unwrap().title.ends_with("셋째"));
        assert_eq!(store.jobs(10).unwrap().len(), 1);
    }

    #[test]
    fn check_keeps_the_branch_and_the_commit_it_came_from() {
        let (remote, _, store) = setup();
        let origin = |id: i64| store.job(id).unwrap().detail;
        let first = origin(looked(&store).unwrap());
        assert_eq!(first["origin"], json!({"route": "watch", "branch": "develop", "commit": first["sha"]}));
        push(&remote, "둘째");
        let moved = origin(looked(&store).unwrap());
        assert!(moved["sha"] != first["sha"] && moved["origin"]["commit"] == moved["sha"], "{moved}");
    }

    #[test]
    fn branches_and_files_of_the_person_are_not_touched() {
        let (remote, local, store) = setup();
        let state = || String::from_utf8(git(&local, &["for-each-ref", "refs/heads", "refs/remotes"]).unwrap()).unwrap();
        tree(&local, &[("work.txt", "고치는 중")]);
        let before = state();
        push(&remote, "둘째");
        looked(&store).unwrap();
        assert_eq!(state(), before);
        assert!(local.join("work.txt").exists() && !local.join("a.txt").exists() && !local.join(".git/FETCH_HEAD").exists());
    }

    #[test]
    fn unreachable_remote_is_shown_and_tried_again_later() {
        let (_, local, store) = setup();
        run_git(&local, &["remote", "set-url", "origin", "/없는/저장소"]);
        tick(&store, 1000).unwrap();
        let watched = store.watched().unwrap().remove(0);
        assert!(watched.trouble.unwrap().contains("조회하지 못함"));
        assert_eq!((watched.checked, store.jobs(10).unwrap().len()), (Some(1000), 0));
        run_git(&local, &["remote", "set-url", "origin", local.to_str().unwrap()]);
        tick(&store, 1000 + EVERY - 1).unwrap();
        assert_eq!(store.jobs(10).unwrap().len(), 0);
        tick(&store, 1000 + EVERY).unwrap();
        assert_eq!((store.jobs(10).unwrap().len(), store.watched().unwrap()[0].trouble.clone()), (1, None));
    }
}
