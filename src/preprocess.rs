use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::error::{Error, Result};
use crate::lexer::{lex, TokKind, Token};

#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    variadic: bool,
    body: Vec<Token>,
}

pub struct Preprocessor {
    macros: HashMap<String, Macro>,
    include_paths: Vec<PathBuf>,
    once_files: HashSet<PathBuf>,
    out: Vec<Token>,
    depth: usize,
}

impl Preprocessor {
    pub fn new(include_paths: Vec<PathBuf>) -> Self {
        Preprocessor {
            macros: HashMap::new(),
            include_paths,
            once_files: HashSet::new(),
            out: Vec::new(),
            depth: 0,
        }
    }

    pub fn run_file(&mut self, path: &Path) -> Result<Vec<Token>> {
        self.process_file(path, true)?;
        self.out.push(make_eof(Rc::from(path.display().to_string())));
        Ok(std::mem::take(&mut self.out))
    }

    fn process_file(&mut self, path: &Path, _is_main: bool) -> Result<()> {
        if self.depth > 64 {
            return Err(Error::plain("include nesting too deep"));
        }
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if self.once_files.contains(&canon) {
            return Ok(());
        }
        let src = fs::read(path).map_err(|e| {
            Error::plain(format!("cannot read '{}': {}", path.display(), e))
        })?;
        let name: Rc<str> = Rc::from(path.display().to_string());
        let toks = lex(&src, name)?;
        let dir = path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        self.depth += 1;
        let r = self.process_stream(&toks, &dir);
        self.depth -= 1;
        r
    }

    fn process_stream(&mut self, toks: &[Token], dir: &Path) -> Result<()> {
        let mut i = 0;
        let mut conds: Vec<Cond> = Vec::new();
        while i < toks.len() {
            if toks[i].kind == TokKind::Eof {
                break;
            }
            let start = i;
            let mut end = i + 1;
            while end < toks.len() && !toks[end].bol && toks[end].kind != TokKind::Eof {
                end += 1;
            }
            let line = &toks[start..end];
            let active = conds.iter().all(|c| c.active);
            if line[0].is_punct("#") {
                self.directive(line, dir, &mut conds, active)?;
            } else if active {
                let expanded = self.expand_tokens(line, &mut Vec::new(), 0)?;
                self.out.extend(expanded);
            }
            i = end;
        }
        if !conds.is_empty() {
            return Err(Error::plain("unterminated conditional directive"));
        }
        Ok(())
    }

