use std::fmt;

#[derive(Clone, Debug)]
pub struct Error {
    pub file: String,
    pub line: usize,
    pub col: usize,
    pub msg: String,
}

impl Error {
    pub fn new(file: impl Into<String>, line: usize, col: usize, msg: impl Into<String>) -> Self {
        Error { file: file.into(), line, col, msg: msg.into() }
    }

    pub fn plain(msg: impl Into<String>) -> Self {
        Error { file: String::new(), line: 0, col: 0, msg: msg.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.file.is_empty() {
            write!(f, "error: {}", self.msg)
        } else {
            write!(f, "{}:{}:{}: error: {}", self.file, self.line, self.col, self.msg)
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
