//! Boxbox 맥 앱. 작업 화면(http://127.0.0.1:4870)을 창에 띄우고, 메뉴 막대의 수와 맥 알림을 맡는다.
//!
//! - 화면은 서버의 것을 그대로 쓴다. 화면에 앱의 권한을 주지 않는다(capability 파일을 두지 않는다).
//! - 서버를 띄우거나 내리지 않는다. 꺼져 있으면 연결하지 못했다는 화면(ui/offline.html)을 보인다.
//! - 창을 닫으면 창만 없앤다. 앱은 메뉴 막대에 남고, 다시 열 때 새로 만든다.
mod board;
mod server;

use board::{Alert, Monitor, View};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, RunEvent, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent, Wry};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

const PORT: u16 = 4870;
const INTERVAL: Duration = Duration::from_secs(3);
const WINDOW: &str = "main";
const OPEN: &str = "open";
const QUIT: &str = "quit";
const JOB: &str = "job:";

/// 창을 여는 쪽과 서버를 읽는 쪽이 함께 보는 것.
struct Link {
    online: AtomicBool,
    /// 기다리지 않고 바로 다시 읽게 한다.
    wake: SyncSender<()>,
}

/// 서버의 포트. 개발용 빌드만 환경 변수로 바꾼다.
fn port() -> u16 {
    let other = if cfg!(debug_assertions) { std::env::var("BOXBOX_APP_PORT").ok() } else { None };
    other.and_then(|text| text.parse().ok()).unwrap_or(PORT)
}

/// 창에 띄울 주소. 작업 번호는 작업 화면의 방식대로 # 뒤에 붙인다.
fn address(online: bool, job: Option<&str>) -> Url {
    let page = if online { format!("http://127.0.0.1:{}/", port()) } else { "tauri://localhost/offline.html".into() };
    let mut url: Url = page.parse().expect("정해 둔 주소");
    url.set_fragment(job);
    url
}

/// 창을 앞으로 가져온다. 없으면 만든다. job이 있으면 그 작업을 연다.
fn open(app: &AppHandle, job: Option<String>) {
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || {
        let online = handle.state::<Link>().online.load(Ordering::Relaxed);
        let result = match handle.get_webview_window(WINDOW) {
            Some(window) => bring(&window, next(window.url().ok().as_ref(), online, job.as_deref())),
            None => create(&handle, address(online, job.as_deref())),
        };
        if let Err(error) = result {
            eprintln!("[창] {error}");
        }
    });
    if let Err(error) = shown {
        eprintln!("[창] {error}");
    }
}

fn bring(window: &WebviewWindow, url: Option<Url>) -> tauri::Result<()> {
    if let Some(url) = url {
        window.navigate(url)?;
    }
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

fn create(app: &AppHandle, url: Url) -> tauri::Result<()> {
    let (inside, outside) = (app.clone(), app.clone());
    let page = if url.scheme() == "http" { WebviewUrl::External(url) } else { WebviewUrl::CustomProtocol(url) };
    WebviewWindowBuilder::new(app, WINDOW, page)
        .title("Boxbox")
        .inner_size(1280.0, 860.0)
        .on_navigation(move |url| stays(&inside, url))
        .on_new_window(move |url, _| {
            open_outside(&outside, &url);
            NewWindowResponse::Deny
        })
        .build()?
        .set_focus()
}

/// 창 안에서 열 주소인지. 작업 서버와 앱의 연결 실패 화면만 창에서 연다.
fn stays(app: &AppHandle, url: &Url) -> bool {
    if url.scheme() == "tauri" {
        let retry = url.path() == "/retry";
        if retry {
            let _ = app.state::<Link>().wake.try_send(());
        }
        return !retry;
    }
    let ours = server::is_ours(url, port());
    if !ours {
        open_outside(app, url);
    }
    ours
}

fn open_outside(app: &AppHandle, url: &Url) {
    if matches!(url.scheme(), "http" | "https" | "mailto")
        && let Err(error) = app.opener().open_url(url.as_str(), None::<&str>)
    {
        eprintln!("[링크] {error}");
    }
}

/// 떠 있는 창을 옮길 주소. 그대로 두면 None이다.
/// 서버가 켜졌는데 연결 실패 화면이 떠 있으면 작업 화면으로, 화면을 열지 못했으면 연결 실패 화면으로 옮긴다.
/// 이미 열린 작업 화면은 서버가 꺼져도 작업 화면으로 둔다. 끊긴 것은 그 화면이 알리고, 적던 글이 남는다.
fn next(now: Option<&Url>, online: bool, job: Option<&str>) -> Option<Url> {
    let working = now.is_some_and(|url| server::is_ours(url, port()));
    let waiting = now.is_some_and(|url| url.scheme() == "tauri");
    if job.is_some() {
        return Some(address(online || working, job));
    }
    (!working && (online || !waiting)).then(|| address(online, now.and_then(Url::fragment)))
}

fn settle(app: &AppHandle, online: bool) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window(WINDOW) else { return Ok(()) };
    next(window.url().ok().as_ref(), online, None).map_or(Ok(()), |url| window.navigate(url))
}

fn menu(app: &AppHandle, view: &View) -> tauri::Result<Menu<Wry>> {
    let item = |id: &str, text: &str, on: bool| MenuItem::with_id(app, id, text, on, None::<&str>);
    let menu = Menu::with_items(app, &[&item(OPEN, "창 열기", true)?, &PredefinedMenuItem::separator(app)?])?;
    if !view.online {
        menu.append(&item("off", "Boxbox 서비스에 연결하지 못함", false)?)?;
    }
    for (id, title) in &view.pending {
        // 메뉴는 &를 단축키 표시로 읽어 지운다.
        menu.append(&item(&format!("{JOB}{id}"), &title.replace('&', "&&"), true)?)?;
    }
    if !view.online || !view.pending.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&item(QUIT, "Boxbox 종료", true)?)?;
    Ok(menu)
}