    fn directive(
        &mut self,
        line: &[Token],
        dir: &Path,
        conds: &mut Vec<Cond>,
        active: bool,
    ) -> Result<()> {
        if line.len() < 2 {
            return Ok(());
        }
        let name_tok = &line[1];
        let name = if name_tok.kind == TokKind::Ident {
            name_tok.text.as_str()
        } else {
            return Err(name_tok.error("expected preprocessor directive name"));
        };
        let rest = &line[2..];
        match name {
            "if" | "ifdef" | "ifndef" => {
                let parent = active;
                let cond = if !parent {
                    false
                } else {
                    match name {
                        "ifdef" => {
                            let id = rest
                                .first()
                                .ok_or_else(|| name_tok.error("expected macro name"))?;
                            self.macros.contains_key(&id.text)
                        }
                        "ifndef" => {
                            let id = rest
                                .first()
                                .ok_or_else(|| name_tok.error("expected macro name"))?;
                            !self.macros.contains_key(&id.text)
                        }
                        _ => self.eval_if(rest, name_tok)?,
                    }
                };
                conds.push(Cond {
                    parent,
                    active: parent && cond,
                    taken: parent && cond,
                    seen_else: false,
                });
            }
            "elif" => {
                let top = conds
                    .last_mut()
                    .ok_or_else(|| name_tok.error("#elif without #if"))?;
                if top.seen_else {
                    return Err(name_tok.error("#elif after #else"));
                }
                if top.parent && !top.taken {
                    let cond = self.eval_if(rest, name_tok)?;
                    top.active = top.parent && cond;
                    top.taken = top.active;
                } else {
                    top.active = false;
                }
            }
            "else" => {
                let top = conds
                    .last_mut()
                    .ok_or_else(|| name_tok.error("#else without #if"))?;
                if top.seen_else {
                    return Err(name_tok.error("duplicate #else"));
                }
                top.active = top.parent && !top.taken;
                top.taken = true;
                top.seen_else = true;
            }
            "endif" => {
                if conds.pop().is_none() {
                    return Err(name_tok.error("#endif without #if"));
                }
            }
            _ if !active => {}
            "define" => self.do_define(rest, name_tok)?,
            "undef" => {
                if let Some(id) = rest.first() {
                    self.macros.remove(&id.text);
                }
            }
            "include" => self.do_include(rest, dir, name_tok)?,
            "pragma" => {
                if rest.first().map(|t| t.is_ident("once")).unwrap_or(false) {
                    if let Some(f) = rest.first() {
                        if let Ok(c) = fs::canonicalize(f.file.as_ref()) {
                            self.once_files.insert(c);
                        }
                    }
                }
            }
            "error" => {
                let msg = rest
                    .iter()
                    .map(|t| t.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                return Err(name_tok.error(format!("#error {}", msg)));
            }
            _ => {}
        }
        Ok(())
    }

    fn do_define(&mut self, rest: &[Token], at: &Token) -> Result<()> {
        let name_tok = rest
            .first()
            .ok_or_else(|| at.error("expected macro name after #define"))?;
        if name_tok.kind != TokKind::Ident {
            return Err(name_tok.error("expected macro name"));
        }
        let name = name_tok.text.clone();
        let mut idx = 1;
        let mut params = None;
        let mut variadic = false;
        if idx < rest.len() && rest[idx].is_punct("(") && !rest[idx].space {
            idx += 1;
            let mut ps = Vec::new();
            if idx < rest.len() && rest[idx].is_punct(")") {
                idx += 1;
            } else {
                loop {
                    if idx >= rest.len() {
                        return Err(name_tok.error("unterminated macro parameter list"));
                    }
                    if rest[idx].is_punct("...") {
                        variadic = true;
                        idx += 1;
                        if idx >= rest.len() || !rest[idx].is_punct(")") {
                            return Err(rest[idx - 1].error("expected ')' after '...'"));
                        }
                        idx += 1;
                        break;
                    }
                    if rest[idx].kind != TokKind::Ident {
                        return Err(rest[idx].error("expected macro parameter name"));
                    }
                    ps.push(rest[idx].text.clone());
                    idx += 1;
                    if idx < rest.len() && rest[idx].is_punct(",") {
                        idx += 1;
                        continue;
                    }
                    if idx < rest.len() && rest[idx].is_punct(")") {
                        idx += 1;
                        break;
                    }
                    return Err(rest[idx - 1].error("expected ',' or ')' in macro parameters"));
                }
            }
            params = Some(ps);
        }
        let body = rest[idx..].to_vec();
        self.macros.insert(
            name,
            Macro {
                params,
                variadic,
                body,
            },
        );
        Ok(())
    }

    fn do_include(&mut self, rest: &[Token], dir: &Path, at: &Token) -> Result<()> {
        let toks = if rest.first().map(|t| t.kind == TokKind::Ident).unwrap_or(false) {
            self.expand_tokens(rest, &mut Vec::new(), 0)?
        } else {
            rest.to_vec()
        };
        let first = toks
            .first()
            .ok_or_else(|| at.error("expected file name after #include"))?;

        let (name, quoted) = if first.kind == TokKind::Str {
            (String::from_utf8_lossy(&first.sval).into_owned(), true)
        } else if first.is_punct("<") {
            let mut s = String::new();
            let mut j = 1;
            while j < toks.len() && !toks[j].is_punct(">") {
                s.push_str(&toks[j].text);
                j += 1;
            }
            if j >= toks.len() {
                return Err(first.error("unterminated #include <...>"));
            }
            (s, false)
        } else {
            return Err(first.error("expected \"file\" or <file> after #include"));
        };

        let mut candidates: Vec<PathBuf> = Vec::new();
        if quoted {
            candidates.push(dir.join(&name));
        }
        for p in &self.include_paths {
            candidates.push(p.join(&name));
        }
        if !quoted && Path::new(&name).is_absolute() {
            candidates.push(PathBuf::from(&name));
        }
        for p in candidates {
            if p.exists() {
                return self.process_file(&p, false);
            }
        }

        if let Some(content) = builtin_header(&name) {
            let canon = PathBuf::from(format!("<builtin>/{}", name));
            if self.once_files.contains(&canon) {
                return Ok(());
            }
            self.once_files.insert(canon);
            let display = format!("<builtin>/{}", name);
            let src = content.as_bytes();
            let toks = lex(src, Rc::from(display.as_str()))?;
            self.depth += 1;
            let r = self.process_stream(&toks, dir);
            self.depth -= 1;
            return r;
        }
        Err(at.error(format!("include file not found: {}", name)))
    }

    fn eval_if(&mut self, toks: &[Token], at: &Token) -> Result<bool> {
        let mut prepared = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            if toks[i].is_ident("defined") {
                i += 1;
                let paren = i < toks.len() && toks[i].is_punct("(");
                if paren {
                    i += 1;
                }
                let id = toks
                    .get(i)
                    .ok_or_else(|| at.error("expected macro name after defined"))?;
                let val = if self.macros.contains_key(&id.text) { 1 } else { 0 };
                let mut t = id.clone();
                t.kind = TokKind::Num;
                t.text = val.to_string();
                t.ival = val;
                t.is_unsigned = false;
                t.is_long = false;
                prepared.push(t);
                i += 1;
                if paren {
                    if i >= toks.len() || !toks[i].is_punct(")") {
                        return Err(at.error("expected ')' after defined(...)"));
                    }
                    i += 1;
                }
            } else {
                prepared.push(toks[i].clone());
                i += 1;
            }
        }
        let expanded = self.expand_tokens(&prepared, &mut Vec::new(), 0)?;
        let mut ev = IfEval { toks: &expanded, pos: 0 };
        let v = ev.cond()?;
        if ev.pos < expanded.len() {
            return Err(at.error("unexpected token in #if expression"));
        }
        Ok(v != 0)
    }

