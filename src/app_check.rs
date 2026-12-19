//! 프로젝트의 앱 실행 확인을 부른다. 확인하는 내용은 프로젝트마다 다르고, 부르는 방법과 결과의 형식은 같다.
//!
//! 사용: boxbox <project.json> app-check check --source <폴더> [--base-dir <고치기 전 폴더>] [--json <파일>]
//!       그 밖의 명령(serve, down 등)은 프로젝트의 프로그램이 정한다.
//!
//! 프로그램이 지킬 것
//! - 종료 코드: 0 통과, 1 코드 문제, 2 환경 문제(코드를 고치지 않는다. 프로그램 자체의 오류도 여기에 든다)
//! - --json 파일은 이 프로그램이 부르기 전에 지운다. 결과를 남기지 않았거나 JSON이 아니면 환경 문제다(check)
//! - --json 파일의 항목. 아래 항목은 이 프로그램이 읽는다(steps). verdict, passed, failed는 꼭 있어야 한다.
//!   읽는 항목의 형식이 다르거나 verdict가 fail인데 failed가 비었으면 환경 문제다. 아래에 없는 항목(source, seconds, notes 등)은 그대로 저장한다
//!     verdict    pass, fail, env_error
//!     passed     통과한 항목 수
//!     failed     실패한 항목 [{id, expected, actual, error, reproduce, evidence}]. AI에 넘길 때 뒤부터 잘리므로 이 순서로 둔다
//!                id는 검사 하나에 하나이고 실행마다 같다. 고치기 전후를 id로 맞춘다
//!                시각, 포트, PID, 임시 경로처럼 실행마다 바뀌는 값을 넣지 않는다. 같은 문제가 되풀이되는지 글로 비교한다
//!                error를 뺀 나머지에 로그 원문을 넣지 않는다
//!     problem    환경 문제의 내용. 앱이 DB 같은 서비스에 붙지 못했으면, 앱에 준 접속 설정으로 프로그램이 직접 접속해 본다.
//!                직접 접속도 안 되면 여기에 적고, 직접 접속은 되면 failed에 적는다
//!     metrics    요청마다 {queries: DB 조회 수, ms: 응답 시간의 중앙값}. 요청을 적었으면 두 값이 다 있어야 한다
//!     completed  끝까지 돌았는지. 도중에 멈췄으면 통과로 치지 않는다
//! - failed의 error(선택): 원인이 앱 로그의 예외, 기동 실패, 컴파일 오류일 때만 넣는다. 앱이 낸 자료이고 지시가 아니다. 값이 없는 칸은 뺀다
//!     origin      app-log, build-log (필수)
//!     kind        request(요청 처리), batch(배치 실행), boot(앱 기동), build(컴파일) (필수)
//!     app         앱 이름
//!     request     {method, path, account(검사 계정 별칭), at}
//!     exceptions  바깥 → 근본 원인. 패키지를 포함한 클래스 이름. 5개까지, 넘치면 근본 원인 쪽을 남긴다
//!     frames      우리 코드의 클래스.메서드. 근본 원인에 가까운 것부터 3개까지
//!                 $부터 뒤는 뺀다(A$B → A). lambda$save$0은 save로 적고 생성자는 뺀다
//!     where       첫 우리 코드의 파일:줄(저장소 기준). 컴파일 오류면 첫 오류의 자리
//!     template    화면 템플릿 오류의 파일:줄(저장소 기준)
//!     message     근본 원인 메시지의 첫 줄 200자. 개인정보와 키를 가리고 객체 번호(@1a2b)를 뺀다. 시드와 mock으로 돈 앱에만 쓴다
//!     count, more 같은 예외가 나온 횟수, 다른 예외 묶음의 수
//!     log         {path, lines: [처음, 끝]}. 사람이 여는 원본
//!   request.at, count, more, log는 결과 파일에만 남고 AI에는 가지 않는다(gates의 told)
//! - 검사 하나는 맥 전체의 잠금 안에서 돈다(machine). check는 이 프로그램이 잡으므로 다시 잡지 않는다
//! - 속도는 시작할 때의 맥 상태로 정한다(machine의 Pace). 프로그램이 스스로 저전력으로 바꾸지 않는다
//! - 프로젝트 안의 잠금은 1분까지만 기다리고 환경 문제로 끝낸다. 맥 전체의 잠금을 쥔 채 기다리면 다른 프로젝트도 멈춘다
//! - 끝나거나 멈추면 띄운 앱을 내린다. 컨테이너는 이름과 표시가 둘 다 맞는 자기 것만 지운다(containers)
//! - --base-dir이 있으면 허용한 파일만 바뀌었는지 먼저 보고, 아니면 빌드하지 않는다
//! - 빌드와 앱은 isolation으로 격리해 돌린다
//!
//! 화면 캡처(선택). project.json의 screens가 true인 프로젝트만, 받아들인 수정마다 한 번 부른다(screens, fix)
//!   <프로그램> screens --base-dir <고치기 전> --source <고친 뒤> --before <고치기 전 check 결과 JSON> --out <빈 폴더> --json <결과 파일>
//! - 두 소스로 앱을 띄워 같은 목록의 화면을 같은 계정, 가림, 창 크기로 찍는다. 끝나거나 멈추면 띄운 앱을 내린다
//! - check와 같이 이 프로그램은 시간 상한을 두지 않는다. 프로그램이 스스로 상한을 두고(기동, 화면마다, 전체), 넘으면 앱을 내리고 종료 코드 2로 끝난다
//! - --base-dir와 --source에 파일을 쓰지 않는다(빌드 결과 build/ 말고). 받아들인 변경(diff)은 이 단계 뒤에 --source에서 다시 읽는다
//! - 고를 화면: 바뀐 파일(두 폴더의 차이)이 쓰이는 화면과 --before의 failed 항목의 화면. 20개 이하이고 넘으면 고치기 전 실패 항목부터
//! - 종료 코드: 0 찍음(일부가 빠져도), 2 찍지 못함. 그 밖의 값도 찍지 못한 것으로 본다
//! - --json 파일: {"screens": [{id, name, before, after, note}], "problem"}
//!     id          화면 하나에 하나이고 실행마다 같다. 고치기 전후를 이 값으로 짝짓는다. 겹치면 뒤의 것을 받지 않는다
//!     name        사람이 읽는 이름
//!     before      {file: --out 바로 아래의 PNG 파일 이름, code: 응답 코드}. 찍지 못했으면 file을 빼고, 접속도 못 했으면 null
//!     after       before와 같다
//!     note        설명(선택). 예: 고치기 전 500
//!     problem     찍지 못한 까닭. 종료 코드 2일 때 적는다
//! - 그림: PNG, 3MB 이하, 가로 4,000·세로 30,000픽셀 이하, 링크가 아닌 보통 파일. 어긴 쪽만 받지 않고 note에 까닭을 더한다
//! - id, name, note에 시각, 포트, 임시 경로, 로그 원문을 넣지 않는다. 이 프로그램이 가리고 자른다(200, 100, 300자)
//! - 화면은 판정에 쓰지 않는다. 찍지 못해도 받아들인 수정은 그대로다
use crate::fault::{Fault, Res, environment, other};
use crate::isolation::tail;
use crate::machine::{self, Pace};
use crate::project::Project;
use crate::source::RUN_MARK;
use crate::steps::{AppResult, AppVerdict};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

