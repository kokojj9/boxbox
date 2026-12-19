//! 실패의 두 종류. 환경 문제는 코드를 고쳐도 나아지지 않으므로 AI에게 고치게 하지 않는다.
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    Environment(String),
    Other(String),
}

pub type Res<T> = Result<T, Fault>;

pub fn environment<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Environment(message.into()))
}

pub fn other<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Other(message.into()))
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fault::Environment(message) | Fault::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Fault {}

macro_rules! other_from {
    ($($kind:ty),*) => {$(
        impl From<$kind> for Fault {
            fn from(error: $kind) -> Self {
                Fault::Other(error.to_string())
            }
        }
    )*};
}

other_from!(
    std::io::Error,
    serde_json::Error,
    std::string::FromUtf8Error,
    regex::Error,
    fancy_regex::Error,
    quick_xml::Error,
    rusqlite::Error
);