    fn expand_tokens(
        &self,
        toks: &[Token],
        disabled: &mut Vec<String>,
        depth: usize,
    ) -> Result<Vec<Token>> {
        if depth > 200 {
            return Err(Error::plain("macro expansion too deep"));
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            if t.kind == TokKind::Ident && !disabled.iter().any(|d| d == &t.text) {
                if let Some(mac) = self.macros.get(&t.text) {
                    if mac.params.is_none() {
                        disabled.push(t.text.clone());
                        let mut body = mac.body.clone();
                        for b in &mut body {
                            b.bol = false;
                            b.line = t.line;
                            b.file = t.file.clone();
                        }
                        let mut e = self.expand_tokens(&body, disabled, depth + 1)?;
                        disabled.pop();
                        out.append(&mut e);
                        i += 1;
                        continue;
                    }
                    if i + 1 < toks.len() && toks[i + 1].is_punct("(") {
                        let (args, next) = parse_macro_args(toks, i + 1, t)?;
                        let mut args = args;
                        let params = mac.params.as_ref().unwrap();
                        if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                            args.clear();
                        }
                        if (!mac.variadic && args.len() != params.len())
                            || (mac.variadic && args.len() < params.len())
                        {
                            return Err(t.error(format!(
                                "macro '{}' expects {} argument(s), got {}",
                                t.text,
                                params.len(),
                                args.len()
                            )));
                        }
                        let raw_args = args;
                        let expanded_args: Vec<Vec<Token>> = raw_args
                            .iter()
                            .map(|a| self.expand_tokens(a, disabled, depth + 1))
                            .collect::<Result<Vec<_>>>()?;
                        let mut subst = Vec::new();
                        let mut j = 0;
                        while j < mac.body.len() {
                            let b = &mac.body[j];
                            if b.is_punct("#") {
                                if j + 1 < mac.body.len() {
                                    let nb = &mac.body[j + 1];
                                    if nb.kind == TokKind::Ident {
                                        if let Some(pi) = params.iter().position(|p| p == &nb.text) {
                                            subst.push(stringize_tokens(&raw_args[pi], t));
                                            j += 2;
                                            continue;
                                        }
                                        if mac.variadic && nb.text == "__VA_ARGS__" {
                                            let mut all = Vec::new();
                                            for (k, a) in raw_args.iter().enumerate().skip(params.len()) {
                                                if k > params.len() {
                                                    all.push(punct_token(t, ","));
                                                }
                                                all.extend(a.iter().cloned());
                                            }
                                            subst.push(stringize_tokens(&all, t));
                                            j += 2;
                                            continue;
                                        }
                                    }
                                }
                            }
                            if b.is_punct("##") {
                                j += 1;
                                if j >= mac.body.len() {
                                    break;
                                }
                                let nb = &mac.body[j];
                                let mut rhs = Vec::new();
                                if nb.kind == TokKind::Ident {
                                    if let Some(pi) = params.iter().position(|p| p == &nb.text) {
                                        rhs = raw_args[pi].clone();
                                    } else if mac.variadic && nb.text == "__VA_ARGS__" {
                                        let mut first = true;
                                        for a in raw_args.iter().skip(params.len()) {
                                            if !first {
                                                rhs.push(punct_token(t, ","));
                                            }
                                            first = false;
                                            rhs.extend(a.iter().cloned());
                                        }
                                    } else {
                                        let mut c = nb.clone();
                                        c.line = t.line;
                                        c.file = t.file.clone();
                                        rhs.push(c);
                                    }
                                } else {
                                    let mut c = nb.clone();
                                    c.line = t.line;
                                    c.file = t.file.clone();
                                    rhs.push(c);
                                }
                                if rhs.is_empty() {
                                    subst.pop();
                                } else if subst.last().map(|x| x.is_punct(",")).unwrap_or(false) {
                                    subst.extend(rhs);
                                } else if let Some(last) = subst.pop() {
                                    let merged = paste_tokens(&last, &rhs[0], t)?;
                                    subst.push(merged);
                                    subst.extend(rhs.into_iter().skip(1));
                                } else {
                                    subst.extend(rhs);
                                }
                                j += 1;
                                continue;
                            }
                            if b.kind == TokKind::Ident {
                                if let Some(pi) = params.iter().position(|p| p == &b.text) {
                                    let next_is_paste = j + 1 < mac.body.len()
                                        && mac.body[j + 1].is_punct("##");
                                    if next_is_paste {
                                        subst.extend(raw_args[pi].iter().cloned());
                                    } else {
                                        subst.extend(expanded_args[pi].iter().cloned());
                                    }
                                    j += 1;
                                    continue;
                                }
                                if mac.variadic && b.text == "__VA_ARGS__" {
                                    let next_is_paste = j + 1 < mac.body.len()
                                        && mac.body[j + 1].is_punct("##");
                                    let src = if next_is_paste { &raw_args } else { &expanded_args };
                                    let mut first = true;
                                    for a in src.iter().skip(params.len()) {
                                        if !first {
                                            subst.push(punct_token(t, ","));
                                        }
                                        first = false;
                                        subst.extend(a.iter().cloned());
                                    }
                                    j += 1;
                                    continue;
                                }
                            }
                            let mut c = b.clone();
                            c.bol = false;
                            c.line = t.line;
                            c.file = t.file.clone();
                            subst.push(c);
                            j += 1;
                        }
                        disabled.push(t.text.clone());
                        let mut e = self.expand_tokens(&subst, disabled, depth + 1)?;
                        disabled.pop();
                        out.append(&mut e);
                        i = next;
                        continue;
                    }
                }
            }
            if t.kind == TokKind::Ident && !disabled.iter().any(|d| d == &t.text) {
                if let Some(bt) = builtin_macro_token(t) {
                    out.push(bt);
                    i += 1;
                    continue;
                }
            }
            out.push(t.clone());
            i += 1;
        }
        Ok(out)
    }
}


