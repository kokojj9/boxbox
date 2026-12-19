//! 테스트가 함께 쓰는 것.
use crate::fault::Fault;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(0);

/// 단계의 결과로 JSON을 그대로 쓰는 테스트(journal, store)가 once를 부를 수 있게 한다.
impl From<std::convert::Infallible> for Fault {
    fn from(never: std::convert::Infallible) -> Self {
        match never {}
    }
}

/// 빈 임시 폴더.
pub fn folder(prefix: &str) -> PathBuf {
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().canonicalize().unwrap().join(format!("{prefix}-{}-{number}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// 가짜 토큰 하나가 든 임시 열쇠고리 파일. HOME을 바꿔 만들어 사용자의 열쇠고리와 그 목록을 쓰지 않는다.
pub fn keychain(account: &str, token: &str) -> PathBuf {
    let home = folder("keychain-test");
    let file = home.join("test.keychain-db");
    std::fs::create_dir_all(home.join("Library/Preferences")).unwrap();
    for arguments in [&["create-keychain", "-p", "p"][..], &["add-generic-password", "-s", "boxbox-github", "-a", account, "-w", token]] {
        let done = Command::new("/usr/bin/security").args(arguments).arg(&file).env("HOME", &home).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    }
    file
}

/// 임시 열쇠고리 파일에 토큰을 더한다.
pub fn add_token(file: &Path, account: &str, token: &str) {
    let arguments = ["add-generic-password", "-s", "boxbox-github", "-a", account, "-w", token];
    let done = Command::new("/usr/bin/security").args(arguments).arg(file).env("HOME", file.parent().unwrap()).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

pub fn tree(root: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

pub fn git(repo: &Path, args: &[&str]) {
    let done = Command::new("git").arg("-C").arg(repo).args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
}

pub fn commit(repo: &Path, message: &str) {
    git(repo, &["add", "."]);
    git(repo, &["commit", "-qm", message]);
}
