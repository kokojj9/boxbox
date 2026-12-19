//! 이 도구가 띄운 컨테이너의 정리. 이름이나 표시로 이 도구의 것임을 아는 컨테이너만 지운다.
//!
//! - 테스트용(docker_gate): 만든 프로그램의 번호(PID)를 LABEL로 붙인다. 강제로 끝난 실행이 남긴 것은 다음 실행이 지운다.
//! - 앱 실행 확인용: 검사마다 다시 쓴다. 마지막 검사 뒤 IDLE 동안 쓰지 않으면 watch가 지운다. 이름과 APP_LABEL이 둘 다 맞아야 지운다.
use crate::fault::Res;
use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime};

pub const LABEL: &str = "boxbox.pid";
pub const APP_LABEL: &str = "boxbox.app";
pub const IDLE: Duration = Duration::from_secs(30 * 60);

fn alive(pid: i32) -> bool {
    // 신호 0은 보내지 않고 있는지만 본다. 남의 프로그램이면 EPERM이고, 살아 있는 것이다.
    unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) }
}

/// "컨테이너 번호, PID" 줄에서 만든 프로그램이 이미 끝난 컨테이너. PID를 읽을 수 없으면 건드리지 않는다.
fn leftovers(listing: &str) -> Vec<String> {
    rows(listing).filter(|(_, pid)| pid.parse().is_ok_and(|pid| !alive(pid))).map(|(id, _)| id.to_string()).collect()
}

/// "컨테이너 번호, 이름" 줄에서 이름이 똑같은 것.
fn named(listing: &str, names: &[&str]) -> Vec<String> {
    rows(listing).filter(|(_, name)| names.contains(name)).map(|(id, _)| id.to_string()).collect()
}

fn rows(listing: &str) -> impl Iterator<Item = (&str, &str)> {
    listing.lines().filter_map(|line| line.trim().split_once(' '))
}

fn labeled(label: &str, field: &str) -> Res<String> {
    let done = Command::new("docker")
        .args(["ps", "-a", "--filter", &format!("label={label}"), "--format"])
        .arg(format!("{{{{.ID}}}} {field}"))
        .output()?;
    Ok(String::from_utf8(done.stdout)?)
}

/// 익명 볼륨도 함께 지운다.
pub fn remove(ids: &[String]) -> Res<()> {
    if !ids.is_empty() {
        Command::new("docker").args(["rm", "-f", "-v"]).args(ids).output()?;
    }
    Ok(())
}

/// 지운 수를 준다.
pub fn remove_leftovers() -> Res<usize> {
    let left = leftovers(&labeled(LABEL, &format!("{{{{.Label \"{LABEL}\"}}}}"))?);
    remove(&left)?;
    Ok(left.len())
}

/// 이 프로젝트의 앱 실행 확인이 띄운 컨테이너.
pub fn remove_app(project: &str, names: &[&str]) -> Res<()> {
    remove(&named(&labeled(&format!("{APP_LABEL}={project}"), "{{.Names}}")?, names))
}

/// 앱 실행 확인용 컨테이너를 지금 쓴다고 남긴다.
pub fn touch(work: &Path) -> Res<()> {
    File::options().create(true).append(true).open(work.join("used"))?.set_modified(SystemTime::now())?;
    Ok(())
}

/// 마지막 사용 뒤 idle이 지나면 remove_services를 부르고 끝난다. 검사는 work/lock을 잡고 돌므로 도는 동안에는 지우지 않는다.
pub fn watch(work: &Path, idle: Duration, poll: Duration, remove_services: impl FnOnce() -> Res<()>) -> Res<()> {
    let Ok(mine) = File::create(work.join("idle.lock")) else { return Ok(()) };
    if mine.try_lock().is_err() {
        return Ok(()); // 먼저 뜬 것이 지켜보고 있다.
    }
    // 쓴 기록이 없어졌으면 작업 폴더를 이미 치운 것이다.
    let left = || Some(idle.saturating_sub(fs::metadata(work.join("used")).ok()?.modified().ok()?.elapsed().unwrap_or_default()));
    loop {
        let Some(wait) = left() else { return Ok(()) };
        if !wait.is_zero() {
            std::thread::sleep(wait.min(poll));
            continue;
        }
        let lock = File::create(work.join("lock"))?;
        match lock.try_lock() {
            Ok(()) if left().is_some_and(|wait| wait.is_zero()) => return remove_services(),
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => std::thread::sleep(poll),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::folder;
    use std::path::PathBuf;
    use std::time::Instant;

    #[test]
    fn only_containers_of_dead_runs_are_leftovers() {
        let mut ended = Command::new("true").spawn().unwrap();
        ended.wait().unwrap();
        let listing = format!("aaa {}\nbbb {}\nccc \nddd x\n", ended.id(), std::process::id());
        assert_eq!(leftovers(&listing), ["aaa"]);
        assert!(leftovers("").is_empty());
    }

    #[test]
    fn only_the_given_names_are_removed() {
        assert_eq!(named("aaa shop-db\nbbb shop-db-2\nccc other\n", &["shop-db", "shop-search"]), ["aaa"]);
    }

    /// 지울 때까지 걸린 시간. 지우지 않고 끝나면 None.
    fn watched(work: &Path) -> Option<Duration> {
        let (started, mut removed) = (Instant::now(), None);
        watch(work, Duration::from_millis(300), Duration::from_millis(50), || {
            removed = Some(started.elapsed());
            Ok(())
        })
        .unwrap();
        removed
    }

    fn used() -> PathBuf {
        let work = folder("idle-test");
        touch(&work).unwrap();
        work
    }

    #[test]
    fn removes_after_the_idle_time() {
        assert!(watched(&used()).unwrap() >= Duration::from_millis(250));
    }

    #[test]
    fn use_in_between_postpones() {
        let work = used();
        let other = work.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            touch(&other).unwrap();
        });
        assert!(watched(&work).unwrap() >= Duration::from_millis(450));
    }

    #[test]
    fn running_check_is_not_interrupted() {
        let work = used();
        let lock = File::create(work.join("lock")).unwrap();
        lock.lock().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            drop(lock);
        });
        assert!(watched(&work).unwrap() >= Duration::from_millis(750));
    }

    #[test]
    fn second_watcher_leaves_it_to_the_first() {
        let work = used();
        let first = File::create(work.join("idle.lock")).unwrap();
        first.lock().unwrap();
        assert_eq!(watched(&work), None);
    }

    #[test]
    fn watcher_ends_when_the_work_folder_is_cleaned() {
        assert_eq!(watched(&folder("idle-test")), None);
    }
}