fn punct_token(at: &Token, text: &str) -> Token {
    let mut t = at.clone();
    t.kind = TokKind::Punct;
    t.text = text.to_string();
    t.ival = 0;
    t.sval.clear();
    t.is_unsigned = false;
    t.is_long = false;
    t.bol = false;
    t.space = false;
    t
}

fn spell_token(t: &Token, out: &mut String) {
    match t.kind {
        TokKind::Str => {
            out.push('"');
            escape_bytes(out, &t.sval, '"');
            out.push('"');
        }
        TokKind::Char => {
            out.push('\'');
            let bytes = t.ival.to_be_bytes();
            let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
            escape_bytes(out, &bytes[start..], '\'');
            out.push('\'');
        }
        _ => out.push_str(&t.text),
    }
}

fn escape_bytes(out: &mut String, bytes: &[u8], quote: char) {
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0 => out.push_str("\\0"),
            x if x == quote as u8 => {
                out.push('\\');
                out.push(quote);
            }
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\x{:02x}", b)),
        }
    }
}

fn stringize_tokens(tokens: &[Token], at: &Token) -> Token {
    let mut s = String::new();
    for (i, t) in tokens.iter().enumerate() {
        if i > 0 && t.space {
            s.push(' ');
        }
        spell_token(t, &mut s);
    }
    let mut n = at.clone();
    n.kind = TokKind::Str;
    n.text = String::from("<string>");
    n.sval = s.into_bytes();
    n.ival = 0;
    n.is_unsigned = false;
    n.is_long = false;
    n.bol = false;
    n.space = false;
    n
}

fn paste_tokens(a: &Token, b: &Token, at: &Token) -> Result<Token> {
    let mut text = String::new();
    spell_token(a, &mut text);
    spell_token(b, &mut text);
    let toks: Vec<Token> = lex(text.as_bytes(), at.file.clone())?
        .into_iter()
        .filter(|t| t.kind != TokKind::Eof)
        .collect();
    if toks.len() != 1 {
        return Err(at.error(format!("token pasting produced invalid token '{}'", text)));
    }
    let mut t = toks[0].clone();
    t.line = at.line;
    t.file = at.file.clone();
    t.bol = false;
    t.space = false;
    Ok(t)
}

fn builtin_macro_token(t: &Token) -> Option<Token> {
    let mut n = t.clone();
    n.bol = false;
    n.space = false;
    let num = |n: &mut Token, v: i64, long: bool| {
        n.kind = TokKind::Num;
        n.text = v.to_string();
        n.ival = v;
        n.is_unsigned = false;
        n.is_long = long;
    };
    match t.text.as_str() {
        "__LINE__" => num(&mut n, t.line as i64, false),
        "__FILE__" => {
            n.kind = TokKind::Str;
            n.text = String::from("<string>");
            n.sval = t.file.as_bytes().to_vec();
            n.ival = 0;
        }
        "__STDC__" => num(&mut n, 1, false),
        "__STDC_VERSION__" => num(&mut n, 201112, true),
        "__STDC_HOSTED__" => num(&mut n, 1, false),
        "__x86_64__" | "__linux__" | "__unix__" | "__LP64__" | "__rcc__" => {
            num(&mut n, 1, false)
        }
        "__SIZEOF_POINTER__" | "__SIZEOF_LONG__" => num(&mut n, 8, false),
        "__SIZEOF_INT__" => num(&mut n, 4, false),
        "__SIZEOF_SHORT__" => num(&mut n, 2, false),
        "__SIZEOF_CHAR__" => num(&mut n, 1, false),
        _ => return None,
    }
    Some(n)
}

