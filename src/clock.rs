//! 지금 시각.

/// 형식은 date 명령의 것이다.
pub fn now(format: &str) -> String {
    let done = std::process::Command::new("date").arg(format!("+{format}")).output();
    done.map(|done| String::from_utf8_lossy(&done.stdout).trim().to_string()).unwrap_or_default()
}
