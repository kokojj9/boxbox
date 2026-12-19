//! 시간 상한이 있는 실행.
use crate::fault::Res;
use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// 시간이 지나면 멈추고 None.
pub fn run(mut command: Command, limit: Duration) -> Res<Option<ExitStatus>> {
    wait(&mut command.spawn()?, limit, false)
}

pub struct Captured {
    /// 시간이 지나 멈췄으면 None.
    pub status: Option<ExitStatus>,
    pub stdout: String,
    pub stderr: String,
}

pub fn capture(command: Command, limit: Duration) -> Res<Captured> {
    captured(command, limit, false, None)
}

/// 표준 입력으로 글을 준다. 다른 프로그램이 볼 수 있는 인자와 환경 변수에 두지 않을 값에 쓴다.
pub fn capture_with(command: Command, input: String, limit: Duration) -> Res<Captured> {
    captured(command, limit, false, Some(input))
}

/// 시간이 지나면 그 프로그램이 다시 띄운 것까지 멈춘다. 남은 것이 출력을 쥐고 있으면 capture는 돌아오지 않는다.
pub fn capture_group(mut command: Command, limit: Duration) -> Res<Captured> {
    command.process_group(0);
    captured(command, limit, true, None)
}

fn captured(mut command: Command, limit: Duration, group: bool, input: Option<String>) -> Res<Captured> {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = command.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let (Some(input), Some(mut pipe)) = (input, child.stdin.take()) {
        std::thread::spawn(move || pipe.write_all(input.as_bytes()));
    }
    let read = |mut pipe: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = read(Box::new(child.stdout.take().expect("stdout")));
    let stderr = read(Box::new(child.stderr.take().expect("stderr")));
    let status = wait(&mut child, limit, group)?;
    Ok(Captured { status, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() })
}

fn wait(child: &mut Child, limit: Duration, group: bool) -> Res<Option<ExitStatus>> {
    let end = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= end {
            if group {
                unsafe { libc::killpg(child.id() as i32, libc::SIGKILL) };
            }
            child.kill()?;
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 셸에 그대로 적을 수 있는 글.
pub fn quoted(words: &[String]) -> String {
    words.iter().map(|word| format!("'{}'", word.replace('\'', r"'\''"))).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_after_the_limit() {
        let mut command = Command::new("sleep");
        command.arg("5");
        let started = Instant::now();
        assert!(run(command, Duration::from_millis(200)).unwrap().is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// 띄운 프로그램이 다시 띄운 것이 출력을 쥐고 있어도 시간이 지나면 돌아온다.
    #[test]
    fn whole_group_stops_after_the_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 5 & wait"]);
        let started = Instant::now();
        assert!(capture_group(command, Duration::from_millis(200)).unwrap().status.is_none());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    /// 파이프에 한 번에 들어가지 않는 글도 끝까지 준다.
    #[test]
    fn input_reaches_the_program_whole() {
        let input = "가".repeat(100_000);
        assert!(capture_with(Command::new("cat"), input.clone(), Duration::from_secs(5)).unwrap().stdout == input);
    }

    #[test]
    fn quoted_words_reach_the_program_unchanged() {
        let words = ["printf", "%s|", "a b", "it's", "$HOME \"x\"", "한글"].map(String::from);
        let mut command = Command::new("sh");
        command.args(["-c", &quoted(&words)]);
        assert_eq!(capture(command, Duration::from_secs(5)).unwrap().stdout, "a b|it's|$HOME \"x\"|한글|");
    }
}