#[derive(Clone, Debug)]
struct Cond {
    parent: bool,
    active: bool,
    taken: bool,
    seen_else: bool,
}

fn parse_macro_args(toks: &[Token], start: usize, at: &Token) -> Result<(Vec<Vec<Token>>, usize)> {
    let mut args = Vec::new();
    let mut cur = Vec::new();
    let mut depth = 0usize;
    let mut i = start;
    while i < toks.len() {
        let t = &toks[i];
        if t.is_punct("(") {
            depth += 1;
            if depth > 1 {
                cur.push(t.clone());
            }
        } else if t.is_punct(")") {
            depth -= 1;
            if depth == 0 {
                args.push(cur);
                return Ok((args, i + 1));
            }
            cur.push(t.clone());
        } else if t.is_punct(",") && depth == 1 {
            args.push(std::mem::take(&mut cur));
        } else {
            cur.push(t.clone());
        }
        i += 1;
    }
    Err(at.error("unterminated macro invocation"))
}

struct IfEval<'a> {
    toks: &'a [Token],
    pos: usize,
}

impl<'a> IfEval<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.toks.get(self.pos)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.peek().map(|t| t.is_punct(s)).unwrap_or(false) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn cond(&mut self) -> Result<i64> {
        let c = self.lor()?;
        if self.eat("?") {
            let a = self.cond()?;
            if !self.eat(":") {
                return Err(Error::plain("expected ':' in #if expression"));
            }
            let b = self.cond()?;
            Ok(if c != 0 { a } else { b })
        } else {
            Ok(c)
        }
    }
    fn lor(&mut self) -> Result<i64> {
        let mut v = self.land()?;
        while self.eat("||") {
            let r = self.land()?;
            v = if v != 0 || r != 0 { 1 } else { 0 };
        }
        Ok(v)
    }
    fn land(&mut self) -> Result<i64> {
        let mut v = self.bor()?;
        while self.eat("&&") {
            let r = self.bor()?;
            v = if v != 0 && r != 0 { 1 } else { 0 };
        }
        Ok(v)
    }
    fn bor(&mut self) -> Result<i64> {
        let mut v = self.bxor()?;
        while self.eat("|") {
            v |= self.bxor()?;
        }
        Ok(v)
    }
    fn bxor(&mut self) -> Result<i64> {
        let mut v = self.band()?;
        while self.eat("^") {
            v ^= self.band()?;
        }
        Ok(v)
    }
    fn band(&mut self) -> Result<i64> {
        let mut v = self.eq()?;
        while self.eat("&") {
            v &= self.eq()?;
        }
        Ok(v)
    }
    fn eq(&mut self) -> Result<i64> {
        let mut v = self.rel()?;
        loop {
            if self.eat("==") {
                v = (v == self.rel()?) as i64;
            } else if self.eat("!=") {
                v = (v != self.rel()?) as i64;
            } else {
                return Ok(v);
            }
        }
    }
    fn rel(&mut self) -> Result<i64> {
        let mut v = self.shift()?;
        loop {
            if self.eat("<") {
                v = (v < self.shift()?) as i64;
            } else if self.eat("<=") {
                v = (v <= self.shift()?) as i64;
            } else if self.eat(">") {
                v = (v > self.shift()?) as i64;
            } else if self.eat(">=") {
                v = (v >= self.shift()?) as i64;
            } else {
                return Ok(v);
            }
        }
    }
    fn shift(&mut self) -> Result<i64> {
        let mut v = self.add()?;
        loop {
            if self.eat("<<") {
                v = v.wrapping_shl(self.add()? as u32);
            } else if self.eat(">>") {
                v = v.wrapping_shr(self.add()? as u32);
            } else {
                return Ok(v);
            }
        }
    }
    fn add(&mut self) -> Result<i64> {
        let mut v = self.mul()?;
        loop {
            if self.eat("+") {
                v = v.wrapping_add(self.mul()?);
            } else if self.eat("-") {
                v = v.wrapping_sub(self.mul()?);
            } else {
                return Ok(v);
            }
        }
    }
    fn mul(&mut self) -> Result<i64> {
        let mut v = self.unary()?;
        loop {
            if self.eat("*") {
                v = v.wrapping_mul(self.unary()?);
            } else if self.eat("/") {
                let r = self.unary()?;
                if r == 0 {
                    return Err(Error::plain("division by zero in #if"));
                }
                v = v.wrapping_div(r);
            } else if self.eat("%") {
                let r = self.unary()?;
                if r == 0 {
                    return Err(Error::plain("division by zero in #if"));
                }
                v = v.wrapping_rem(r);
            } else {
                return Ok(v);
            }
        }
    }
    fn unary(&mut self) -> Result<i64> {
        if self.eat("+") {
            self.unary()
        } else if self.eat("-") {
            Ok(self.unary()?.wrapping_neg())
        } else if self.eat("!") {
            Ok((self.unary()? == 0) as i64)
        } else if self.eat("~") {
            Ok(!self.unary()?)
        } else if self.eat("(") {
            let v = self.cond()?;
            if !self.eat(")") {
                return Err(Error::plain("expected ')' in #if expression"));
            }
            Ok(v)
        } else if let Some(t) = self.peek() {
            match t.kind {
                TokKind::Num => {
                    self.pos += 1;
                    Ok(t.ival)
                }
                TokKind::Char => {
                    self.pos += 1;
                    Ok(t.ival)
                }
                TokKind::Ident => {
                    self.pos += 1;
                    Ok(0)
                }
                _ => Err(t.error("unexpected token in #if expression")),
            }
        } else {
            Err(Error::plain("unexpected end of #if expression"))
        }
    }
}

