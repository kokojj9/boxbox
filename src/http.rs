//! 이 맥 안에서만 쓰는 작은 HTTP 서버의 읽기와 답하기. 연결 하나에 요청 하나다.
use crate::fault::Res;
use serde_json::Value;
use std::io::{BufRead, Write};
use std::net::TcpStream;

pub struct Request {
    /// 첫 줄과 머리말.
    pub head: Vec<String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn read(stream: &mut impl BufRead) -> std::io::Result<Option<Request>> {
        let mut head = Vec::new();
        loop {
            let line = read_line(stream)?;
            if line.is_empty() {
                break;
            }
            head.push(line);
        }
        if head.is_empty() {
            return Ok(None);
        }
        let mut request = Request { head, body: Vec::new() };
        if request.header("transfer-encoding").is_some_and(|value| value.eq_ignore_ascii_case("chunked")) {
            loop {
                let line = read_line(stream)?;
                let size = usize::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16).map_err(std::io::Error::other)?;
                let start = request.body.len();
                request.body.resize(start + size, 0);
                stream.read_exact(&mut request.body[start..])?;
                read_line(stream)?;
                if size == 0 {
                    break;
                }
            }
        } else if let Some(length) = request.header("content-length").and_then(|value| value.parse().ok()) {
            request.body.resize(length, 0);
            stream.read_exact(&mut request.body)?;
        }
        Ok(Some(request))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.head[1..]
            .iter()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    }
}

fn read_line(stream: &mut impl BufRead) -> std::io::Result<String> {
    let mut line = Vec::new();
    stream.read_until(b'\n', &mut line)?;
    Ok(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string())
}

pub fn reply(stream: TcpStream, status: u16, value: &Value) -> Res<()> {
    send(stream, status, "application/json", &[], &value.to_string())
}

pub fn send(stream: TcpStream, status: u16, kind: &str, headers: &[&str], body: &str) -> Res<()> {
    send_bytes(stream, status, kind, headers, body.as_bytes())
}

pub fn send_bytes(mut stream: TcpStream, status: u16, kind: &str, headers: &[&str], body: &[u8]) -> Res<()> {
    let extra: String = headers.iter().map(|header| format!("{header}\r\n")).collect();
    let length = body.len();
    write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n{extra}\r\n")?;
    stream.write_all(body)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_body_is_read_whole() {
        let mut raw = "POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x\r\nde\r\n0\r\n\r\n".as_bytes();
        assert_eq!(Request::read(&mut raw).unwrap().unwrap().body, b"abcde");
    }
}
