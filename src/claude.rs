//! 격리한 Claude 실행. 소스 사본만 읽고, 저장소와 정답과 개인 규칙과 기록은 샌드박스가 막는다.
use crate::fault::{Res, environment, other};
use crate::isolation::tail;
use crate::process;
use crate::project::home;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(900);
/// AI에게 줄 수 있는 도구. 파일만 다룬다. 이 격리는 열쇠고리를 막지 못해(Claude가 로그인에 쓴다) 명령을 실행하는 도구가 있으면
/// 열쇠고리의 GitHub 토큰을 읽을 수 있다.
const TOOLS: [&str; 5] = ["Read", "Grep", "Glob", "Edit", "Write"];

pub fn text() -> Value {
    json!({"type": "string"})
}

pub fn texts() -> Value {
    json!({"type": "array", "items": text()})
}

/// 모든 칸이 있어야 하는 답의 형식.
pub fn schema(properties: &[(&str, Value)]) -> Value {
    let names: Vec<&str> = properties.iter().map(|(name, _)| *name).collect();
    let properties: Map<String, Value> = properties.iter().map(|(name, value)| (name.to_string(), value.clone())).collect();
    json!({"type": "object", "properties": properties, "required": names, "additionalProperties": false})
}

fn denied_paths() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = [
        "projects",
        "Desktop",
        "Documents",
        "Downloads",
        ".Trash",
        ".codex",
        ".aws",
        ".ssh",
        ".claude/CLAUDE.md",
        ".claude/rules",
        ".claude/projects",
        ".claude/agent-logs",
        ".claude/history.jsonl",
        ".claude/file-history",
        ".claude/paste-cache",
        "Library/Caches/boxbox",
        "Library/Application Support/boxbox",
        // 옛 이름의 폴더. 5단계에서 없앰
        "Library/Caches/ai-workflow",
        "Library/Application Support/ai-workflow",
    ]
    .iter()
    .map(|name| home().join(name))
    .collect();
    paths.extend(["/private/tmp", "/private/var/folders"].map(PathBuf::from));
    paths
}

fn sandbox(source: &Path, denied: &[PathBuf]) -> Vec<String> {
    let rules: String = denied.iter().map(|path| format!("(deny file-read-data (subpath \"{}\"))", path.display())).collect();
    // claude가 뜰 때 자기 임시 폴더를 연다. 폴더 자체만 열고 안의 파일은 막는다.
    let own = format!("(allow file-read-data (literal \"/private/tmp/claude-{}\"))", unsafe { libc::getuid() });
    let keep = format!("(deny file-write* (subpath \"{}\"))", home().join("projects").display());
    let allow = format!("(allow file-read-data (subpath \"{}\"))", source.display());
    ["sandbox-exec", "-p", &format!("(version 1)(allow default){rules}{own}{keep}{allow}")].map(String::from).to_vec()
}

/// 이 세션과 계정의 값은 넘기지 않는다.
fn passes(key: &str) -> bool {
    !["CLAUDE", "ANTHROPIC", "AWS", "GH_", "GITHUB"].iter().any(|prefix| key.starts_with(prefix))
}

pub struct Question<'a> {
    pub source: &'a Path,
    pub model: &'a str,
    pub system: &'a str,
    pub prompt: &'a str,
    pub schema: &'a Value,
    pub tools: &'a str,
    pub options: &'a [&'a str],
}