fn make_eof(file: Rc<str>) -> Token {
    Token {
        kind: TokKind::Eof,
        text: String::new(),
        ival: 0,
        sval: Vec::new(),
        is_unsigned: false,
        is_long: false,
        line: 1,
        col: 1,
        file,
        bol: true,
        space: false,
    }
}

fn builtin_header(name: &str) -> Option<&'static str> {
    Some(match name {
        "stdio.h" => STDIO_H,
        "stdlib.h" => STDLIB_H,
        "string.h" => STRING_H,
        "stddef.h" => STDDEF_H,
        "stdint.h" => STDINT_H,
        "stdbool.h" => STDBOOL_H,
        "assert.h" => ASSERT_H,
        "ctype.h" => CTYPE_H,
        "limits.h" => LIMITS_H,
        "errno.h" => ERRNO_H,
        "time.h" => TIME_H,
        "unistd.h" => UNISTD_H,
        "sys/types.h" => SYSTYPES_H,
        "stdalign.h" => STDALIGN_H,
        "stdnoreturn.h" => STDNORETURN_H,
        "iso646.h" => ISO646_H,
        _ => return None,
    })
}

const STDIO_H: &str = concat!(
    "#ifndef __RCC_STDIO_H\n#define __RCC_STDIO_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "typedef long ssize_t;\ntypedef struct __rcc_FILE FILE;\n",
    "extern FILE *stdin;\nextern FILE *stdout;\nextern FILE *stderr;\n",
    "int printf(const char *fmt, ...);\n",
    "int fprintf(FILE *stream, const char *fmt, ...);\n",
    "int sprintf(char *buf, const char *fmt, ...);\n",
    "int snprintf(char *buf, size_t n, const char *fmt, ...);\n",
    "int scanf(const char *fmt, ...);\n",
    "int sscanf(const char *s, const char *fmt, ...);\n",
    "int puts(const char *s);\nint putchar(int c);\nint getchar(void);\n",
    "int fputs(const char *s, FILE *stream);\nint fputc(int c, FILE *stream);\n",
    "FILE *fopen(const char *path, const char *mode);\nint fclose(FILE *stream);\n",
    "size_t fread(void *ptr, size_t size, size_t nmemb, FILE *stream);\n",
    "size_t fwrite(const void *ptr, size_t size, size_t nmemb, FILE *stream);\n",
    "int fflush(FILE *stream);\n",
    "int fgetc(FILE *stream);\nint getc(FILE *stream);\nint getchar(void);\n",
    "int fputc(int c, FILE *stream);\nint putc(int c, FILE *stream);\nint putchar(int c);\n",
    "char *fgets(char *s, int n, FILE *stream);\n",
    "int ungetc(int c, FILE *stream);\n",
    "int feof(FILE *stream);\nint ferror(FILE *stream);\nvoid clearerr(FILE *stream);\n",
    "int fseek(FILE *stream, long offset, int whence);\n",
    "long ftell(FILE *stream);\nvoid rewind(FILE *stream);\n",
    "void perror(const char *s);\n",
    "int remove(const char *path);\nint rename(const char *oldpath, const char *newpath);\n",
    "FILE *tmpfile(void);\n",
    "#define EOF (-1)\n#define SEEK_SET 0\n#define SEEK_CUR 1\n#define SEEK_END 2\n",
    "#endif\n"
);

