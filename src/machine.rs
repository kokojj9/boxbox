//! 맥 전체에서 무거운 작업(빌드, 테스트, 앱 실행 확인)을 한 번에 하나만 돌린다. 프로젝트와 세션이 달라도 같은 잠금을 쓴다.
//!
//! - 앞 작업이 끝날 때까지 기다린다. 파일의 글은 누가 잡았는지 알리는 용도이고, 잠겼는지는 flock으로만 안다. 파일을 지우지 않는다.
//!   놓을 때 글을 비운다. 잠겨 있지 않은데 글이 있으면 강제로 끝난 것이다(last).
//! - 안에서 부른 프로그램에는 환경 변수 HELD를 넘긴다. 이 값이 있으면 다시 잡지 않는다. 뒤에 남을 프로그램에는 넘기지 않는다.
//! - 프로젝트 안의 잠금보다 먼저 잡는다. 순서가 섞이면 서로 기다린다.
//! - 이 프로그램을 쓰지 않는 쪽도 같은 파일과 환경 변수로 함께 쓸 수 있다.
//!
//! 잠자기는 작업 하나가 도는 동안 처음부터 끝까지 막는다(awake). 단계마다 막으면 단계 사이에 맥이 잠들 수 있다.
use crate::fault::Res;
use crate::project::home;
use std::fs::{self, File, TryLockError};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

/// 잠금 파일의 이름. 실행 폴더들(jobs의 runs)과 같은 폴더에 있다.
pub const LOCK: &str = "machine.lock";
pub const HELD: &str = "BOXBOX_MACHINE_LOCK";
/// 옛 이름. 프로젝트의 검사가 아직 이 이름을 읽어 함께 넘긴다. 5단계에서 없앰
const OLD_HELD: &str = "AI_WORKFLOW_MACHINE_LOCK";
/// 저전력 코어에서 낮은 우선순위로 돈다. 자식 프로그램까지 따른다.
const QUIET: [&str; 5] = ["taskpolicy", "-b", "nice", "-n", "10"];
/// 모든 코어를 쓰되 화면 앱보다 뒤에 돈다.
const NORMAL: [&str; 3] = ["nice", "-n", "10"];
/// 다른 작업이 코어를 이만큼 쓰고 있으면 바쁜 것으로 본다.
const BUSY: f64 = 0.7;
/// 시간 상한을 재는 테스트는 저전력 코어로 보내지 않고 우선순위만 낮춘다.
pub const POLITE: [&str; 3] = ["nice", "-n", "10"];

/// 무거운 작업을 돌리는 속도. 시작할 때의 맥 상태로 정한다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pace {
    Quiet,
    Normal,
}

impl Pace {
    /// 배터리로 돌거나, 뜨겁거나, 다른 작업으로 바쁘면 조용히 돈다. 상태를 읽지 못해도 조용히 돈다.
    pub fn now() -> Pace {
        let pmset = |what: &str| {
            Command::new("pmset")
                .args(["-g", what])
                .output()
                .map(|done| String::from_utf8_lossy(&done.stdout).into_owned())
                .unwrap_or_default()
        };
        let mut load = [0.0];
        let known = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) } == 1;
        let cores = std::thread::available_parallelism().map_or(1.0, |count| count.get() as f64);
        Pace::from(&pmset("batt"), &pmset("therm"), if known { load[0] / cores } else { 1.0 })
    }

    fn from(power: &str, heat: &str, load: f64) -> Pace {
        let slowed = |line: &str| {
            line.split_once("CPU_Speed_Limit").is_some_and(|(_, limit)| !limit.trim_matches([' ', '=', '\t']).starts_with("100"))
        };
        let warned = |line: &str| line.contains("warning level") && !line.contains("No ");
        let hot = heat.lines().any(|line| slowed(line) || warned(line));
        if plugged(power) && !hot && load < BUSY { Pace::Normal } else { Pace::Quiet }
    }

    pub fn prefix(self) -> &'static [&'static str] {
        match self {
            Pace::Quiet => &QUIET,
            Pace::Normal => &NORMAL,
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Pace::Quiet => "quiet",
            Pace::Normal => "normal",
        }
    }
}

fn plugged(power: &str) -> bool {
    power.contains("AC Power")
}

/// 전원이 연결돼 있는지.
pub fn is_plugged() -> bool {
    Command::new("pmset").args(["-g", "batt"]).output().is_ok_and(|done| plugged(&String::from_utf8_lossy(&done.stdout)))
}

