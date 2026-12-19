//! 문제 파일(cases.jsonl)과 결과 파일. 한 줄에 JSON 하나다.
use crate::fault::{Res, other};
use serde_json::Value;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn read_lines(path: &Path) -> Res<Vec<Value>> {
    fs::read_to_string(path)?.lines().filter(|line| !line.trim().is_empty()).map(|line| Ok(serde_json::from_str(line)?)).collect()
}

pub fn append_line(path: &Path, row: &Value) -> Res<()> {
    writeln!(File::options().create(true).append(true).open(path)?, "{row}")?;
    Ok(())
}

pub fn load_case(path: &Path, id: &str) -> Res<Value> {
    let mut found: Vec<Value> = read_lines(path)?.into_iter().filter(|row| row["id"] == id).collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        count => other(format!("{id}: 문제가 {count}건입니다({}).", path.display())),
    }
}

/// 문제에 적힌 글자 값.
pub fn field<'a>(case: &'a Value, key: &str) -> Res<&'a str> {
    case[key].as_str().map_or_else(|| other(format!("문제에 {key}가 없습니다")), Ok)
}

/// 비공개 검사를 사본에 넣을 자리.
pub fn check_target(source: &Path, case: &Value) -> Res<PathBuf> {
    let class = field(case, "test_class")?;
    let package = class.rsplit_once('.').map_or("", |(package, _)| package).replace('.', "/");
    let name = Path::new(field(case, "check")?).file_name().unwrap_or_default();
    Ok(source.join(field(case, "project_dir")?).join("src/test/java").join(package).join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::folder;
    use serde_json::json;

    fn case() -> Value {
        json!({"id": "T-1", "fail_to_pass": {"rejects": "expected: 3"}, "pass_to_pass": ["keeps"]})
    }

    #[test]
    fn missing_or_duplicate_id_is_refused() {
        let path = folder("replay-test").join("cases.jsonl");
        append_line(&path, &case()).unwrap();
        assert_eq!(load_case(&path, "T-1").unwrap(), case());
        assert!(load_case(&path, "T-2").is_err());
        append_line(&path, &case()).unwrap();
        assert!(load_case(&path, "T-1").is_err());
    }
}
