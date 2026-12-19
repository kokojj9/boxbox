//! 맥에 로그인할 때 작업 화면과 실행기를 켜는 등록(launchd).
//!
//! 빌드 폴더의 프로그램은 다시 빌드할 때 바뀌므로, 등록할 때 복사한 것을 쓴다. 새로 빌드한 뒤에는 install을 다시 부른다.
use crate::fault::{Res, other};
use crate::project::home;
use crate::store;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const LABEL: &str = "local.boxbox";
/// 옛 이름의 서비스. 5단계에서 없앰
const OLD_LABEL: &str = "local.ai-workflow";
/// 검사와 수정이 부르는 프로그램. 로그인할 때 켜지면 터미널의 PATH가 없어 있는 곳을 적어 둔다.
const TOOLS: [&str; 6] = ["claude", "docker", "git", "gh", "java", "python3"];
const SYSTEM: [&str; 4] = ["/usr/bin", "/bin", "/usr/sbin", "/sbin"];

/// bootout 뒤 서비스가 없어지기를 기다리는 시간과 살피는 간격. bootstrap을 하는 횟수와 그 사이에 쉬는 시간.
struct Waits {
    gone: Duration,
    poll: Duration,
    tries: usize,
    rest: Duration,
}

const WAITS: Waits = Waits { gone: Duration::from_secs(30), poll: Duration::from_millis(200), tries: 4, rest: Duration::from_secs(2) };

fn plist_file(label: &str) -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{label}.plist"))
}

/// 옛 이름의 서비스가 등록되어 있으면 새 것을 올리지 않는다. 두 벌이 돌고, 기록을 옮기기 전에 새 이름의 빈 기록 폴더가 생긴다. 5단계에서 없앰
fn refuse_beside_old(old: &Path) -> Res<()> {
    if old.exists() {
        return other(format!(
            "옛 이름의 서비스({OLD_LABEL})가 등록되어 있습니다. 옛 실행 파일의 uninstall로 내리고 기록 폴더를 옮긴 뒤 다시 부릅니다"
        ));
    }
    Ok(())
}