/// 잠자기를 막는 caffeinate. 없어질 때 끝낸다.
pub struct Awake(Child);

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// 이 프로그램이 끝날 때까지 맥이 잠들지 않게 한다. 화면은 꺼질 수 있다.
/// -i는 유휴 잠자기를, -s는 시스템 잠자기를 막는다. -s는 전원이 연결됐을 때만 들어서 배터리로 돌 때는 -i만 남는다.
/// 이 프로그램이 강제로 죽어 Drop이 돌지 않아도 caffeinate가 -w로 보고 함께 끝난다.
pub fn awake() -> Res<Awake> {
    watching(std::process::id())
}

fn watching(pid: u32) -> Res<Awake> {
    let mut command = Command::new("caffeinate");
    command.args(["-i", "-s", "-w", &pid.to_string()]).stdin(Stdio::null());
    Ok(Awake(command.spawn()?))
}

static HERE: AtomicBool = AtomicBool::new(false);

/// 잡은 잠금. 없어질 때 놓는다.
pub struct Heavy(Option<File>);

impl Drop for Heavy {
    fn drop(&mut self) {
        if let Some(lock) = &self.0 {
            HERE.store(false, Ordering::SeqCst);
            let _ = lock.set_len(0);
            // 닫기만 하면, 마침 띄우던 프로그램에 복사된 잠금이 잠깐 남는다.
            let _ = lock.unlock();
        }
    }
}

pub fn lock_file() -> PathBuf {
    home().join("Library/Caches/boxbox").join(LOCK)
}

/// 무거운 작업의 지금 상태.
pub enum Last {
    /// 도는 중. 잠금을 쥔 작업의 이름이다.
    Running(String),
    /// 강제로 끝났다. 띄운 것이 남아 있을 수 있다.
    Cut,
    Done,
}

/// 잠금 파일로 본 지금 상태. 다른 프로그램이 쥔 것도 안다.
pub fn last(path: &Path) -> Res<Last> {
    if !path.exists() {
        return Ok(Last::Done);
    }
    let mut lock = File::open(path)?;
    let free = match lock.try_lock_shared() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(error)) => return Err(error.into()),
    };
    let mut owner = String::new();
    lock.read_to_string(&mut owner)?;
    let _ = lock.unlock();
    let what = owner.split(" pid=").next().unwrap_or_default().trim();
    Ok(if !free {
        Last::Running(what.into())
    } else if what.is_empty() {
        Last::Done
    } else {
        Last::Cut
    })
}

/// 이 프로그램이나 이 프로그램을 부른 쪽이 잡고 있는지.
pub fn held() -> bool {
    HERE.load(Ordering::SeqCst) || std::env::var_os(HELD).is_some()
}

pub fn heavy(what: &str) -> Res<Heavy> {
    if held() { Ok(Heavy(None)) } else { take(what, &lock_file()) }
}

fn take(what: &str, path: &Path) -> Res<Heavy> {
    fs::create_dir_all(path.parent().expect("잠금 폴더"))?;
    let mut lock = File::options().read(true).append(true).create(true).open(path)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let mut owner = String::new();
            lock.rewind()?;
            lock.read_to_string(&mut owner)?;
            eprintln!("[machine] 앞 작업이 끝나기를 기다림: {}", owner.trim());
            lock.lock()?;
        }
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    lock.set_len(0)?;
    writeln!(lock, "{what} pid={}", std::process::id())?;
    HERE.store(true, Ordering::SeqCst);
    Ok(Heavy(Some(lock)))
}