fn pick(app: &AppHandle, id: &str) {
    match id {
        OPEN => open(app, None),
        QUIT => app.exit(0),
        _ => {
            if let Some(job) = id.strip_prefix(JOB) {
                open(app, Some(job.into()));
            }
        }
    }
}

fn tell(app: &AppHandle, alert: &Alert) {
    let id = i32::try_from(alert.job).unwrap_or_default();
    if let Err(error) = app.notification().builder().id(id).title(&alert.title).body(&alert.body).show() {
        eprintln!("[알림] {error}");
    }
}

fn look() -> Result<Vec<board::Job>, String> {
    server::read(port()).and_then(|body| board::parse(&body))
}

/// 서버를 몇 초마다 읽어 메뉴 막대와 창을 맞추고 알린다. 앱이 끝날 때까지 돈다.
fn watch(app: &AppHandle, tray: &TrayIcon, wake: &Receiver<()>) {
    let (mut monitor, mut shown) = (Monitor::default(), View::default());
    loop {
        let (view, alerts) = monitor.see(look());
        app.state::<Link>().online.store(view.online, Ordering::Relaxed);
        // 열려 있는 메뉴를 건드리지 않게, 바뀌었을 때만 새로 만든다.
        if view != shown {
            let drawn = tray.set_title(Some(view.count())).and_then(|()| tray.set_menu(Some(menu(app, &view)?)));
            if let Err(error) = drawn {
                eprintln!("[메뉴 막대] {error}");
            }
        }
        if let Err(error) = settle(app, view.online) {
            eprintln!("[창] {error}");
        }
        alerts.iter().for_each(|alert| tell(app, alert));
        shown = view;
        let _ = wake.recv_timeout(INTERVAL);
    }
}

fn main() {
    let kept = StateFlags::SIZE | StateFlags::POSITION;
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| open(app, None)))
        .plugin(tauri_plugin_window_state::Builder::new().with_state_flags(kept).build())
        // 플러그인이 화면의 새 창 링크를 가로채지 않게 한다. 새 창 링크는 on_new_window가 브라우저로 연다.
        .plugin(tauri_plugin_opener::Builder::new().open_js_links_on_click(false).build())
        .plugin(tauri_plugin_notification::init())
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { .. } = event {
                let _ = window.app_handle().save_window_state(kept);
            }
        })
        .setup(|app| {
            let app = app.handle().clone();
            let (wake, woken) = sync_channel(1);
            // 첫 목록을 기다리지 않고 창과 아이콘부터 만든다. 서버가 늦게 답해도 앱이 멈춰 보이지 않는다.
            app.manage(Link { online: AtomicBool::new(server::is_up(port())), wake });
            let tray = TrayIconBuilder::new()
                .icon_templated(tauri::include_image!("icons/tray.png"))
                .menu(&menu(&app, &View::default())?)
                .on_menu_event(|app, event| pick(app, event.id().as_ref()))
                .build(&app)?;
            let opener = app.clone();
            app.notification().on_action(move |action| open(&opener, action.notification().map(|told| told.id().to_string())))?;
            open(&app, None);
            // 처음 켤 때 한 번 묻는다. 답할 때까지 돌아오지 않아 따로 돌린다.
            std::thread::spawn(|| {
                if let Err(error) = notify_rust::request_auth_blocking() {
                    eprintln!("[알림] {error}");
                }
            });
            std::thread::spawn(move || watch(&app, &tray, &woken));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("앱을 켜지 못함")
        .run(|app, event| match event {
            RunEvent::Reopen { .. } => open(app, None),
            // 창이 모두 닫혀도 남는다. 종료를 고른 것(code가 있음)은 그대로 끝낸다.
            RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFLINE: &str = "tauri://localhost/offline.html";

    fn goes(now: Option<&str>, online: bool, job: Option<&str>) -> Option<String> {
        next(now.map(|url| url.parse().unwrap()).as_ref(), online, job).map(Into::into)
    }

    #[test]
    fn an_open_work_screen_is_never_replaced_by_the_offline_page() {
        assert_eq!(goes(Some("http://127.0.0.1:4870/#3"), false, None), None);
        assert_eq!(goes(Some("http://127.0.0.1:4870/#3"), false, Some("12")).as_deref(), Some("http://127.0.0.1:4870/#12"));
        assert_eq!(goes(Some("http://127.0.0.1:4870/"), true, None), None);
    }

    #[test]
    fn the_offline_page_gives_way_when_the_server_is_back_and_keeps_the_job() {
        assert_eq!(goes(Some(OFFLINE), false, None), None);
        assert_eq!(goes(Some(OFFLINE), false, Some("12")), Some(format!("{OFFLINE}#12")));
        assert_eq!(goes(Some(&format!("{OFFLINE}#12")), true, None).as_deref(), Some("http://127.0.0.1:4870/#12"));
        assert_eq!(goes(Some(OFFLINE), true, None).as_deref(), Some("http://127.0.0.1:4870/"));
    }

    #[test]
    fn a_screen_that_failed_to_load_becomes_the_offline_page() {
        assert_eq!(goes(None, false, None).as_deref(), Some(OFFLINE));
    }
}