const STDLIB_H: &str = concat!(
    "#ifndef __RCC_STDLIB_H\n#define __RCC_STDLIB_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "#define NULL ((void*)0)\n#define EXIT_SUCCESS 0\n#define EXIT_FAILURE 1\n",
    "#define RAND_MAX 2147483647\n",
    "void *malloc(size_t size);\nvoid *calloc(size_t nmemb, size_t size);\n",
    "void *realloc(void *ptr, size_t size);\nvoid free(void *ptr);\n",
    "void exit(int status);\nvoid abort(void);\n",
    "int atoi(const char *s);\nlong atol(const char *s);\n",
    "long strtol(const char *s, char **endptr, int base);\n",
    "unsigned long strtoul(const char *s, char **endptr, int base);\n",
    "int abs(int x);\nlong labs(long x);\nlong long llabs(long long x);\n",
    "int rand(void);\nvoid srand(unsigned int seed);\n",
    "char *getenv(const char *name);\nint system(const char *cmd);\n",
    "int atexit(void (*func)(void));\n",
    "void qsort(void *base, size_t nmemb, size_t size, int (*compar)(const void *, const void *));\n",
    "void *bsearch(const void *key, const void *base, size_t nmemb, size_t size, int (*compar)(const void *, const void *));\n",
    "#endif\n"
);

const STRING_H: &str = concat!(
    "#ifndef __RCC_STRING_H\n#define __RCC_STRING_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "void *memcpy(void *dest, const void *src, size_t n);\n",
    "void *memmove(void *dest, const void *src, size_t n);\n",
    "void *memset(void *s, int c, size_t n);\n",
    "int memcmp(const void *s1, const void *s2, size_t n);\n",
    "size_t strlen(const char *s);\n",
    "char *strcpy(char *dest, const char *src);\n",
    "char *strncpy(char *dest, const char *src, size_t n);\n",
    "char *strcat(char *dest, const char *src);\n",
    "char *strncat(char *dest, const char *src, size_t n);\n",
    "int strcmp(const char *s1, const char *s2);\n",
    "int strncmp(const char *s1, const char *s2, size_t n);\n",
    "char *strchr(const char *s, int c);\nchar *strrchr(const char *s, int c);\n",
    "char *strstr(const char *haystack, const char *needle);\n",
    "char *strtok(char *str, const char *delim);\n",
    "size_t strspn(const char *s, const char *accept);\n",
    "size_t strcspn(const char *s, const char *reject);\n",
    "char *strpbrk(const char *s, const char *accept);\n",
    "char *strerror(int errnum);\n",
    "void *memchr(const void *s, int c, size_t n);\n",
    "char *strdup(const char *s);\n",
    "#endif\n"
);

const STDDEF_H: &str = concat!(
    "#ifndef __RCC_STDDEF_H\n#define __RCC_STDDEF_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "#ifndef __RCC_PTRDIFF_T\n#define __RCC_PTRDIFF_T\ntypedef long ptrdiff_t;\n#endif\n",
    "#ifndef NULL\n#define NULL ((void*)0)\n#endif\n",
    "#define offsetof(type, member) __builtin_offsetof(type, member)\n",
    "#endif\n"
);

const STDINT_H: &str = concat!(
    "#ifndef __RCC_STDINT_H\n#define __RCC_STDINT_H\n",
    "typedef signed char int8_t;\ntypedef unsigned char uint8_t;\n",
    "typedef short int16_t;\ntypedef unsigned short uint16_t;\n",
    "typedef int int32_t;\ntypedef unsigned int uint32_t;\n",
    "typedef long int64_t;\ntypedef unsigned long uint64_t;\n",
    "typedef long intptr_t;\ntypedef unsigned long uintptr_t;\n",
    "typedef long intmax_t;\ntypedef unsigned long uintmax_t;\n",
    "#define INT8_MIN (-128)\n#define INT8_MAX 127\n",
    "#define UINT8_MAX 255\n#define INT16_MIN (-32768)\n#define INT16_MAX 32767\n",
    "#define UINT16_MAX 65535\n#define INT32_MIN (-2147483647-1)\n",
    "#define INT32_MAX 2147483647\n#define UINT32_MAX 4294967295U\n",
    "#define INT64_MIN (-9223372036854775807L-1)\n",
    "#define INT64_MAX 9223372036854775807L\n",
    "#define UINT64_MAX 18446744073709551615UL\n",
    "#define SIZE_MAX 18446744073709551615UL\n",
    "#endif\n"
);

const STDBOOL_H: &str = concat!(
    "#ifndef __RCC_STDBOOL_H\n#define __RCC_STDBOOL_H\n",
    "#define bool _Bool\n#define true 1\n#define false 0\n",
    "#define __bool_true_false_are_defined 1\n#endif\n"
);

