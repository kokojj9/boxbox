//! 받아들인 수정의 고치기 전후 화면. 프로젝트의 프로그램이 찍고(app_check의 screens 명령), 여기서 받아 실행 폴더에 남긴다.
//!
//! - 판정에 쓰지 않는다. 찍지 못하면 까닭만 남긴다(fix)
//! - 프로그램이 낸 파일 이름과 글은 믿지 않는다. 파일은 이 프로그램이 정한 이름으로 옮기고, 글은 가리고 자른다
//! - 남기는 곳은 실행 폴더의 screens다. 소스 사본을 지울 때 남기고(source), 모두 합쳐 ALL_BYTES를 넘으면 오래된 실행의 것부터 지운다
use crate::app_check;
use crate::fault::{Res, other};
use crate::machine::{self, Pace};
use crate::privacy::masked_text;
use crate::project::Project;
use crate::source::{RUN_MARK, SCREENS};
use crate::steps::{AppResult, Screen, Screens, Shot};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path};

/// 실행 폴더들의 screens를 모두 합친 상한.
pub const ALL_BYTES: u64 = 1_000_000_000;
/// 한 작업에서 받는 화면의 수.
const MOST: usize = 20;
/// 그림 하나의 상한.
const FILE_BYTES: u64 = 3_000_000;
const WIDTH: u32 = 4_000;
const HEIGHT: u32 = 30_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
/// 프로그램이 찍어 두는 곳. 받은 뒤 지운다.
const RAW: &str = "screens-raw";

/// 고치기 전(base)과 고친 뒤(source)의 화면을 찍게 하고 run/screens에 받는다.
/// 프로그램이 찍지 못했으면(종료 코드, 결과 파일, 형식) 까닭만 담아 준다. 이 프로그램이 할 일을 못 하면(파일 쓰기 등) 오류다.
pub fn take(project: &Project, base: &Path, source: &Path, before: &AppResult, run: &Path) -> Res<Screens> {
    if !run.join(RUN_MARK).is_file() {
        return other(format!("이 도구가 만든 실행 폴더가 아닙니다: {}", run.display()));
    }
    let (raw, kept, out, told) = (run.join(RAW), run.join(SCREENS), run.join("screens.json"), run.join("screens-before.json"));
    for folder in [&raw, &kept] {
        if fs::symlink_metadata(folder).is_ok() {
            fs::remove_dir_all(folder)?;
        }
    }
    if out.exists() {
        fs::remove_file(&out)?;
    }
    fs::create_dir_all(&raw)?;
    fs::write(&told, Value::from(before.clone()).to_string())?;
    let path = |path: &Path| path.display().to_string();
    let arguments = [
        "screens",
        "--base-dir",
        &path(base),
        "--source",
        &path(source),
        "--before",
        &path(&told),
        "--out",
        &path(&raw),
        "--json",
        &path(&out),
    ]
    .map(String::from);
    // 앞 작업을 기다린 뒤의 맥 상태로 속도를 정한다.
    let _heavy = machine::heavy(&format!("{} screens", project.name))?;
    let code = app_check::run(project, &arguments, Pace::now(), true)?;
    let written = fs::read(&out).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
    let taken = match written {
        _ if !fs::symlink_metadata(&raw).is_ok_and(|found| found.is_dir()) => failed("찍어 둔 폴더가 없거나 폴더가 아님".into()),
        Some(value) if code == 0 => received(&value, &raw, &kept)?,
        Some(value) if value["problem"].is_string() => failed(clean(value["problem"].as_str().unwrap_or_default(), 300)),
        _ if code != 0 => failed(format!("화면 캡처 프로그램이 종료 코드 {code}로 끝남")),
        _ => failed("화면 캡처가 결과를 남기지 못했거나 결과가 JSON이 아님".into()),
    };
    if fs::symlink_metadata(&raw).is_ok() {
        fs::remove_dir_all(&raw)?;
    }
    Ok(taken)
}

fn failed(problem: String) -> Screens {
    Screens { problem: Some(problem), ..Default::default() }
}

/// 앱이 낸 글. 가린 뒤 제어 문자를 빼고 자른다. 자른 뒤에 가리면 반쯤 잘린 값이 가려지지 않는다.
fn clean(text: &str, length: usize) -> String {
    masked_text(text).chars().filter(|letter| !letter.is_control()).take(length).collect()
}