/// 앞에 붙인 것까지 한 명령으로 만든다. 잠금을 잡고 있으면 알린다.
pub fn command(prefix: &[&str], program: &str) -> Command {
    let mut command = Command::new(prefix.first().copied().unwrap_or(program));
    if !prefix.is_empty() {
        command.args(&prefix[1..]).arg(program);
    }
    if held() {
        command.env(HELD, "held").env(OLD_HELD, "held");
    }
    command
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::testing::folder;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// 잡고 있다는 표시가 프로그램에 하나라서 이 테스트들은 차례로 돈다.
    static ONE: Mutex<()> = Mutex::new(());

    /// 다른 테스트가 잡은 채 실패해도 이어서 돈다.
    fn one() -> std::sync::MutexGuard<'static, ()> {
        ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 맥 전체의 잠금 대신 임시 폴더의 잠금을 잡아 둔다. 앱 실행 확인을 부르는 테스트가 쓴다.
    /// 놓을 때까지 이 모듈의 테스트는 기다린다.
    pub fn held_elsewhere() -> (std::sync::MutexGuard<'static, ()>, Heavy) {
        let held = one();
        (held, take("test", &folder("machine-test").join("machine.lock")).unwrap())
    }

    fn locked(path: &Path) -> bool {
        matches!(File::open(path).unwrap().try_lock(), Err(TryLockError::WouldBlock))
    }

    #[test]
    fn runs_quietly_on_battery_when_hot_or_busy() {
        let (plugged, cool) = ("Now drawing from 'AC Power'", "Note: No thermal warning level has been recorded");
        assert_eq!(Pace::from(plugged, cool, 0.3), Pace::Normal);
        assert_eq!(Pace::from(plugged, "CPU_Scheduler_Limit \t= 100\nCPU_Speed_Limit \t= 100", 0.3), Pace::Normal);
        for (power, heat, load) in [
            ("Now drawing from 'Battery Power'", cool, 0.3),
            (plugged, "CPU_Speed_Limit \t= 70", 0.3),
            (plugged, "Thermal warning level = 2", 0.3),
            (plugged, cool, 0.9),
            ("", cool, 0.3),
        ] {
            assert_eq!(Pace::from(power, heat, load), Pace::Quiet, "{power} {heat} {load}");
        }
    }

    #[test]
    fn holds_the_lock_and_tells_child_programs() {
        let _one = one();
        let path = folder("machine-test").join("cache/machine.lock");
        let heavy = take("shop check", &path).unwrap();
        assert!(locked(&path) && held());
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("shop check pid={}\n", std::process::id()));
        // 옛 이름은 아직 그 이름을 읽는 프로젝트의 검사가 쓴다.
        for name in ["BOXBOX_MACHINE_LOCK", "AI_WORKFLOW_MACHINE_LOCK"] {
            let told = command(&POLITE, "printenv").arg(name).output().unwrap();
            assert_eq!(String::from_utf8(told.stdout).unwrap(), "held\n", "{name}");
        }
        drop(heavy);
        assert!(!locked(&path) && !held());
        // 글이 남아 있으면 강제로 끝난 것이다.
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
    }

    #[test]
    fn nested_work_does_not_wait_for_itself() {
        let _one = one();
        let path = folder("machine-test").join("machine.lock");
        let outer = take("outer", &path).unwrap();
        drop(heavy("inner").unwrap());
        assert!(locked(&path) && held());
        drop(outer);
    }

    /// 맥의 잠자기 기록에서 이 caffeinate가 낸 것.
    fn assertions_of(pid: u32) -> Vec<String> {
        let listed = Command::new("pmset").args(["-g", "assertions"]).output().unwrap();
        let owner = format!("pid {pid}(caffeinate):");
        String::from_utf8_lossy(&listed.stdout).lines().filter(|line| line.trim_start().starts_with(&owner)).map(String::from).collect()
    }

    fn asserts(pid: u32, kind: &str) -> bool {
        assertions_of(pid).iter().any(|line| line.contains(&format!(" {kind} ")))
    }

    /// 프로그램이 끝날 때까지 기다린다. 끝났으면 true.
    fn ended(child: &mut std::process::Child) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    fn keeps_the_mac_awake_until_the_work_ends() {
        let mut awake = awake().unwrap();
        let pid = awake.0.id();
        std::thread::sleep(Duration::from_millis(300));
        assert!(asserts(pid, "PreventUserIdleSystemSleep") && asserts(pid, "PreventSystemSleep"), "{:?}", assertions_of(pid));
        assert!(!asserts(pid, "PreventUserIdleDisplaySleep"), "화면은 켜 두지 않는다: {:?}", assertions_of(pid));
        assert!(awake.0.try_wait().unwrap().is_none());
        drop(awake);
        assert!(assertions_of(pid).is_empty(), "{:?}", assertions_of(pid));
    }

    /// Drop이 돌지 못하고 죽어도(SIGKILL) caffeinate가 지켜보던 프로그램이 끝난 것을 보고 스스로 끝난다.
    #[test]
    fn awake_ends_with_the_program_it_watches() {
        let mut program = Command::new("sleep").arg("30").spawn().unwrap();
        let mut awake = watching(program.id()).unwrap();
        let pid = awake.0.id();
        std::thread::sleep(Duration::from_millis(300));
        assert!(asserts(pid, "PreventSystemSleep"), "{:?}", assertions_of(pid));
        program.kill().unwrap();
        program.wait().unwrap();
        assert!(ended(&mut awake.0), "지켜보던 프로그램이 끝났는데 caffeinate가 남음");
        assert!(assertions_of(pid).is_empty(), "{:?}", assertions_of(pid));
    }

    #[test]
    fn waits_for_the_other_program() {
        let _one = one();
        let path = folder("machine-test").join("machine.lock");
        let other = File::create(&path).unwrap();
        other.lock().unwrap();
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(other);
        });
        let _heavy = take("shop check", &path).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(250));
    }
}
