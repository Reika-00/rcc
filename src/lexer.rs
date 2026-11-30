use std::rc::Rc;

use crate::error::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokKind {
    Ident,
    Num,
    Str,
    Char,
    Punct,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokKind,
    pub text: String,
    pub ival: i64,
    pub sval: Vec<u8>,
    pub is_unsigned: bool,
    pub is_long: bool,
    pub line: usize,
    pub col: usize,
    pub file: Rc<str>,
    pub bol: bool,
    pub space: bool,
}

impl Token {
    pub fn is_punct(&self, s: &str) -> bool {
        self.kind == TokKind::Punct && self.text == s
    }

    pub fn is_ident(&self, s: &str) -> bool {
        self.kind == TokKind::Ident && self.text == s
    }

    pub fn error(&self, msg: impl Into<String>) -> Error {
        Error::new(self.file.to_string(), self.line, self.col, msg)
    }
}

const OPS: &[&str] = &[
    "<<=", ">>=", "...", "->", "++", "--", "<<", ">>", "<=", ">=", "==", "!=", "&&", "||",
    "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "##", "(", ")", "[", "]", "{", "}", ";",
    ":", ",", ".", "?", "~", "!", "+", "-", "*", "/", "%", "<", ">", "=", "&", "|", "^", "#",
];

pub fn lex(src: &[u8], file: Rc<str>) -> Result<Vec<Token>> {
    let mut lx = Lexer {
        src,
        file,
        i: 0,
        line: 1,
        col: 1,
        at_bol: true,
        had_space: false,
    };
    let mut out = Vec::new();
    loop {
        lx.skip_space()?;
        if lx.i >= lx.src.len() {
            out.push(Token {
                kind: TokKind::Eof,
                text: String::new(),
                ival: 0,
                sval: Vec::new(),
                is_unsigned: false,
                is_long: false,
                line: lx.line,
                col: lx.col,
                file: lx.file.clone(),
                bol: true,
                space: lx.had_space,
            });
            return Ok(out);
        }
        out.push(lx.next_token()?);
    }
}

struct Lexer<'a> {
    src: &'a [u8],
    file: Rc<str>,
    i: usize,
    line: usize,
    col: usize,
    at_bol: bool,
    had_space: bool,
}

impl<'a> Lexer<'a> {
    fn peek(&self, n: usize) -> u8 {
        *self.src.get(self.i + n).unwrap_or(&0)
    }

    fn bump(&mut self) {
        self.i += 1;
        self.col += 1;
    }

    fn newline(&mut self) {
        self.i += 1;
        self.line += 1;
        self.col = 1;
    }

    fn err(&self, msg: impl Into<String>) -> Error {
        Error::new(self.file.to_string(), self.line, self.col, msg)
    }