/// 결과 파일의 목록을 읽고 파일을 이 프로그램의 이름으로 옮긴다. 받지 않은 파일은 그 쪽의 file을 비우고 note에 까닭을 적는다.
fn received(value: &Value, raw: &Path, kept: &Path) -> Res<Screens> {
    let Some(items) = value["screens"].as_array() else { return Ok(failed("결과에 screens 목록이 없음".into())) };
    let mut taken = Screens { problem: value["problem"].as_str().map(|problem| clean(problem, 300)), ..Default::default() };
    let (mut seen, mut odd) = (BTreeSet::new(), 0);
    fs::create_dir_all(kept)?;
    for item in items {
        let (Some(id), Some(name)) = (item["id"].as_str().map(|id| clean(id, 200)), item["name"].as_str()) else {
            odd += 1;
            continue;
        };
        if id.is_empty() || !seen.insert(id.clone()) {
            odd += 1;
            continue;
        }
        if taken.screens.len() == MOST {
            taken.more += 1;
            continue;
        }
        let number = taken.screens.len() + 1;
        let mut notes: Vec<String> = item["note"].as_str().map(|note| clean(note, 300)).into_iter().collect();
        let mut side = |key: &str, label: &str| -> Res<Option<Shot>> {
            let given = &item[key];
            if !given.is_object() {
                return Ok(None);
            }
            let mut shot = Shot { file: None, code: given["code"].as_i64() };
            if let Some(file) = given["file"].as_str() {
                match png(raw, file) {
                    Ok(bytes) => {
                        let name = format!("{number:02}-{key}.png");
                        fs::write(kept.join(&name), bytes)?;
                        shot.file = Some(name);
                    }
                    Err(why) => notes.push(format!("{label} 파일을 받지 않음: {why}")),
                }
            }
            Ok(Some(shot))
        };
        let (before, after) = (side("before", "고치기 전")?, side("after", "고친 뒤")?);
        let note = (!notes.is_empty()).then(|| notes.join(". "));
        taken.screens.push(Screen { id, name: clean(name, 100), before, after, note });
    }
    if odd > 0 {
        let refused = format!("형식이 다르거나 id가 겹친 항목 {odd}개를 받지 않음");
        taken.problem = Some(taken.problem.map_or(refused.clone(), |problem| format!("{problem}. {refused}")));
    }
    Ok(taken)
}

/// --out 바로 아래의 PNG 파일. 아니면 까닭.
fn png(raw: &Path, name: &str) -> Result<Vec<u8>, String> {
    let single = matches!(Path::new(name).components().collect::<Vec<_>>().as_slice(), [Component::Normal(_)]);
    if !single || name.starts_with('.') || name.contains(['/', '\\']) || name.len() > 100 {
        return Err("--out 바로 아래의 파일 이름이 아님".into());
    }
    let path = raw.join(name);
    let found = fs::symlink_metadata(&path).map_err(|_| "파일이 없음".to_string())?;
    if !found.is_file() {
        return Err("보통 파일이 아님(링크나 폴더)".into());
    }
    if found.len() > FILE_BYTES {
        return Err(format!("3MB를 넘음({}바이트)", found.len()));
    }
    let bytes = fs::read(&path).map_err(|error| error.to_string())?;
    if !bytes.starts_with(PNG) || bytes.get(12..16) != Some(b"IHDR".as_slice()) || bytes.len() < 24 {
        return Err("PNG가 아님".into());
    }
    let size = |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (width, height) = (size(16), size(20));
    if width == 0 || height == 0 || width > WIDTH || height > HEIGHT {
        return Err(format!("크기가 {WIDTH}×{HEIGHT}픽셀 상한 밖({width}×{height})"));
    }
    Ok(bytes)
}

/// 화면에 내줄 그림. 이 프로그램이 정한 이름(01-before.png, 01-after.png)만 받아 경로를 벗어날 수 없다.
/// 폴더와 파일이 링크가 아닌지, 상한 안의 PNG인지 다시 본다.
pub fn file(run: &Path, name: &str) -> Option<Vec<u8>> {
    let numbered = name.is_ascii() && name.len() > 2 && name.as_bytes()[..2].iter().all(u8::is_ascii_digit);
    if !numbered || !matches!(&name[2..], "-before.png" | "-after.png") {
        return None;
    }
    let folder = run.join(SCREENS);
    if !fs::symlink_metadata(&folder).ok()?.is_dir() {
        return None;
    }
    let found = fs::symlink_metadata(folder.join(name)).ok()?;
    if !found.is_file() || found.len() > FILE_BYTES {
        return None;
    }
    let bytes = fs::read(folder.join(name)).ok()?;
    bytes.starts_with(PNG).then_some(bytes)
}