/// 지금 PATH에서 도구가 있는 폴더. 임시 폴더는 다시 켜면 없어지므로 뺀다.
fn search_path(path: &str, has: impl Fn(&Path) -> bool) -> String {
    let folders =
        || path.split(':').filter(|folder| folder.starts_with('/') && !folder.contains("_multishells") && !folder.contains("/tmp"));
    let mut seen = BTreeSet::new();
    let found = TOOLS.iter().filter_map(|tool| folders().find(|folder| has(&Path::new(folder).join(tool))));
    found.chain(SYSTEM).filter(|folder| seen.insert(folder.to_string())).collect::<Vec<_>>().join(":")
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(program: &Path, log: &Path, env: &[(&str, String)]) -> String {
    let env: String = env.iter().map(|(key, value)| format!("    <key>{key}</key><string>{}</string>\n", escaped(value))).collect();
    let (program, log) = (escaped(&program.display().to_string()), escaped(&log.display().to_string()));
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{program}</string><string>serve</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>EnvironmentVariables</key><dict>
{env}  </dict>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

fn launchctl(arguments: &[&str]) -> std::io::Result<Output> {
    Command::new("launchctl").args(arguments).output()
}

/// call은 launchctl을 부른다. 테스트는 실제 launchctl 대신 다른 것을 넣는다.
fn checked(call: &mut dyn FnMut(&[&str]) -> std::io::Result<Output>, arguments: &[&str]) -> Res<()> {
    let done = call(arguments)?;
    if !done.status.success() {
        return other(format!("launchctl {}: {}", arguments[0], String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(())
}

fn domain() -> String {
    format!("gui/{}", unsafe { libc::getuid() })
}

/// 켜져 있으면 내리고, launchctl print가 실패할 때(서비스가 없어질 때)까지 기다린다. 켜져 있지 않으면 아무 일도 하지 않는다.
/// bootout은 서비스가 끝나기 전에 돌아온다. 그 사이에 부른 bootstrap은 "Bootstrap failed: 5: Input/output error"로 실패한다.
/// 타임아웃이 지나도 남아 있으면 false.
fn stop(call: &mut dyn FnMut(&[&str]) -> std::io::Result<Output>, waits: &Waits) -> Res<bool> {
    let target = format!("{}/{LABEL}", domain());
    if !call(&["print", &target])?.status.success() {
        return Ok(true);
    }
    checked(call, &["bootout", &target])?;
    let end = Instant::now() + waits.gone;
    while call(&["print", &target])?.status.success() {
        if Instant::now() >= end {
            return Ok(false);
        }
        std::thread::sleep(waits.poll);
    }
    Ok(true)
}

/// 앞 서비스를 내리고 새 등록 파일로 올린다. bootstrap이 실패하면 쉬었다가 다시 하고, 마지막 실패는 오류로 낸다.
fn restart(file: &Path, call: &mut dyn FnMut(&[&str]) -> std::io::Result<Output>, waits: &Waits) -> Res<()> {
    if !stop(call, waits)? {
        eprintln!("[service] bootout 뒤 {:?}가 지나도 앞 서비스가 남아 있음. 그대로 올려 본다", waits.gone);
    }
    let (domain, file) = (domain(), file.display().to_string());
    let arguments = ["bootstrap", domain.as_str(), file.as_str()];
    for _ in 1..waits.tries {
        if call(&arguments)?.status.success() {
            return Ok(());
        }
        std::thread::sleep(waits.rest);
    }
    checked(call, &arguments)
}

pub fn install() -> Res<()> {
    refuse_beside_old(&plist_file(OLD_LABEL))?;
    let folder = store::folder();
    let (program, making) = (folder.join("bin/boxbox"), folder.join("bin/boxbox.new"));
    fs::create_dir_all(folder.join("bin"))?;
    fs::copy(std::env::current_exe()?, &making)?;
    fs::rename(making, &program)?;
    let mut env = vec![("PATH", search_path(&std::env::var("PATH").unwrap_or_default(), Path::exists))];
    env.extend(["JAVA_HOME", "LANG"].into_iter().filter_map(|key| Some((key, std::env::var(key).ok()?))));
    let file = plist_file(LABEL);
    fs::create_dir_all(file.parent().expect("LaunchAgents"))?;
    fs::write(&file, plist(&program, &folder.join("serve.log"), &env))?;
    restart(&file, &mut launchctl, &WAITS)
}

pub fn uninstall() -> Res<()> {
    stop(&mut launchctl, &WAITS)?;
    let file = plist_file(LABEL);
    if file.exists() {
        fs::remove_file(file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;
    use std::time::Instant;

    /// 기다림의 타임아웃만 두고 쉬지 않는다.
    const QUICK: Waits = Waits { gone: Duration::from_secs(5), poll: Duration::ZERO, tries: 3, rest: Duration::ZERO };

    /// 실제 launchctl 대신 부른다. print는 앞의 present번만 성공하고(서비스가 남아 있음), bootstrap은 앞의 failures번 실패한다.
    /// 결과와 부른 하위 명령의 차례를 준다.
    fn restarted(present: usize, failures: usize, waits: &Waits) -> (Res<()>, Vec<String>) {
        let (mut called, mut printed, mut booted) = (Vec::new(), 0, 0);
        let result = restart(
            Path::new("/a.plist"),
            &mut |arguments: &[&str]| {
                called.push(arguments[0].to_string());
                let (ok, error) = match arguments[0] {
                    "print" => {
                        printed += 1;
                        (printed <= present, "Could not find service")
                    }
                    "bootstrap" => {
                        booted += 1;
                        (booted > failures, "Bootstrap failed: 5: Input/output error")
                    }
                    _ => (true, ""),
                };
                let stderr = if ok { "" } else { error };
                Ok(Output { status: ExitStatus::from_raw(if ok { 0 } else { 5 << 8 }), stdout: vec![], stderr: stderr.into() })
            },
            waits,
        );
        (result, called)
    }

    fn count(called: &[String], name: &str) -> usize {
        called.iter().filter(|called| *called == name).count()
    }

    #[test]
    fn bootstrap_waits_until_the_old_service_is_gone() {
        let (result, called) = restarted(3, 0, &QUICK);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(called, ["print", "bootout", "print", "print", "print", "bootstrap"]);
        // 켜져 있지 않으면 내리지 않고 바로 올린다.
        assert_eq!(restarted(0, 0, &QUICK).1, ["print", "bootstrap"]);
    }

    #[test]
    fn failed_bootstrap_is_tried_again_and_the_last_error_is_kept() {
        let (result, called) = restarted(1, 2, &QUICK);
        assert!(result.is_ok() && count(&called, "bootstrap") == 3, "{result:?} {called:?}");
        let (result, called) = restarted(1, usize::MAX, &QUICK);
        assert_eq!(count(&called, "bootstrap"), QUICK.tries, "{called:?}");
        assert_eq!(result, other("launchctl bootstrap: Bootstrap failed: 5: Input/output error"));
    }

    /// 서비스가 끝내 없어지지 않아도 타임아웃 뒤에는 기다리지 않고 올려 본다.
    #[test]
    fn waiting_for_the_old_service_has_a_limit() {
        let waits = Waits { gone: Duration::from_millis(100), poll: Duration::from_millis(10), ..QUICK };
        let started = Instant::now();
        let (result, called) = restarted(usize::MAX, 0, &waits);
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert!(count(&called, "print") > 2, "{called:?}");
        assert!(result.is_ok() && called.last().is_some_and(|name| name == "bootstrap"), "{result:?} {called:?}");
    }

    #[test]
    fn path_has_only_lasting_folders_of_the_tools() {
        let path = "/x/fnm_multishells/1/bin:/tools/bin:relative:/private/tmp/bin:/opt/bin:/usr/bin";
        let has = |file: &Path| {
            ["/tools/bin/claude", "/opt/bin/git", "/usr/bin/git", "/usr/bin/java", "/private/tmp/bin/docker"]
                .iter()
                .any(|known| file == Path::new(known))
        };
        assert_eq!(search_path(path, has), "/tools/bin:/opt/bin:/usr/bin:/bin:/usr/sbin:/sbin");
    }

    /// 옛 서비스가 켜진 채 올리면 두 벌이 돌고, 기록을 옮기기 전에 새 이름의 빈 기록 폴더가 생긴다.
    #[test]
    fn nothing_is_installed_beside_the_old_service() {
        let old = crate::testing::folder("service-test").join("old.plist");
        assert_eq!(refuse_beside_old(&old), Ok(()));
        fs::write(&old, "").unwrap();
        let refused = refuse_beside_old(&old);
        assert!(refused.as_ref().is_err_and(|error| error.to_string().contains(OLD_LABEL)), "{refused:?}");
    }

    #[test]
    fn written_file_is_a_valid_property_list() {
        let file = crate::testing::folder("service-test").join("a.plist");
        fs::write(&file, plist(Path::new("/A & B/boxbox"), Path::new("/A & B/log"), &[("PATH", "/a:/b<c>".into())])).unwrap();
        assert!(Command::new("plutil").arg("-lint").arg(&file).output().unwrap().status.success());
        let program = Command::new("plutil").args(["-extract", "ProgramArguments.0", "raw"]).arg(&file).output().unwrap();
        assert_eq!(String::from_utf8(program.stdout).unwrap().trim(), "/A & B/boxbox");
    }
}
