//! 이 맥의 작업 서버. 주소와 작업 목록 읽기만 안다.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;
use tauri::Url;

/// 서버가 바쁠 때도 답을 기다리는 시간.
const LIMIT: Duration = Duration::from_secs(5);
/// 떠 있는지만 볼 때 기다리는 시간. 앱이 켜지는 동안 화면을 막으므로 짧다.
const TOUCH: Duration = Duration::from_millis(300);

/// 작업 목록을 한 번 읽는다. 꺼져 있거나 다른 답이면 까닭을 돌려준다.
pub fn read(port: u16) -> Result<String, String> {
    let answer = ask(port).map_err(|error| error.to_string())?;
    let (head, body) = answer.split_once("\r\n\r\n").ok_or("답이 도중에 끊김")?;
    if head.split(' ').nth(1) == Some("200") { Ok(body.into()) } else { Err(head.lines().next().unwrap_or_default().into()) }
}

fn ask(port: u16) -> std::io::Result<String> {
    let mut stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), LIMIT)?;
    stream.set_read_timeout(Some(LIMIT))?;
    stream.set_write_timeout(Some(LIMIT))?;
    write!(stream, "GET /api/jobs HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    Ok(answer)
}

/// 서버가 떠 있는지. 답을 기다리지 않고 연결만 본다.
pub fn is_up(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), TOUCH).is_ok()
}

/// 창에서 열어도 되는 주소인지. 이 서버의 화면뿐이다.
pub fn is_ours(url: &Url, port: u16) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.port() == Some(port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// 한 번 답하는 서버. 받은 요청을 돌려준다.
    fn answer_once(listener: TcpListener, answer: &'static str) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap().0;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        })
    }

    #[test]
    fn server_off_is_an_error_and_back_on_is_read() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        assert!(read(port).is_err());
        let server =
            answer_once(TcpListener::bind(("127.0.0.1", port)).unwrap(), "HTTP/1.1 200 X\r\nContent-Length: 11\r\n\r\n{\"jobs\":[]}");
        assert_eq!(read(port).unwrap(), r#"{"jobs":[]}"#);
        let request = server.join().unwrap();
        assert!(request.starts_with("GET /api/jobs HTTP/1.1\r\n") && request.contains(&format!("Host: 127.0.0.1:{port}\r\n")), "{request}");
    }

    #[test]
    fn a_server_that_has_not_answered_yet_is_up() {
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent.local_addr().unwrap().port();
        assert!(is_up(port));
        drop(silent);
        assert!(!is_up(port));
    }

    #[test]
    fn a_refusal_is_an_error() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        answer_once(listener, "HTTP/1.1 403 X\r\n\r\n{\"message\":\"x\"}");
        assert!(read(port).is_err());
    }

    #[test]
    fn only_this_server_opens_in_the_window() {
        let ours = |address: &str| is_ours(&address.parse().unwrap(), 4870);
        assert!(ours("http://127.0.0.1:4870/") && ours("http://127.0.0.1:4870/#12"));
        for other in [
            "http://127.0.0.1:4871/",
            "http://127.0.0.1/",
            "https://127.0.0.1:4870/",
            "http://localhost:4870/",
            "http://127.0.0.1.evil.example:4870/",
            "http://a@evil.example:4870/",
            "https://example.com/",
        ] {
            assert!(!ours(other), "{other}");
        }
    }
}
