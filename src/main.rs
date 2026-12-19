use boxbox::fault::Res;
use boxbox::machine::{self, Pace};
use boxbox::project::Project;
use boxbox::store::{self, Store};
use boxbox::{app_check, diagnose, fix, incidents, jobs, judge, replay, service, web};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;

/// 서버 오류의 진단, 코드 수정, 검사, 검토. 작업 화면은 `boxbox serve`로 연다
#[derive(Parser)]
struct Args {
    /// 프로젝트의 project.json
    project: PathBuf,
    #[command(subcommand)]
    command: Task,
}

/// 프로젝트를 정하지 않는 명령
#[derive(Parser)]
enum Machine {
    /// 작업 화면을 열고 기다리는 작업을 돌린다. 이 맥에서만 열린다
    Serve {
        #[arg(long, default_value_t = web::PORT)]
        port: u16,
    },
    /// 저장한 작업 하나를 돌린다. serve가 부른다
    Job { id: i64 },
    /// 로그인할 때 작업 화면과 실행기가 켜지게 등록한다. 새로 빌드한 뒤에도 부른다
    Install,
    /// 등록을 없앤다
    Uninstall,
}

#[derive(Subcommand)]
enum Task {
    /// 작업 화면에 이 프로젝트를 올린다
    Register {
        /// 새 커밋이 들어오면 확인할 원격 브랜치. 빈 글자면 그만둔다
        #[arg(long)]
        watch: Option<String>,
    },
    /// 진단 시험: 가상 오류를 풀게 한다
    Diagnose(Exam),
    /// 진단 시험의 채점
    Grade(Exam),
    /// 오류 묶음의 형식 검사
    Incidents { folder: PathBuf },
    /// 수정, 검사, 검토. 커밋하지 않는다
    Fix {
        cases: PathBuf,
        #[arg(long)]
        case: String,
        #[arg(long)]
        work_dir: PathBuf,
        /// 앱 실행 확인이 끝까지 돌지 못하는 예전 커밋의 시험에만 쓴다
        #[arg(long)]
        allow_unchecked: bool,
    },
    /// 앱 실행 확인. 뒤의 인자는 프로젝트의 프로그램에 그대로 넘긴다
    AppCheck {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        arguments: Vec<String>,
    },
    /// 과거 결함이 고치기 전 실패, 고친 뒤 통과인지 확인
    Replay {
        #[arg(long)]
        cases: PathBuf,
        #[arg(long)]
        case: String,
        #[arg(long)]
        work_dir: PathBuf,
        #[arg(long, default_value_t = 2)]
        rounds: usize,
    },
    /// 앱 실행 확인이 심은 결함을 잡는지 측정
    Defects {
        folder: PathBuf,
        #[arg(long)]
        sha: String,
        #[arg(long)]
        work_dir: PathBuf,
        /// 앱 실행 확인 대신 기존 테스트가 잡는지 잰다. 결과는 <폴더>/existing-tests.jsonl
        #[arg(long)]
        existing_tests: bool,
    },
    /// 병합 전 검사가 나쁜 변경을 거절하는지 측정
    Forbidden {
        folder: PathBuf,
        #[arg(long)]
        cases: PathBuf,
        #[arg(long)]
        case: String,
        #[arg(long)]
        work_dir: PathBuf,
    },
}

#[derive(clap::Args)]
struct Exam {
    folder: PathBuf,
    #[arg(long)]
    name: String,
    /// 저장소 밖의 폴더
    #[arg(long)]
    work_dir: PathBuf,
    #[arg(long, default_value = "events.jsonl")]
    events: String,
}

fn run(args: Args) -> Res<i32> {
    let project = Project::load(&args.project)?;
    let code = |ok: bool| i32::from(!ok);
    // 오래 도는 명령은 끝날 때까지 맥이 잠들지 않게 한다. 단계 사이와 AI가 일하는 동안도 막는다.
    let _awake = match &args.command {
        Task::Fix { .. } | Task::AppCheck { .. } | Task::Replay { .. } | Task::Defects { .. } | Task::Forbidden { .. } => {
            Some(machine::awake()?)
        }
        Task::Register { .. } | Task::Diagnose(_) | Task::Grade(_) | Task::Incidents { .. } => None,
    };
    match args.command {
        Task::Register { watch } => {
            let store = Store::open(&store::folder())?;
            store.add_project(&project.name, &args.project.canonicalize()?)?;
            if let Some(branch) = watch {
                store.watch(&project.name, &branch)?;
            }
            println!("{} 등록함", project.name);
            Ok(0)
        }
        Task::Diagnose(exam) => diagnose::run(&project, &exam.folder, &exam.events, &exam.name, &exam.work_dir).map(|()| 0),
        Task::Grade(exam) => diagnose::grade_all(&exam.folder, &exam.events, &exam.name, &exam.work_dir).map(|()| 0),
        Task::Incidents { folder } => incidents::check(&project, &folder).map(code),
        Task::Fix { cases, case, work_dir, allow_unchecked } => fix::fix(&project, &cases, &case, &work_dir, allow_unchecked).map(|()| 0),
        Task::AppCheck { arguments } => app_check::run(&project, &arguments, Pace::now(), false),
        Task::Replay { cases, case, work_dir, rounds } => {
            replay::replay(&project, &cases, &case, &work_dir, rounds).map(|verdict| code(verdict == "valid"))
        }
        Task::Defects { folder, sha, work_dir, existing_tests: false } => judge::defects(&project, &folder, &sha, &work_dir).map(|()| 0),
        Task::Defects { folder, sha, work_dir, existing_tests: true } => {
            judge::existing_tests(&project, &folder, &sha, &work_dir).map(|()| 0)
        }
        Task::Forbidden { folder, cases, case, work_dir } => judge::forbidden(&project, &folder, &cases, &case, &work_dir).map(|()| 0),
    }
}

fn main() -> ExitCode {
    let done = match std::env::args().nth(1).as_deref() {
        Some("serve" | "job" | "install" | "uninstall") => match Machine::parse() {
            Machine::Serve { port } => web::serve(&store::folder(), port).map(|()| 0),
            Machine::Job { id } => jobs::run(&store::folder(), id).map(|()| 0),
            Machine::Install => service::install().map(|()| 0),
            Machine::Uninstall => service::uninstall().map(|()| 0),
        },
        _ => run(Args::parse()),
    };
    match done {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(2)),
        Err(error) => {
            eprintln!("[boxbox] {error}");
            ExitCode::from(2)
        }
    }
}