/// 답 전체. 정해진 형식의 답은 structured_output에 있다. 답을 받지 못하면 환경 문제다.
pub fn ask(question: &Question) -> Res<Value> {
    if let Some(tool) = question.tools.split(',').find(|tool| !tool.is_empty() && !TOOLS.contains(tool)) {
        return other(format!("AI에게 줄 수 없는 도구: {tool}"));
    }
    let source = question.source.canonicalize()?;
    let prefix = sandbox(&source, &denied_paths());
    let mut command = Command::new(&prefix[0]);
    command
        .args(&prefix[1..])
        .args([
            "claude",
            "-p",
            "--safe-mode",
            "--tools",
            question.tools,
            "--strict-mcp-config",
            "--setting-sources",
            "",
            "--no-session-persistence",
            "--output-format",
            "json",
            "--model",
            question.model,
            "--system-prompt",
            question.system,
            "--json-schema",
            &question.schema.to_string(),
        ])
        .args(question.options)
        .arg(question.prompt)
        .current_dir(&source)
        .env_clear()
        .envs(std::env::vars().filter(|(key, _)| passes(key)));
    let done = process::capture(command, LIMIT)?;
    let reply: Value = serde_json::from_str(&done.stdout).unwrap_or_default();
    let answered =
        done.status.is_some_and(|status| status.success()) && reply["is_error"] != true && reply["structured_output"].is_object();
    if !answered {
        let code = done.status.map_or("시간 초과".into(), |status| status.to_string());
        return environment(format!("Claude의 답을 받지 못함({code}): {}", tail(&done.stderr, 200)));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{folder, keychain, tree};

    #[test]
    fn only_the_source_copy_is_readable() {
        let root = folder("diagnose-test");
        tree(&root, &[("source/a.txt", "source"), ("answers.jsonl", "answer")]);
        let prefix = sandbox(&root.join("source"), std::slice::from_ref(&root));
        let read = |name: &str| Command::new(&prefix[0]).args(&prefix[1..]).arg("cat").arg(root.join(name)).output().unwrap();
        assert_eq!(read("source/a.txt").stdout, b"source");
        assert!(!read("answers.jsonl").status.success());
    }

    #[test]
    fn repository_and_personal_rules_are_denied() {
        for path in ["projects/any", ".claude/CLAUDE.md", ".claude/projects/x", ".ssh/id"] {
            assert!(denied_paths().iter().any(|denied| home().join(path).starts_with(denied)), "{path}");
        }
    }

    /// 다른 작업의 소스 사본과 기록. 옛 이름의 폴더가 남아 있는 동안에는 그것도 막는다.
    #[test]
    fn other_jobs_and_records_are_denied_under_both_names() {
        for name in ["boxbox", "ai-workflow"] {
            for folder in ["Library/Caches", "Library/Application Support"] {
                let path = home().join(folder).join(name).join("any");
                assert!(denied_paths().iter().any(|denied| path.starts_with(denied)), "{}", path.display());
            }
        }
    }

    /// 이 격리에서 명령을 실행하면 열쇠고리가 읽힌다. Claude가 자기 로그인을 거기서 읽어 막을 수 없다.
    /// 그래서 AI에게 명령을 실행하는 도구를 주지 않는다. 파일을 읽는 도구로 열쇠고리 파일을 열어도 토큰은 잠긴 채다.
    #[test]
    fn keychain_is_open_to_commands_so_the_ai_gets_no_command_tool() {
        let token = "github_pat_FAKE_claude";
        let file = keychain("shop/shop", token);
        let (prefix, name) = (sandbox(file.parent().unwrap(), &denied_paths()), file.display().to_string());
        let run = |program: &[&str]| Command::new(&prefix[0]).args(&prefix[1..]).args(program).output().unwrap().stdout;
        let read = ["/usr/bin/security", "find-generic-password", "-s", "boxbox-github", "-a", "shop/shop", "-w", &name];
        assert_eq!(run(&read), format!("{token}\n").as_bytes());
        let bytes = run(&["cat", &name]);
        assert!(!bytes.is_empty() && !bytes.windows(token.len()).any(|part| part == token.as_bytes()));
        // 없는 폴더라 Claude는 어느 쪽에서도 뜨지 않는다.
        let refused = |tools: &str| {
            let question =
                Question {
                    source: Path::new("/없는/폴더"), model: "", system: "", prompt: "", schema: &json!({}), tools, options: &[]
                };
            ask(&question).unwrap_err().to_string().contains("도구")
        };
        for tools in ["Bash", "Read,Bash", "Read,Task", "default", "Read, Bash"] {
            assert!(refused(tools), "{tools}");
        }
        for tools in ["", "Read,Grep,Glob", "Read,Grep,Glob,Edit,Write"] {
            assert!(!refused(tools), "{tools}");
        }
    }

    #[test]
    fn session_variables_are_not_passed() {
        assert!(passes("PATH") && passes("HOME"));
        assert!(
            !["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "AWS_PROFILE", "GITHUB_TOKEN", "ANTHROPIC_API_KEY"].iter().any(|key| passes(key))
        );
    }
}