/// work_dir 아래 실행 폴더들의 screens가 most바이트를 넘으면 오래된 실행(실행 폴더 표시의 시각)의 것부터 지운다.
/// 실행 폴더 표시가 있는 곳의 screens 폴더만 본다. 링크는 따라가지 않는다.
/// 읽거나 지우지 못한 폴더는 건너뛰고 다음 실행이 다시 본다. 화면은 증거라 정리가 안 돼도 작업을 막지 않는다.
pub fn limit(work_dir: &Path, most: u64) {
    let Ok(entries) = fs::read_dir(work_dir) else { return };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let (mark, folder) = (entry.path().join(RUN_MARK), entry.path().join(SCREENS));
        let (Ok(marked), true) = (fs::symlink_metadata(&mark), fs::symlink_metadata(&folder).is_ok_and(|found| found.is_dir())) else {
            continue;
        };
        let (Ok(at), Ok(files)) = (marked.modified(), fs::read_dir(&folder)) else { continue };
        let size: u64 = files.flatten().filter_map(|file| file.metadata().ok()).filter(|file| file.is_file()).map(|file| file.len()).sum();
        found.push((at, size, folder));
    }
    found.sort();
    let mut total: u64 = found.iter().map(|(_, size, _)| size).sum();
    for (_, size, folder) in found {
        if total <= most {
            break;
        }
        if fs::remove_dir_all(&folder).is_ok() {
            total -= size;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::tests::held_elsewhere;
    use crate::source::{RUN_MARK, mark_run};
    use crate::steps::{Screen, Shot};
    use crate::testing::{folder, tree};
    use serde_json::{Value, json};
    use std::fs::{self, File};
    use std::path::PathBuf;
    use std::time::{Duration, SystemTime};

    /// 가짜 확인 프로그램. plan의 files를 --out 아래에 만들고(png, wide, big, text, folder, link:<대상>),
    /// result가 있으면 결과 파일에 쓰고, exit로 끝난다. 받은 인자와 --before의 내용을 called.json에 적는다.
    const PROGRAM: &str = r#"import json, os, struct, sys, zlib
args = sys.argv[1:]
value = lambda key: args[args.index(key) + 1]
here = os.path.dirname(os.path.abspath(__file__))
raw, out = value("--out"), value("--json")
json.dump({"args": args, "before": json.load(open(value("--before")))}, open(os.path.join(here, "called.json"), "w"))


def png(width, height):
    rows = b"".join(b"\0" + b"\0\0\0" * width for _ in range(height))
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


plan = json.load(open(os.path.join(here, "plan.json")))
for name, kind in plan["files"].items():
    path = os.path.join(raw, name)
    if kind == "png":
        open(path, "wb").write(png(4, 3))
    elif kind == "wide":
        open(path, "wb").write(png(4001, 1))
    elif kind == "big":
        open(path, "wb").write(png(1, 1) + b"\0" * 3000000)
    elif kind == "text":
        open(path, "w").write("<html>")
    elif kind == "folder":
        os.mkdir(path)
    elif kind.startswith("link:"):
        os.symlink(kind[5:], path)
if "result" in plan:
    json.dump(plan["result"], open(out, "w"))
sys.exit(plan.get("exit", 0))
"#;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x02\0\0\0";

    fn before() -> AppResult {
        AppResult::try_from(json!({"verdict": "fail", "passed": 3, "failed": [{"id": "user.search"}], "completed": true, "notes": ["n"]}))
            .unwrap()
    }

    /// 화면, 실행 폴더, 프로그램 폴더.
    fn taken(plan: Value) -> (Screens, PathBuf, PathBuf) {
        let here = folder("screens-program");
        tree(&here, &[("check.py", PROGRAM), ("plan.json", &plan.to_string())]);
        let project = Project { app_check: here.join("check.py"), ..crate::source::tests::project() };
        let run = folder("screens-run");
        mark_run(&run).unwrap();
        tree(&run, &[("base/a.txt", "a"), ("source/a.txt", "b")]);
        (take(&project, &run.join("base"), &run.join("source"), &before(), &run).unwrap(), run, here)
    }

    fn kept(run: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(run.join("screens"))
            .map(|entries| entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn screens_are_kept_under_names_of_this_tool() {
        let _held = held_elsewhere();
        let result = json!({"screens": [
            {"id": "user.search", "name": "통합 검색", "before": {"file": "검색 전.png", "code": 500}, "after": {"file": "after.png", "code": 200},
                "note": "고치기 전 500"},
            {"id": "user.survey", "name": "설문", "before": null, "after": {"file": "after.png"}}], "problem": null});
        let (taken, run, here) = taken(json!({"files": {"검색 전.png": "png", "after.png": "png"}, "result": result}));
        assert_eq!(taken.problem, None);
        let shot = |file: &str, code| Some(Shot { file: Some(file.into()), code });
        let first = Screen {
            id: "user.search".into(),
            name: "통합 검색".into(),
            before: shot("01-before.png", Some(500)),
            after: shot("01-after.png", Some(200)),
            note: Some("고치기 전 500".into()),
        };
        assert_eq!(
            taken.screens,
            [first, Screen { id: "user.survey".into(), name: "설문".into(), after: shot("02-after.png", None), ..Default::default() }]
        );
        assert_eq!(kept(&run), ["01-after.png", "01-before.png", "02-after.png"]);
        assert!(!run.join("screens-raw").exists());
        let called: Value = serde_json::from_slice(&fs::read(here.join("called.json")).unwrap()).unwrap();
        let path = |name: &str| json!(run.join(name).display().to_string());
        assert_eq!(
            called["args"].as_array().unwrap()[..5],
            [json!("screens"), json!("--base-dir"), path("base"), json!("--source"), path("source")]
        );
        assert_eq!(called["before"], Value::from(before()));
    }

    #[test]
    fn files_outside_the_folder_links_and_non_png_are_refused() {
        let _held = held_elsewhere();
        let bad = ["../outside.png", "/etc/hosts", "link.png", "page.png", "wide.png", "big.png", "folder.png", "none.png", ".hidden.png"];
        let screens: Vec<Value> = (bad.iter().enumerate())
            .map(|(number, file)| json!({"id": format!("s{number}"), "name": "n", "before": {"file": file}, "after": {"file": "ok.png"}}))
            .collect();
        let files = json!({"../outside.png": "png", "link.png": "link:../outside.png", "page.png": "text", "wide.png": "wide", "big.png": "big",
            "folder.png": "folder", ".hidden.png": "png", "ok.png": "png"});
        let (taken, run, _) = taken(json!({"files": files, "result": {"screens": screens}}));
        assert_eq!(taken.screens.len(), bad.len());
        for (screen, file) in taken.screens.iter().zip(bad) {
            assert_eq!(screen.before, Some(Shot::default()), "{file}");
            assert!(screen.note.as_deref().is_some_and(|note| note.contains("고치기 전 파일을 받지 않음")), "{file}: {:?}", screen.note);
            assert!(screen.after.as_ref().is_some_and(|after| after.file.is_some()), "{file}");
        }
        assert!(kept(&run).iter().all(|name| name.ends_with("-after.png")), "{:?}", kept(&run));
    }

    #[test]
    fn texts_are_cleaned_ids_are_unique_and_twenty_at_most() {
        let _held = held_elsewhere();
        let mut screens: Vec<Value> = (0..25)
            .map(|number| json!({"id": format!("s{number}"), "name": format!("화면 {number}"), "after": {"file": "ok.png"}}))
            .collect();
        screens[0]["name"] = json!(format!("kim@example.com\u{1b}[31m{}", "가".repeat(300)));
        screens.push(json!({"id": "s1", "name": "겹침"}));
        screens.push(json!({"id": "s99"}));
        let (taken, run, _) = taken(json!({"files": {"ok.png": "png"}, "result": {"screens": screens}}));
        assert_eq!((taken.screens.len(), taken.more), (20, 5));
        let name = &taken.screens[0].name;
        assert!(name.starts_with("(이메일)") && !name.chars().any(char::is_control) && name.chars().count() == 100, "{name}");
        assert!(taken.problem.as_deref().is_some_and(|problem| problem.contains("2개")), "{:?}", taken.problem);
        assert_eq!(kept(&run).len(), 20);
    }

    #[test]
    fn failure_of_the_program_is_kept_as_a_reason() {
        let _held = held_elsewhere();
        for (plan, expected) in [
            (json!({"files": {"a.png": "png"}, "result": {"screens": [], "problem": "앱이 뜨지 않음"}, "exit": 2}), "앱이 뜨지 않음"),
            (json!({"files": {}, "exit": 2}), "종료 코드 2"),
            (json!({"files": {}}), "결과"),
            (json!({"files": {}, "result": {"problem": null}}), "screens"),
        ] {
            let (taken, run, _) = taken(plan);
            assert!(taken.screens.is_empty() && taken.problem.as_deref().is_some_and(|problem| problem.contains(expected)), "{taken:?}");
            assert!(!run.join("screens-raw").exists() && kept(&run).is_empty());
        }
    }

    #[test]
    fn folder_this_tool_did_not_make_is_refused() {
        let project = Project { app_check: PathBuf::from("/none/check.py"), ..crate::source::tests::project() };
        let run = folder("screens-run");
        assert!(take(&project, &run, &run, &before(), &run).is_err());
    }

    #[test]
    fn only_kept_png_files_are_given_out() {
        let run = folder("screens-run");
        fs::create_dir_all(run.join("screens")).unwrap();
        fs::write(run.join("screens/01-before.png"), PNG).unwrap();
        fs::write(run.join("screens/02-before.png"), "<html>").unwrap();
        fs::write(run.join("secret.png"), PNG).unwrap();
        std::os::unix::fs::symlink(run.join("secret.png"), run.join("screens/03-after.png")).unwrap();
        assert_eq!(file(&run, "01-before.png").as_deref(), Some(PNG));
        for name in [
            "02-before.png",
            "03-after.png",
            "../secret.png",
            "01-before.png/",
            "1-before.png",
            "001-before.png",
            "01-before.PNG",
            "01-other.png",
            "01-before.png%00",
            "\u{ff10}1-before.png",
        ] {
            assert_eq!(file(&run, name), None, "{name}");
        }
        let linked = folder("screens-run");
        std::os::unix::fs::symlink(run.join("screens"), linked.join("screens")).unwrap();
        assert_eq!(file(&linked, "01-before.png"), None);
    }

    #[test]
    fn oldest_screens_go_first_over_the_limit() {
        let (root, now) = (folder("screens-limit"), SystemTime::now());
        let runs: Vec<PathBuf> = ["old", "middle", "new", "other"]
            .iter()
            .enumerate()
            .map(|(age, name)| {
                let run = root.join(name);
                tree(&run, &[("screens/01-after.png", &"p".repeat(400)), ("app-after.json", "{}")]);
                if *name != "other" {
                    mark_run(&run).unwrap();
                    let at = now - Duration::from_secs(3600 * (3 - age as u64));
                    File::options().write(true).open(run.join(RUN_MARK)).unwrap().set_modified(at).unwrap();
                }
                run
            })
            .collect();
        limit(&root, 900);
        assert_eq!(runs.iter().map(|run| run.join("screens").exists()).collect::<Vec<_>>(), [false, true, true, true]);
        assert!(runs[0].join("app-after.json").exists());
        limit(&root.join("none"), 900);
    }

    /// 읽거나 지우지 못하는 폴더가 있어도 정리는 실패하지 않고 나머지를 정리한다. 화면 때문에 작업이 막히지 않는다.
    #[test]
    fn folder_that_cannot_be_read_does_not_stop_the_cleanup() {
        use std::os::unix::fs::PermissionsExt;
        let (root, now) = (folder("screens-limit"), SystemTime::now());
        for (age, name) in ["old", "locked", "new"].iter().enumerate() {
            let run = root.join(name);
            tree(&run, &[("screens/01-after.png", &"p".repeat(400))]);
            mark_run(&run).unwrap();
            File::options()
                .write(true)
                .open(run.join(RUN_MARK))
                .unwrap()
                .set_modified(now - Duration::from_secs(3600 * (3 - age as u64)))
                .unwrap();
        }
        let locked = root.join("locked/screens");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        limit(&root, 500);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(["old", "locked", "new"].map(|name| root.join(name).join("screens").exists()), [false, true, true]);
    }
}