    fn skip_space(&mut self) -> Result<()> {
        self.had_space = false;
        loop {
            if self.i >= self.src.len() {
                return Ok(());
            }
            let c = self.peek(0);
            match c {
                b'\n' => {
                    self.had_space = true;
                    self.newline();
                    self.at_bol = true;
                }
                b'\r' => {
                    self.had_space = true;
                    self.i += 1;
                }
                b' ' | b'\t' | 0x0b | 0x0c => {
                    self.had_space = true;
                    self.bump();
                }
                b'\\' => {
                    if self.peek(1) == b'\n' {
                        self.had_space = true;
                        self.i += 2;
                        self.line += 1;
                        self.col = 1;
                    } else if self.peek(1) == b'\r' && self.peek(2) == b'\n' {
                        self.had_space = true;
                        self.i += 3;
                        self.line += 1;
                        self.col = 1;
                    } else {
                        return Ok(());
                    }
                }
                b'/' if self.peek(1) == b'/' => {
                    self.had_space = true;
                    self.i += 2;
                    self.col += 2;
                    while self.i < self.src.len() && self.peek(0) != b'\n' {
                        if self.peek(0) == b'\\' && self.peek(1) == b'\n' {
                            self.i += 2;
                            self.line += 1;
                            self.col = 1;
                        } else {
                            self.bump();
                        }
                    }
                }
                b'/' if self.peek(1) == b'*' => {
                    self.had_space = true;
                    self.i += 2;
                    self.col += 2;
                    let mut closed = false;
                    while self.i < self.src.len() {
                        if self.peek(0) == b'*' && self.peek(1) == b'/' {
                            self.i += 2;
                            self.col += 2;
                            closed = true;
                            break;
                        }
                        if self.peek(0) == b'\n' {
                            self.newline();
                            self.at_bol = true;
                        } else {
                            self.bump();
                        }
                    }
                    if !closed {
                        return Err(self.err("unterminated block comment"));
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn make(&self, kind: TokKind, text: String, line: usize, col: usize, bol: bool) -> Token {
        Token {
            kind,
            text,
            ival: 0,
            sval: Vec::new(),
            is_unsigned: false,
            is_long: false,
            line,
            col,
            file: self.file.clone(),
            bol,
            space: self.had_space,
        }
    }

    fn next_token(&mut self) -> Result<Token> {
        let line = self.line;
        let col = self.col;
        let bol = self.at_bol;
        self.at_bol = false;
        let c = self.peek(0);

        if is_ident_start(c) {
            let start = self.i;
            while is_ident_cont(self.peek(0)) {
                self.bump();
            }
            let text = String::from_utf8_lossy(&self.src[start..self.i]).into_owned();
            return Ok(self.make(TokKind::Ident, text, line, col, bol));
        }

        if c.is_ascii_digit() {
            return self.read_number(line, col, bol);
        }

        if c == b'"' {
            let bytes = self.read_quoted(b'"')?;
            let mut tok = self.make(TokKind::Str, String::from("<string>"), line, col, bol);
            tok.sval = bytes;
            return Ok(tok);
        }

        if c == b'\'' {
            let bytes = self.read_quoted(b'\'')?;
            let mut v: i64 = 0;
            for b in bytes {
                v = (v << 8) | b as i64;
            }
            let mut tok = self.make(TokKind::Char, String::from("<char>"), line, col, bol);
            tok.ival = v;
            return Ok(tok);
        }

        for op in OPS {
            let bytes = op.as_bytes();
            if self.src.len() >= self.i + bytes.len() && &self.src[self.i..self.i + bytes.len()] == bytes {
                self.i += bytes.len();
                self.col += bytes.len();
                return Ok(self.make(TokKind::Punct, (*op).to_string(), line, col, bol));
            }
        }

        Err(self.err(format!("unexpected character {:?}", c as char)))
    }

    fn read_number(&mut self, line: usize, col: usize, bol: bool) -> Result<Token> {
        let start = self.i;
        let mut base = 10u32;
        if self.peek(0) == b'0' && (self.peek(1) == b'x' || self.peek(1) == b'X') {
            base = 16;
            self.i += 2;
            self.col += 2;
            if !self.peek(0).is_ascii_hexdigit() {
                return Err(self.err("invalid hexadecimal literal"));
            }
        } else if self.peek(0) == b'0' && (self.peek(1) == b'b' || self.peek(1) == b'B') {
            base = 2;
            self.i += 2;
            self.col += 2;
            if !matches!(self.peek(0), b'0' | b'1') {
                return Err(self.err("invalid binary literal"));
            }
        } else if self.peek(0) == b'0' {
            base = 8;
        }

        let digits_start = self.i;
        loop {
            let c = self.peek(0);
            let ok = match base {
                16 => c.is_ascii_hexdigit(),
                8 => (b'0'..=b'7').contains(&c),
                2 => matches!(c, b'0' | b'1'),
                _ => c.is_ascii_digit(),
            };
            if !ok {
                break;
            }
            self.bump();
        }
        let digits = &self.src[digits_start..self.i];
        if digits.is_empty() {
            return Err(self.err("invalid integer literal"));
        }
        let mut value: u64 = 0;
        for &b in digits {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u64,
                b'a'..=b'f' => (b - b'a' + 10) as u64,
                b'A'..=b'F' => (b - b'A' + 10) as u64,
                _ => return Err(self.err("invalid digit")),
            };
            value = value
                .checked_mul(base as u64)
                .and_then(|v| v.checked_add(d))
                .ok_or_else(|| self.err("integer literal too large"))?;
        }

        if self.peek(0) == b'.' || self.peek(0) == b'e' || self.peek(0) == b'E'
            || (base == 16 && (self.peek(0) == b'p' || self.peek(0) == b'P'))
        {
            return Err(self.err("floating-point literals are not supported"));
        }

        let mut is_unsigned = false;
        let mut is_long = false;
        let mut suffix_count = 0;
        loop {
            match self.peek(0) {
                b'u' | b'U' => {
                    if is_unsigned {
                        return Err(self.err("invalid integer suffix"));
                    }
                    is_unsigned = true;
                    suffix_count += 1;
                    self.bump();
                }
                b'l' | b'L' => {
                    if is_long {
                        return Err(self.err("invalid integer suffix"));
                    }
                    is_long = true;
                    suffix_count += 1;
                    self.bump();
                    if self.peek(0) == b'l' || self.peek(0) == b'L' {
                        self.bump();
                    }
                }
                _ => break,
            }
            if suffix_count > 3 {
                return Err(self.err("invalid integer suffix"));
            }
        }

        let text = String::from_utf8_lossy(&self.src[start..self.i]).into_owned();
        let mut tok = self.make(TokKind::Num, text, line, col, bol);
        tok.ival = value as i64;
        tok.is_unsigned = is_unsigned;
        tok.is_long = is_long;
        Ok(tok)
    }

    fn read_quoted(&mut self, quote: u8) -> Result<Vec<u8>> {
        self.bump();
        let mut out = Vec::new();
        loop {
            if self.i >= self.src.len() {
                return Err(self.err("unterminated literal"));
            }
            let c = self.peek(0);
            if c == quote {
                self.bump();
                return Ok(out);
            }
            if c == b'\n' {
                return Err(self.err("newline in literal"));
            }
            if c == b'\\' {
                self.bump();
                if self.i >= self.src.len() {
                    return Err(self.err("unterminated escape"));
                }
                if self.peek(0) == b'\n' {
                    self.newline();
                    continue;
                }
                if self.peek(0) == b'\r' && self.peek(1) == b'\n' {
                    self.i += 2;
                    self.line += 1;
                    self.col = 1;
                    continue;
                }
                let e = self.peek(0);
                self.bump();
                match e {
                    b'n' => out.push(b'\n'),
                    b't' => out.push(b'\t'),
                    b'r' => out.push(b'\r'),
                    b'a' => out.push(7),
                    b'b' => out.push(8),
                    b'f' => out.push(12),
                    b'v' => out.push(11),
                    b'\\' => out.push(b'\\'),
                    b'\'' => out.push(b'\''),
                    b'"' => out.push(b'"'),
                    b'?' => out.push(b'?'),
                    b'x' => {
                        let mut v: u32 = 0;
                        let mut n = 0;
                        while self.peek(0).is_ascii_hexdigit() {
                            let d = self.peek(0);
                            let x = match d {
                                b'0'..=b'9' => (d - b'0') as u32,
                                b'a'..=b'f' => (d - b'a' + 10) as u32,
                                b'A'..=b'F' => (d - b'A' + 10) as u32,
                                _ => unreachable!(),
                            };
                            v = v.wrapping_mul(16).wrapping_add(x);
                            self.bump();
                            n += 1;
                        }
                        if n == 0 {
                            return Err(self.err("\\x used with no following hex digits"));
                        }
                        out.push(v as u8);
                    }
                    b'0'..=b'7' => {
                        let mut v: u32 = (e - b'0') as u32;
                        let mut n = 1;
                        while n < 3 && (b'0'..=b'7').contains(&self.peek(0)) {
                            v = v * 8 + (self.peek(0) - b'0') as u32;
                            self.bump();
                            n += 1;
                        }
                        out.push(v as u8);
                    }
                    b'u' | b'U' => {
                        let count = if e == b'u' { 4 } else { 8 };
                        let mut v: u32 = 0;
                        for _ in 0..count {
                            let d = self.peek(0);
                            if !d.is_ascii_hexdigit() {
                                return Err(self.err("invalid universal character name"));
                            }
                            let x = match d {
                                b'0'..=b'9' => (d - b'0') as u32,
                                b'a'..=b'f' => (d - b'a' + 10) as u32,
                                b'A'..=b'F' => (d - b'A' + 10) as u32,
                                _ => unreachable!(),
                            };
                            v = v * 16 + x;
                            self.bump();
                        }
                        if let Some(ch) = char::from_u32(v) {
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        } else {
                            return Err(self.err("invalid universal character name"));
                        }
                    }
                    _ => out.push(e),
                }
            } else {
                out.push(c);
                self.bump();
            }
        }
    }
}

fn is_ident_start(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic()
}

fn is_ident_cont(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric()
}