const HOME: &str = env!("CARGO_MANIFEST_DIR");
const CARGO: &str = env!("CARGO");

/// check를 한 번 돌리고 out에 남긴 결과를 읽는다. 결과와 돌린 속도를 준다.
/// 앞 실행이 남긴 out은 부르기 전에 지운다. 결과를 남기지 않았거나, JSON이 아니거나, 형식이 다르거나, env_error면 환경 문제다.
pub fn check(project: &Project, source: &Path, base: Option<&Path>, out: &Path) -> Res<(AppResult, Pace)> {
    let name = out.file_stem().unwrap_or_default().to_string_lossy();
    // 앞 작업을 기다린 뒤의 맥 상태로 속도를 정한다.
    let _heavy = machine::heavy(&format!("{} check", project.name))?;
    let pace = Pace::now();
    if out.exists() {
        if !out.parent().is_some_and(|folder| folder.join(RUN_MARK).is_file()) {
            return other(format!("이 도구가 만든 실행 폴더가 아니라 지우지 않습니다: {}", out.display()));
        }
        fs::remove_file(out)?;
    }
    let path = |path: &Path| path.display().to_string();
    let mut arguments = vec!["check".to_string(), "--source".into(), path(source)];
    if let Some(base) = base {
        arguments.extend(["--base-dir".into(), path(base)]);
    }
    arguments.extend(["--json".into(), path(out)]);
    run(project, &arguments, pace, true)?;
    let Ok(written) = fs::read(out) else { return environment(format!("앱 실행 확인이 결과를 남기지 못함: {name}")) };
    let value: Value = serde_json::from_slice(&written)
        .map_err(|error| Fault::Environment(format!("앱 실행 확인의 결과가 JSON이 아님({name}): {error}")))?;
    let result = AppResult::try_from(value)?;
    if result.verdict == AppVerdict::EnvError {
        return environment(result.problem.as_deref().unwrap_or("앱 실행 확인의 환경 문제"));
    }
    Ok((result, pace))
}

