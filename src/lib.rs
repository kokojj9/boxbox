//! 서버 오류의 진단, 코드 수정, 검사, 검토를 잇는 공통 프로그램. 프로젝트마다 다른 것은 각 저장소의 설정과 안내에 둔다.

/// 값마다 저장과 화면에 쓰는 글자. 뒤의 모듈이 함께 쓴다.
macro_rules! words {
    ($name:ident, $($value:ident = $text:literal),*) => {
        impl $name {
            pub fn text(self) -> &'static str {
                match self { $($name::$value => $text),* }
            }
            pub fn parse(text: &str) -> Option<$name> {
                match text { $($text => Some($name::$value),)* _ => None }
            }
        }
    };
}

pub mod app_check;
pub mod cases;
pub mod claude;
pub mod clock;
pub mod containers;
pub mod diagnose;
pub mod docker_gate;
pub mod fault;
pub mod fix;
pub mod gates;
pub mod github;
pub mod gradle;
pub mod http;
pub mod incidents;
pub mod isolation;
pub mod jobs;
pub mod journal;
pub mod judge;
pub mod machine;
pub mod privacy;
pub mod process;
pub mod project;
pub mod publish;
pub mod replay;
pub mod screens;
pub mod service;
pub mod session;
pub mod source;
pub mod steps;
pub mod store;
#[cfg(test)]
pub mod testing;
pub mod watch;
pub mod web;