const ASSERT_H: &str = concat!(
    "#ifndef __RCC_ASSERT_H\n#define __RCC_ASSERT_H\n",
    "#define assert(e) ((void)0)\n#endif\n"
);

const CTYPE_H: &str = concat!(
    "#ifndef __RCC_CTYPE_H\n#define __RCC_CTYPE_H\n",
    "int isalnum(int c);\nint isalpha(int c);\nint isblank(int c);\n",
    "int iscntrl(int c);\nint isdigit(int c);\nint isgraph(int c);\n",
    "int islower(int c);\nint isprint(int c);\nint ispunct(int c);\n",
    "int isspace(int c);\nint isupper(int c);\nint isxdigit(int c);\n",
    "int isascii(int c);\nint toascii(int c);\n",
    "int tolower(int c);\nint toupper(int c);\n",
    "#endif\n"
);

const LIMITS_H: &str = concat!(
    "#ifndef __RCC_LIMITS_H\n#define __RCC_LIMITS_H\n",
    "#define CHAR_BIT 8\n#define SCHAR_MIN (-128)\n#define SCHAR_MAX 127\n",
    "#define UCHAR_MAX 255\n#define SHRT_MIN (-32768)\n#define SHRT_MAX 32767\n",
    "#define USHRT_MAX 65535\n#define INT_MIN (-2147483647-1)\n",
    "#define INT_MAX 2147483647\n#define UINT_MAX 4294967295U\n",
    "#define LONG_MIN (-9223372036854775807L-1)\n",
    "#define LONG_MAX 9223372036854775807L\n",
    "#define ULONG_MAX 18446744073709551615UL\n",
    "#endif\n"
);

const ERRNO_H: &str = concat!(
    "#ifndef __RCC_ERRNO_H\n#define __RCC_ERRNO_H\n",
    "int *__errno_location(void);\n#define errno (*__errno_location())\n",
    "#define EDOM 33\n#define ERANGE 34\n#define ENOENT 2\n#define EINVAL 22\n",
    "#endif\n"
);

const TIME_H: &str = concat!(
    "#ifndef __RCC_TIME_H\n#define __RCC_TIME_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "typedef long time_t;\n",
    "typedef long clock_t;\n",
    "#define CLOCKS_PER_SEC 1000000L\n",
    "time_t time(time_t *t);\n",
    "clock_t clock(void);\n",
    "#endif\n"
);

const UNISTD_H: &str = concat!(
    "#ifndef __RCC_UNISTD_H\n#define __RCC_UNISTD_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "typedef long ssize_t;\ntypedef long off_t;\n",
    "ssize_t read(int fd, void *buf, size_t count);\n",
    "ssize_t write(int fd, const void *buf, size_t count);\n",
    "int close(int fd);\n",
    "int unlink(const char *path);\n",
    "int access(const char *path, int mode);\n",
    "int chdir(const char *path);\n",
    "char *getcwd(char *buf, size_t size);\n",
    "int getpid(void);\nunsigned int sleep(unsigned int seconds);\n",
    "int usleep(unsigned int usec);\n",
    "off_t lseek(int fd, off_t offset, int whence);\n",
    "#endif\n"
);

const STDALIGN_H: &str = concat!(
    "#ifndef __RCC_STDALIGN_H\n#define __RCC_STDALIGN_H\n",
    "#define alignas(x)\n#define alignof _Alignof\n",
    "#define __alignas_is_defined 1\n#define __alignof_is_defined 1\n",
    "#endif\n"
);

const STDNORETURN_H: &str = concat!(
    "#ifndef __RCC_STDNORETURN_H\n#define __RCC_STDNORETURN_H\n",
    "#define noreturn _Noreturn\n#endif\n"
);

const ISO646_H: &str = concat!(
    "#ifndef __RCC_ISO646_H\n#define __RCC_ISO646_H\n",
    "#define and &&\n#define and_eq &=\n#define bitand &\n#define bitor |\n",
    "#define compl ~\n#define not !\n#define not_eq !=\n#define or ||\n",
    "#define or_eq |=\n#define xor ^\n#define xor_eq ^=\n#endif\n"
);

const SYSTYPES_H: &str = concat!(
    "#ifndef __RCC_SYS_TYPES_H\n#define __RCC_SYS_TYPES_H\n",
    "#ifndef __RCC_SIZE_T\n#define __RCC_SIZE_T\ntypedef unsigned long size_t;\n#endif\n",
    "typedef long ssize_t;\ntypedef long off_t;\ntypedef unsigned int mode_t;\n",
    "typedef int pid_t;\ntypedef unsigned int uid_t;\ntypedef unsigned int gid_t;\n",
    "typedef unsigned long dev_t;\ntypedef unsigned long ino_t;\ntypedef unsigned long nlink_t;\n",
    "#endif\n"
);