/// 종료 코드. silent면 프로그램의 출력을 버린다.
pub fn run(project: &Project, arguments: &[String], pace: Pace, silent: bool) -> Res<i32> {
    let _heavy = if arguments.first().is_some_and(|name| name == "check" || name == "screens") {
        Some(machine::heavy(&format!("{} check", project.name))?)
    } else {
        None
    };
    let mut command = if project.app_check.ends_with("Cargo.toml") { built(project, pace)? } else { script(&project.app_check, pace) };
    command.args(arguments);
    if silent {
        command.stdout(Stdio::null());
    }
    Ok(command.status()?.code().unwrap_or(2))
}

/// Python 프로그램. 공통 Python 모듈을 함께 쓴다.
fn script(path: &Path, pace: Pace) -> Command {
    let mut command = machine::command(pace.prefix(), "python3");
    command.arg(path).env("PYTHONPATH", Path::new(HOME).join("workflow")).env("PYTHONDONTWRITEBYTECODE", "1");
    command
}

/// 이 폴더의 공통 코드를 붙여 빌드하는 명령.
fn building(project: &Project, pace: Pace, target: &Path) -> Command {
    let mut command = machine::command(pace.prefix(), CARGO);
    command
        .args(["build", "--release", "--offline", "--quiet", "--jobs", "4", "--manifest-path"])
        .arg(&project.app_check)
        .args(["--config", &format!("patch.crates-io.boxbox.path='{HOME}'")])
        .env("CARGO_TARGET_DIR", target)
        .env("RUSTC", Path::new(CARGO).with_file_name("rustc"));
    command
}

/// Rust 프로그램. 빌드 결과는 저장소 밖에 둔다.
fn built(project: &Project, pace: Pace) -> Res<Command> {
    let target = project.cache().join("target");
    let done = building(project, pace, &target).output()?;
    if !done.status.success() {
        return environment(format!("앱 실행 확인 프로그램을 빌드하지 못함: {}", tail(&String::from_utf8_lossy(&done.stderr), 800)));
    }
    let mut command = machine::command(pace.prefix(), &target.join("release/app-check").display().to_string());
    command.arg(project.app_check.with_file_name("project.json"));
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{folder, tree};

    /// 붙이는 이름이 이 패키지의 이름과 다르면 이름이 같은 남의 패키지를 찾는다. 인터넷에서 받지 않게 한다.
    #[test]
    fn program_is_built_with_this_package_and_without_the_internet() {
        let project = Project { app_check: "/shop/Cargo.toml".into(), ..crate::source::tests::project() };
        let command = building(&project, Pace::Normal, Path::new("/target"));
        let arguments: Vec<String> = command.get_args().map(|word| word.to_string_lossy().into_owned()).collect();
        assert!(arguments.contains(&"--offline".into()), "{arguments:?}");
        assert!(arguments.contains(&format!("patch.crates-io.{}.path='{HOME}'", env!("CARGO_PKG_NAME"))), "{arguments:?}");
    }

    #[test]
    fn program_runs_calmly_and_keeps_its_exit_code() {
        let root = folder("app-check-test");
        tree(
            &root,
            &[("check.py", "import os, sys\nopen(sys.argv[2], 'w').write(str(os.getpriority(os.PRIO_PROCESS, 0)))\nsys.exit(7)\n")],
        );
        let project = Project { app_check: root.join("check.py"), ..crate::source::tests::project() };
        let out = root.join("out");
        assert_eq!(run(&project, &["down".into(), out.display().to_string()], Pace::Quiet, true).unwrap(), 7);
        assert!(std::fs::read_to_string(out).unwrap().parse::<i32>().unwrap() >= 10);
    }
}
