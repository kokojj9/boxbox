//! 개인정보나 키처럼 보이는 글자. 저장하거나 AI에 넘기기 전에 가리고, AI가 더한 변경에서 찾는다.
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;

static SENSITIVE: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
        ("이메일", r"[\w.+-]+@[\w-]+\.[a-z]{2,}"),
        ("전화번호", r"\b01[016789]-?\d{3,4}-?\d{4}\b"),
        ("주민등록번호", r"\b\d{6}-[1-4]\d{6}\b"),
        ("AWS 키", r"\bAKIA[0-9A-Z]{16}\b"),
        ("비밀번호나 키", r#"(?i)(password|secret|token|api_?key)\w*\s*=\s*"[^"$]{8,}""#),
    ]
    .into_iter()
    .map(|(name, pattern)| (name, Regex::new(pattern).unwrap()))
    .collect()
});

/// 개인정보나 키처럼 보이는 글자를 가린다.
pub fn masked(value: &Value) -> Value {
    match value {
        Value::Object(items) => items.iter().map(|(key, item)| (key.clone(), masked(item))).collect(),
        Value::Array(items) => items.iter().map(masked).collect(),
        Value::String(text) => json!(masked_text(text)),
        _ => value.clone(),
    }
}

pub fn masked_text(text: &str) -> String {
    SENSITIVE.iter().fold(text.to_string(), |text, (name, pattern)| pattern.replace_all(&text, format!("({name})")).into_owned())
}

/// 글에 있는 개인정보나 키처럼 보이는 값의 종류.
pub fn kinds_in(text: &str) -> Vec<&'static str> {
    SENSITIVE.iter().filter(|(_, pattern)| pattern.is_match(text)).map(|(name, _)| *name).collect()
}

pub fn sensitive(diff: &str) -> Vec<String> {
    let added: Vec<&str> = diff.lines().filter(|line| line.starts_with('+') && !line.starts_with("+++")).collect();
    SENSITIVE
        .iter()
        .filter(|(_, pattern)| added.iter().any(|line| pattern.is_match(line)))
        .map(|(name, _)| format!("{name}처럼 보이는 값이 더해짐"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_personal_or_secret_values_are_found() {
        for line in [
            r#""kim@example.com""#,
            r#""010-1234-5678""#,
            r#""900101-1234567""#,
            r#"key = "AKIAABCDEFGHIJKLMNOP""#,
            r#"password = "hunter2hunter2""#,
        ] {
            assert!(!sensitive(&format!("+++ b/A.java\n+  {line};")).is_empty(), "{line}");
        }
        assert!(
            sensitive(
                "+++ b/A.java\n+ String password = settings.password();\n- \"010-1234-5678\"\n+ LocalDate.of(2026, 12, 16); // 2026-12-16"
            )
            .is_empty()
        );
    }
}
