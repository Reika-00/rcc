use std::collections::HashMap;

use crate::ast::*;
use crate::error::{Error, Result};
use crate::lexer::{TokKind, Token};
use crate::types::{align_up, promote, usual_arith, Member, Param, Type, TypeCtx};

#[derive(Clone, Debug)]
enum Sym {
    Var(usize),
    Typedef(Type),
    EnumConst(i64),
}

#[derive(Default)]
struct Scope {
    vars: HashMap<String, Sym>,
    tags: HashMap<String, Type>,
}

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    ctx: TypeCtx,
    objs: Vec<Obj>,
    functions: Vec<Function>,
    globals: Vec<Global>,
    scopes: Vec<Scope>,
    frame_size: usize,
    current_ret: Type,
    current_func_name: String,
    static_counter: usize,
}

#[derive(Clone, Debug)]
struct DeclSpec {
    ty: Type,
    is_typedef: bool,
    is_static: bool,
    is_extern: bool,
}

impl Parser {
    pub fn parse(toks: Vec<Token>) -> Result<Program> {
        let mut p = Parser {
            toks,
            pos: 0,
            ctx: TypeCtx::new(),
            objs: Vec::new(),
            functions: Vec::new(),
            globals: Vec::new(),
            scopes: vec![Scope::default()],
            frame_size: 0,
            current_ret: Type::Void,
            current_func_name: String::new(),
            static_counter: 0,
        };
        p.parse_translation_unit()?;
        Ok(Program::new(p.ctx, p.objs, p.functions, p.globals))
    }

    fn peek(&self) -> &Token {
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn peek_at(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    fn at_eof(&self) -> bool {
        self.peek().kind == TokKind::Eof
    }

    fn consume_punct(&mut self, s: &str) -> bool {
        if self.peek().is_punct(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn consume_ident(&mut self, s: &str) -> bool {
        if self.peek().is_ident(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, s: &str) -> Result<Token> {
        if self.peek().is_punct(s) {
            let t = self.peek().clone();
            self.pos += 1;
            Ok(t)
        } else {
            Err(self.peek().error(format!("expected '{}', found '{}'", s, self.peek().text)))
        }
    }

    fn expect_ident(&mut self) -> Result<Token> {
        if self.peek().kind == TokKind::Ident {
            let t = self.peek().clone();
            self.pos += 1;
            Ok(t)
        } else {
            Err(self.peek().error("expected identifier"))
        }
    }

    fn err<T>(&self, msg: impl Into<String>) -> Result<T> {
        Err(self.peek().error(msg))
    }

    fn push_scope(&mut self) {
        self.scopes.push(Scope::default());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn add_var(&mut self, name: String, id: usize) -> Result<()> {
        let cur = self.scopes.last_mut().unwrap();
        if cur.vars.contains_key(&name) {
            return self.err(format!("redefinition of '{}'", name));
        }
        cur.vars.insert(name, Sym::Var(id));
        Ok(())
    }

    fn add_typedef(&mut self, name: String, ty: Type) -> Result<()> {
        let cur = self.scopes.last_mut().unwrap();
        if let Some(Sym::Typedef(old)) = cur.vars.get(&name) {
            if *old == ty {
                return Ok(());
            }
            return self.err(format!("conflicting typedef for '{}'", name));
        }
        if cur.vars.contains_key(&name) {
            return self.err(format!("redefinition of '{}'", name));
        }
        cur.vars.insert(name, Sym::Typedef(ty));
        Ok(())
    }

    fn add_enum_const(&mut self, name: String, val: i64) -> Result<()> {
        let cur = self.scopes.last_mut().unwrap();
        if cur.vars.contains_key(&name) {
            return self.err(format!("redefinition of '{}'", name));
        }
        cur.vars.insert(name, Sym::EnumConst(val));
        Ok(())
    }

    fn lookup(&self, name: &str) -> Option<Sym> {
        for s in self.scopes.iter().rev() {
            if let Some(v) = s.vars.get(name) {
                return Some(v.clone());
            }
        }
        None
    }

    fn lookup_typedef(&self, name: &str) -> Option<Type> {
        match self.lookup(name) {
            Some(Sym::Typedef(t)) => Some(t),
            _ => None,
        }
    }

    fn lookup_tag(&self, name: &str) -> Option<Type> {
        for s in self.scopes.iter().rev() {
            if let Some(t) = s.tags.get(name) {
                return Some(t.clone());
            }
        }
        None
    }

    fn lookup_tag_current(&self, name: &str) -> Option<Type> {
        self.scopes.last().unwrap().tags.get(name).cloned()
    }

    fn insert_tag(&mut self, name: String, ty: Type) {
        self.scopes.last_mut().unwrap().tags.insert(name, ty);
    }

    fn is_typename(&self, tok: &Token) -> bool {
        if tok.kind != TokKind::Ident {
            return false;
        }
        match tok.text.as_str() {
            "void" | "_Bool" | "char" | "short" | "int" | "long" | "signed" | "unsigned"
            | "float" | "double" | "struct" | "union" | "enum" | "const" | "volatile"
            | "restrict" | "_Atomic" | "typedef" | "static" | "extern" | "auto" | "register"
            | "inline" | "_Noreturn" => true,
            _ => self.lookup_typedef(&tok.text).is_some(),
        }
    }

    fn is_decl_start(&self) -> bool {
        let t = self.peek();
        if t.kind != TokKind::Ident {
            return false;
        }
        match t.text.as_str() {
            "typedef" | "static" | "extern" | "auto" | "register" | "inline" | "const"
            | "volatile" | "restrict" | "_Atomic" | "void" | "_Bool" | "char" | "short"
            | "int" | "long" | "signed" | "unsigned" | "float" | "double" | "struct"
            | "union" | "enum" | "__attribute__" | "__extension__" | "_Noreturn" => true,
            _ => self.lookup_typedef(&t.text).is_some(),
        }
    }

    fn parse_translation_unit(&mut self) -> Result<()> {
        while !self.at_eof() {
            if self.consume_punct(";") {
                continue;
            }
            if self.peek().is_ident("_Static_assert") {
                self.parse_static_assert()?;
                continue;
            }
            let ds = self.parse_declspec()?;
            if self.consume_punct(";") {
                continue;
            }
            let mut need_semi = true;
            loop {
                let (name, ty) = self.declarator(ds.ty.clone())?;
                self.skip_attributes()?;
                let name = match name {
                    Some(n) => n,
                    None => return Err(self.peek().error("expected declarator name")),
                };
                if ds.is_typedef {
                    self.add_typedef(name, ty)?;
                } else if ty.is_function() {
                    let is_def = self.peek().is_punct("{");
                    let id = self.declare_function(&name, ty.clone(), ds.is_static, is_def)?;
                    if is_def {
                        self.parse_function_definition(id, ty)?;
                        need_semi = false;
                        break;
                    }
                } else {
                    let init = if self.consume_punct("=") {
                        Some(self.parse_initializer(&ty)?)
                    } else {
                        None
                    };
                    let ty = infer_array_size(ty, &init)?;
                    self.declare_global_var(
                        &name,
                        ty,
                        ds.is_extern,
                        ds.is_static,
                        init,
                    )?;
                }
                if self.consume_punct(",") {
                    continue;
                }
                break;
            }
            if need_semi {
                self.expect_punct(";")?;
            }
        }
        Ok(())
    }

    fn parse_static_assert(&mut self) -> Result<()> {
        self.consume_ident("_Static_assert");
        self.expect_punct("(")?;
        let e = self.parse_conditional()?;
        let v = self.eval_const(&e)?;
        if self.consume_punct(",") {
            if self.peek().kind == TokKind::Str {
                self.pos += 1;
            }
        }
        self.expect_punct(")")?;
        self.expect_punct(";")?;
        if v == 0 {
            return Err(self.peek().error("static assertion failed"));
        }
        Ok(())
    }

    fn parse_declspec(&mut self) -> Result<DeclSpec> {
        let mut base_ty: Option<Type> = None;
        let mut explicit_base = false;
        let mut sign: Option<bool> = None;
        let mut is_short = false;
        let mut long_count = 0usize;
        let mut int_seen = false;
        let mut char_seen = false;
        let mut is_typedef = false;
        let mut is_static = false;
        let mut is_extern = false;
        let mut any = false;

        loop {
            let t = self.peek().clone();
            if t.kind != TokKind::Ident {
                break;
            }
            match t.text.as_str() {
                "typedef" => {
                    self.pos += 1;
                    is_typedef = true;
                    any = true;
                }
                "static" => {
                    self.pos += 1;
                    is_static = true;
                    any = true;
                }
                "extern" => {
                    self.pos += 1;
                    is_extern = true;
                    any = true;
                }
                "auto" | "register" | "inline" | "_Thread_local" | "_Noreturn" => {
                    self.pos += 1;
                    any = true;
                }
                "const" | "volatile" | "restrict" | "_Atomic" => {
                    self.pos += 1;
                    any = true;
                }
                "__extension__" => {
                    self.pos += 1;
                }
                "__attribute__" => {
                    self.pos += 1;
                    self.skip_attribute()?;
                }
                "void" => {
                    self.pos += 1;
                    base_ty = Some(Type::Void);
                    explicit_base = true;
                    any = true;
                }
                "_Bool" => {
                    self.pos += 1;
                    base_ty = Some(Type::Bool);
                    explicit_base = true;
                    any = true;
                }
                "char" => {
                    self.pos += 1;
                    char_seen = true;
                    any = true;
                }
                "short" => {
                    self.pos += 1;
                    is_short = true;
                    any = true;
                }
                "int" => {
                    self.pos += 1;
                    int_seen = true;
                    any = true;
                }
                "long" => {
                    self.pos += 1;
                    long_count += 1;
                    any = true;
                }
                "signed" => {
                    self.pos += 1;
                    if sign == Some(false) {
                        return self.err("both signed and unsigned specified");
                    }
                    sign = Some(true);
                    any = true;
                }
                "unsigned" => {
                    self.pos += 1;
                    if sign == Some(true) {
                        return self.err("both signed and unsigned specified");
                    }
                    sign = Some(false);
                    any = true;
                }
                "float" | "double" => {
                    return self.err("floating-point types are not supported by rcc");
                }
                "struct" => {
                    self.pos += 1;
                    let ty = self.parse_struct(false)?;
                    if explicit_base || char_seen || is_short || long_count > 0 || int_seen {
                        return self.err("invalid type specifier combination");
                    }
                    base_ty = Some(ty);
                    explicit_base = true;
                    any = true;
                }
                "union" => {
                    self.pos += 1;
                    let ty = self.parse_struct(true)?;
                    if explicit_base || char_seen || is_short || long_count > 0 || int_seen {
                        return self.err("invalid type specifier combination");
                    }
                    base_ty = Some(ty);
                    explicit_base = true;
                    any = true;
                }
                "enum" => {
                    self.pos += 1;
                    let ty = self.parse_enum()?;
                    if explicit_base || char_seen || is_short || long_count > 0 || int_seen {
                        return self.err("invalid type specifier combination");
                    }
                    base_ty = Some(ty);
                    explicit_base = true;
                    any = true;
                }
                _ => {
                    if let Some(td) = self.lookup_typedef(&t.text) {
                        if explicit_base || char_seen || is_short || long_count > 0 || int_seen
                            || sign.is_some()
                        {
                            break;
                        }
                        self.pos += 1;
                        base_ty = Some(td);
                        explicit_base = true;
                        any = true;
                    } else {
                        break;
                    }
                }
            }
        }

        if !any {
            return self.err("expected type specifier");
        }

        let ty = if let Some(b) = base_ty {
            if sign.is_some() || char_seen || is_short || long_count > 0 || int_seen {
                return self.err("invalid type specifier combination");
            }
            b
        } else if char_seen {
            if is_short || long_count > 0 || int_seen {
                return self.err("invalid type specifier combination");
            }
            if sign == Some(false) {
                Type::UChar
            } else {
                Type::Char
            }
        } else if is_short {
            if long_count > 0 || int_seen {
                return self.err("invalid type specifier combination");
            }
            if sign == Some(false) {
                Type::UShort
            } else {
                Type::Short
            }
        } else if long_count > 0 {
            if int_seen {
                // long int is fine
            }
            if sign == Some(false) {
                Type::ULong
            } else {
                Type::Long
            }
        } else {
            if sign == Some(false) {
                Type::UInt
            } else {
                Type::Int
            }
        };

        if is_static && is_extern {
            return self.err("both static and extern specified");
        }

        Ok(DeclSpec {
            ty,
            is_typedef,
            is_static,
            is_extern,
        })
    }

    fn skip_attribute(&mut self) -> Result<()> {
        if self.consume_punct("(") {
            let mut depth = 1;
            while depth > 0 {
                if self.at_eof() {
                    return self.err("unterminated __attribute__");
                }
                if self.consume_punct("(") {
                    depth += 1;
                } else if self.consume_punct(")") {
                    depth -= 1;
                } else {
                    self.pos += 1;
                }
            }
        }
        Ok(())
    }

    fn skip_attributes(&mut self) -> Result<()> {
        while self.peek().is_ident("__attribute__") {
            self.pos += 1;
            self.skip_attribute()?;
        }
        Ok(())
    }

    fn parse_struct(&mut self, is_union: bool) -> Result<Type> {
        let tag = if self.peek().kind == TokKind::Ident && !self.peek().is_punct("{") {
            let t = self.expect_ident()?;
            Some(t.text)
        } else {
            None
        };

        if self.consume_punct("{") {
            let id = if let Some(tag) = &tag {
                if let Some(Type::Struct(id)) | Some(Type::Union(id)) = self.lookup_tag_current(tag) {
                    if self.ctx.structs[id].complete {
                        return self.err(format!("redefinition of '{}'", tag));
                    }
                    id
                } else {
                    let id = self.ctx.add_incomplete(Some(tag.clone()), is_union);
                    self.insert_tag(tag.clone(), if is_union { Type::Union(id) } else { Type::Struct(id) });
                    id
                }
            } else {
                self.ctx.add_incomplete(None, is_union)
            };

            let mut members = Vec::new();
            while !self.consume_punct("}") {
                if self.at_eof() {
                    return self.err("unterminated struct/union definition");
                }
                if self.peek().is_ident("_Static_assert") {
                    self.parse_static_assert()?;
                    continue;
                }
                let ds = self.parse_declspec()?;
                if self.consume_punct(";") {
                    continue;
                }
                loop {
                    let (name, ty) = self.declarator(ds.ty.clone())?;
                    self.skip_attributes()?;
                    let name = match name {
                        Some(n) => n,
                        None => return self.err("member name required"),
                    };
                    if self.consume_punct(":") {
                        return self.err("bit-fields are not supported");
                    }
                    members.push(Member {
                        name,
                        ty,
                        offset: 0,
                    });
                    if self.consume_punct(",") {
                        continue;
                    }
                    break;
                }
                self.expect_punct(";")?;
            }
            self.ctx.define_struct(id, members);
            return Ok(if is_union { Type::Union(id) } else { Type::Struct(id) });
        }

        let tag = match tag {
            Some(t) => t,
            None => return self.err("expected struct/union tag or definition"),
        };
        if let Some(ty) = self.lookup_tag(&tag) {
            match (&ty, is_union) {
                (Type::Struct(_), false) | (Type::Union(_), true) => return Ok(ty),
                _ => return self.err(format!("'{}' defined as wrong kind of tag", tag)),
            }
        }
        let id = self.ctx.add_incomplete(Some(tag.clone()), is_union);
        let ty = if is_union { Type::Union(id) } else { Type::Struct(id) };
        self.insert_tag(tag, ty.clone());
        Ok(ty)
    }

    fn parse_enum(&mut self) -> Result<Type> {
        let tag = if self.peek().kind == TokKind::Ident && !self.peek().is_punct("{") {
            let t = self.expect_ident()?;
            Some(t.text)
        } else {
            None
        };

        if self.consume_punct("{") {
            let id = if let Some(tag) = &tag {
                if let Some(Type::Enum(id)) = self.lookup_tag_current(tag) {
                    if self.ctx.enums[id].complete {
                        return self.err(format!("redefinition of '{}'", tag));
                    }
                    id
                } else {
                    let id = self.ctx.add_enum(Some(tag.clone()), false);
                    self.insert_tag(tag.clone(), Type::Enum(id));
                    id
                }
            } else {
                self.ctx.add_enum(None, false)
            };
            let mut val: i64 = 0;
            loop {
                if self.consume_punct("}") {
                    break;
                }
                let name = self.expect_ident()?.text;
                if self.consume_punct("=") {
                    let e = self.parse_conditional()?;
                    val = self.eval_const(&e)?;
                }
                self.add_enum_const(name, val)?;
                val = val.wrapping_add(1);
                if self.consume_punct(",") {
                    if self.consume_punct("}") {
                        break;
                    }
                    continue;
                }
                self.expect_punct("}")?;
                break;
            }
            self.ctx.enums[id].complete = true;
            return Ok(Type::Enum(id));
        }

        let tag = match tag {
            Some(t) => t,
            None => return self.err("expected enum tag or definition"),
        };
        if let Some(ty) = self.lookup_tag(&tag) {
            match ty {
                Type::Enum(_) => return Ok(ty),
                _ => return self.err(format!("'{}' defined as wrong kind of tag", tag)),
            }
        }
        let id = self.ctx.add_enum(Some(tag.clone()), false);
        let ty = Type::Enum(id);
        self.insert_tag(tag, ty.clone());
        Ok(ty)
    }

    fn declarator(&mut self, ty: Type) -> Result<(Option<String>, Type)> {
        let mut ty = ty;
        while self.consume_punct("*") {
            while self.peek().is_ident("const")
                || self.peek().is_ident("volatile")
                || self.peek().is_ident("restrict")
                || self.peek().is_ident("_Atomic")
            {
                self.pos += 1;
            }
            ty = Type::Ptr(Box::new(ty));
        }

        if self.consume_punct("(") {
            let start = self.pos;
            let _ = self.declarator(Type::Int)?;
            self.expect_punct(")")?;
            let outer_ty = self.type_suffix(ty)?;
            let after = self.pos;
            self.pos = start;
            let (name, inner_ty) = self.declarator(outer_ty)?;
            self.expect_punct(")")?;
            self.pos = after;
            return Ok((name, inner_ty));
        }

        let name = if self.peek().kind == TokKind::Ident {
            let t = self.expect_ident()?;
            Some(t.text)
        } else {
            None
        };
        let ty = self.type_suffix(ty)?;
        Ok((name, ty))
    }

    fn type_suffix(&mut self, ty: Type) -> Result<Type> {
        if self.consume_punct("(") {
            let (params, variadic) = self.parse_params()?;
            return Ok(Type::Func {
                ret: Box::new(ty),
                params,
                variadic,
            });
        }
        if self.consume_punct("[") {
            while self.peek().is_ident("static")
                || self.peek().is_ident("const")
                || self.peek().is_ident("volatile")
                || self.peek().is_ident("restrict")
            {
                self.pos += 1;
            }
            let len = if self.consume_punct("]") {
                0
            } else {
                let e = self.parse_conditional()?;
                let v = self.eval_const(&e)?;
                if v < 0 {
                    return self.err("array size is negative");
                }
                self.expect_punct("]")?;
                v as usize
            };
            let inner = self.type_suffix(ty)?;
            return Ok(Type::Array(Box::new(inner), len));
        }
        Ok(ty)
    }

    fn parse_params(&mut self) -> Result<(Vec<Param>, bool)> {
        let mut params = Vec::new();
        let mut variadic = false;
        if self.consume_punct(")") {
            return Ok((params, variadic));
        }
        if self.peek().is_ident("void") && self.peek_at(1).is_punct(")") {
            self.pos += 2;
            return Ok((params, variadic));
        }
        loop {
            if self.consume_punct("...") {
                variadic = true;
                self.expect_punct(")")?;
                break;
            }
            let ds = self.parse_declspec()?;
            if ds.is_typedef {
                return self.err("typedef not allowed in parameter list");
            }
            let (name, ty) = self.declarator(ds.ty.clone())?;
            self.skip_attributes()?;
            let ty = match ty {
                Type::Array(elem, _) => Type::Ptr(elem),
                Type::Func { .. } => Type::Ptr(Box::new(ty)),
                _ => ty,
            };
            params.push(Param { name, ty });
            if self.consume_punct(",") {
                continue;
            }
            self.expect_punct(")")?;
            break;
        }
        Ok((params, variadic))
    }

    fn declare_function(
        &mut self,
        name: &str,
        ty: Type,
        is_static: bool,
        is_definition: bool,
    ) -> Result<usize> {
        if let Some((ret, _, _)) = ty.func_parts() {
            if ret.is_struct_or_union() {
                return self.err("struct/union return values are not supported");
            }
        }
        if let Some(Sym::Var(id)) = self.scopes[0].vars.get(name).cloned() {
            if !self.objs[id].is_function {
                return self.err(format!("'{}' redeclared as function", name));
            }
            if is_definition && self.objs[id].is_definition {
                return self.err(format!("redefinition of '{}'", name));
            }
            if is_definition {
                self.objs[id].is_definition = true;
            }
            if is_static {
                self.objs[id].is_static = true;
            }
            self.objs[id].ty = ty;
            return Ok(id);
        }
        let id = self.objs.len();
        self.objs.push(Obj {
            name: name.to_string(),
            ty,
            is_local: false,
            is_static,
            is_function: true,
            is_definition,
            offset: 0,
        });
        self.scopes[0].vars.insert(name.to_string(), Sym::Var(id));
        Ok(id)
    }

    fn declare_global_var(
        &mut self,
        name: &str,
        ty: Type,
        is_extern: bool,
        is_static: bool,
        init: Option<Init>,
    ) -> Result<usize> {
        let id = if let Some(Sym::Var(id)) = self.scopes[0].vars.get(name).cloned() {
            if self.objs[id].is_function {
                return self.err(format!("'{}' redeclared as variable", name));
            }
            let old = self.objs[id].ty.clone();
            if old != ty {
                let compatible = match (&old, &ty) {
                    (Type::Array(a, 0), Type::Array(b, n)) => a == b && *n > 0,
                    (Type::Array(a, n), Type::Array(b, 0)) => a == b && *n > 0,
                    _ => false,
                };
                if !compatible {
                    return self.err(format!("conflicting types for '{}'", name));
                }
                if !matches!(old, Type::Array(_, 0)) {
                    // keep the more complete type
                } else {
                    self.objs[id].ty = ty.clone();
                }
            }
            if is_static {
                self.objs[id].is_static = true;
            }
            id
        } else {
            let id = self.objs.len();
            self.objs.push(Obj {
                name: name.to_string(),
                ty: ty.clone(),
                is_local: false,
                is_static,
                is_function: false,
                is_definition: false,
                offset: 0,
            });
            self.scopes[0].vars.insert(name.to_string(), Sym::Var(id));
            id
        };

        let definition = !is_extern || init.is_some();
        if definition {
            self.objs[id].is_definition = true;
        }
        if definition {
            if let Some(g) = self.globals.iter_mut().find(|g| g.obj == id) {
                if init.is_some() {
                    if g.init.is_some() {
                        return self.err(format!("redefinition of '{}'", name));
                    }
                    g.init = init;
                }
            } else {
                self.globals.push(Global { obj: id, init });
            }
        }
        Ok(id)
    }

    fn new_local(&mut self, name: String, ty: Type) -> usize {
        let align = ty.align_of(&self.ctx).max(1);
        let size = ty.size_of(&self.ctx).max(1);
        self.frame_size = align_up(self.frame_size, align);
        self.frame_size += size;
        let offset = -(self.frame_size as i64);
        let id = self.objs.len();
        self.objs.push(Obj {
            name,
            ty,
            is_local: true,
            is_static: false,
            is_function: false,
            is_definition: true,
            offset,
        });
        id
    }

    fn parse_function_definition(&mut self, obj: usize, ty: Type) -> Result<()> {
        let (ret, params, _) = match ty.func_parts() {
            Some((r, p, v)) => (r.clone(), p.to_vec(), v),
            None => return self.err("invalid function definition"),
        };
        if ret.is_struct_or_union() {
            return self.err("struct/union return values are not supported");
        }
        let saved_frame = self.frame_size;
        let saved_ret = self.current_ret.clone();
        let saved_name = self.current_func_name.clone();
        self.frame_size = 0;
        self.current_ret = ret.clone();
        self.current_func_name = self.objs[obj].name.clone();

        self.push_scope();
        let mut param_objs = Vec::new();
        for (i, p) in params.iter().enumerate() {
            if p.ty.is_struct_or_union() {
                return self.err("struct/union parameters are not supported");
            }
            let name = p.name.clone().unwrap_or_else(|| format!("__arg{}", i));
            let id = self.new_local(name.clone(), p.ty.clone());
            self.add_var(name, id)?;
            param_objs.push(id);
        }

        let body = self.parse_compound()?;
        self.pop_scope();

        let frame_size = align_up(self.frame_size, 16);
        self.functions.push(Function {
            obj,
            params: param_objs,
            body,
            frame_size,
            ret_ty: ret,
        });

        self.frame_size = saved_frame;
        self.current_ret = saved_ret;
        self.current_func_name = saved_name;
        Ok(())
    }

    fn parse_local_decl(&mut self) -> Result<Vec<Stmt>> {
        let ds = self.parse_declspec()?;
        let mut out = Vec::new();
        if self.consume_punct(";") {
            return Ok(out);
        }
        loop {
            let (name, ty) = self.declarator(ds.ty.clone())?;
            self.skip_attributes()?;
            let name = match name {
                Some(n) => n,
                None => return self.err("expected declarator name"),
            };
            if ds.is_typedef {
                self.add_typedef(name, ty)?;
            } else if ty.is_function() {
                let id = self.declare_function(&name, ty, ds.is_static, false)?;
                if self.scopes.len() > 1 {
                    self.add_var(name, id)?;
                }
            } else if ds.is_extern {
                let id = self.declare_global_var(&name, ty, true, false, None)?;
                self.add_var(name, id)?;
            } else if ds.is_static {
                let init = if self.consume_punct("=") {
                    Some(self.parse_initializer(&ty)?)
                } else {
                    None
                };
                let ty = infer_array_size(ty, &init)?;
                self.static_counter += 1;
                let mangled = format!(
                    "{}.{}.{}",
                    self.current_func_name, name, self.static_counter
                );
                let id = self.objs.len();
                self.objs.push(Obj {
                    name: mangled.clone(),
                    ty,
                    is_local: false,
                    is_static: true,
                    is_function: false,
                    is_definition: true,
                    offset: 0,
                });
                self.globals.push(Global { obj: id, init });
                self.add_var(name, id)?;
            } else {
                let init = if self.consume_punct("=") {
                    Some(self.parse_initializer(&ty)?)
                } else {
                    None
                };
                let ty = infer_array_size(ty, &init)?;
                let id = self.new_local(name.clone(), ty);
                self.add_var(name, id)?;
                if let Some(init) = init {
                    out.push(Stmt::Init { obj: id, init });
                }
            }
            if self.consume_punct(",") {
                continue;
            }
            break;
        }
        self.expect_punct(";")?;
        Ok(out)
    }

    fn parse_compound(&mut self) -> Result<Stmt> {
        self.expect_punct("{")?;
        self.push_scope();
        let mut stmts = Vec::new();
        while !self.consume_punct("}") {
            if self.at_eof() {
                return self.err("unterminated block");
            }
            if self.peek().is_ident("_Static_assert") {
                self.parse_static_assert()?;
                continue;
            }
            let is_label = self.peek().kind == TokKind::Ident && self.peek_at(1).is_punct(":");
            if !is_label && self.is_decl_start() {
                let mut d = self.parse_local_decl()?;
                stmts.append(&mut d);
            } else {
                stmts.push(self.parse_stmt()?);
            }
        }
        self.pop_scope();
        Ok(Stmt::Block(stmts))
    }

    fn parse_stmt(&mut self) -> Result<Stmt> {
        if self.consume_punct(";") {
            return Ok(Stmt::Null);
        }
        if self.consume_punct("{") {
            self.pos -= 1;
            return self.parse_compound();
        }
        if self.consume_ident("if") {
            self.expect_punct("(")?;
            let cond = self.parse_expr()?;
            self.expect_punct(")")?;
            let then = Box::new(self.parse_stmt()?);
            let els = if self.consume_ident("else") {
                Some(Box::new(self.parse_stmt()?))
            } else {
                None
            };
            return Ok(Stmt::If { cond, then, els });
        }
        if self.consume_ident("while") {
            self.expect_punct("(")?;
            let cond = self.parse_expr()?;
            self.expect_punct(")")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::While { cond, body });
        }
        if self.consume_ident("do") {
            let body = Box::new(self.parse_stmt()?);
            if !self.consume_ident("while") {
                return self.err("expected 'while' after do-body");
            }
            self.expect_punct("(")?;
            let cond = self.parse_expr()?;
            self.expect_punct(")")?;
            self.expect_punct(";")?;
            return Ok(Stmt::DoWhile { body, cond });
        }
        if self.consume_ident("for") {
            self.expect_punct("(")?;
            self.push_scope();
            let mut init = Vec::new();
            if self.consume_punct(";") {
            } else if self.is_decl_start() {
                init = self.parse_local_decl()?;
            } else {
                let e = self.parse_expr()?;
                init.push(Stmt::Expr(e));
                self.expect_punct(";")?;
            }
            let cond = if self.consume_punct(";") {
                None
            } else {
                let e = self.parse_expr()?;
                self.expect_punct(";")?;
                Some(e)
            };
            let inc = if self.consume_punct(")") {
                None
            } else {
                let e = self.parse_expr()?;
                self.expect_punct(")")?;
                Some(e)
            };
            let body = Box::new(self.parse_stmt()?);
            self.pop_scope();
            return Ok(Stmt::For {
                init,
                cond,
                inc,
                body,
            });
        }
        if self.consume_ident("switch") {
            self.expect_punct("(")?;
            let cond = self.parse_expr()?;
            self.expect_punct(")")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::Switch { cond, body });
        }
        if self.consume_ident("case") {
            let e = self.parse_conditional()?;
            let value = self.eval_const(&e)?;
            self.expect_punct(":")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::Case { value, body });
        }
        if self.consume_ident("default") {
            self.expect_punct(":")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::Default { body });
        }
        if self.consume_ident("break") {
            self.expect_punct(";")?;
            return Ok(Stmt::Break);
        }
        if self.consume_ident("continue") {
            self.expect_punct(";")?;
            return Ok(Stmt::Continue);
        }
        if self.consume_ident("return") {
            if self.consume_punct(";") {
                return Ok(Stmt::Return(None));
            }
            let e = self.parse_expr()?;
            self.expect_punct(";")?;
            return Ok(Stmt::Return(Some(e)));
        }
        if self.consume_ident("goto") {
            let name = self.expect_ident()?.text;
            self.expect_punct(";")?;
            return Ok(Stmt::Goto(name));
        }
        if self.peek().kind == TokKind::Ident && self.peek_at(1).is_punct(":") {
            let name = self.expect_ident()?.text;
            self.expect_punct(":")?;
            let body = Box::new(self.parse_stmt()?);
            return Ok(Stmt::Label(name, body));
        }
        let e = self.parse_expr()?;
        self.expect_punct(";")?;
        Ok(Stmt::Expr(e))
    }

    fn parse_initializer(&mut self, ty: &Type) -> Result<Init> {
        if self.consume_punct("{") {
            let mut list = Vec::new();
            if self.consume_punct("}") {
                return Ok(Init::List(list));
            }
            match ty {
                Type::Array(elem, _) => {
                    loop {
                        if self.consume_punct("}") {
                            break;
                        }
                        list.push(self.parse_initializer(elem)?);
                        if self.consume_punct(",") {
                            if self.consume_punct("}") {
                                break;
                            }
                            continue;
                        }
                        self.expect_punct("}")?;
                        break;
                    }
                }
                Type::Struct(id) | Type::Union(id) => {
                    let members = self.ctx.structs[*id].members.clone();
                    let limit = if matches!(ty, Type::Union(_)) {
                        1
                    } else {
                        members.len()
                    };
                    let mut idx = 0;
                    loop {
                        if self.consume_punct("}") {
                            break;
                        }
                        if idx >= limit {
                            return self.err("too many initializers");
                        }
                        list.push(self.parse_initializer(&members[idx].ty)?);
                        idx += 1;
                        if self.consume_punct(",") {
                            if self.consume_punct("}") {
                                break;
                            }
                            continue;
                        }
                        self.expect_punct("}")?;
                        break;
                    }
                }
                _ => {
                    let e = self.parse_assign()?;
                    list.push(Init::Expr(e));
                    if self.consume_punct(",") {
                        // allow trailing comma
                    }
                    self.expect_punct("}")?;
                }
            }
            return Ok(Init::List(list));
        }

        if let Type::Array(elem, _) = ty {
            if matches!(elem.as_ref(), Type::Char | Type::UChar) && self.peek().kind == TokKind::Str {
                let mut bytes = self.peek().sval.clone();
                self.pos += 1;
                while self.peek().kind == TokKind::Str {
                    bytes.extend_from_slice(&self.peek().sval);
                    self.pos += 1;
                }
                return Ok(Init::Str(bytes));
            }
        }

        let e = self.parse_assign()?;
        Ok(Init::Expr(e))
    }

    fn parse_expr(&mut self) -> Result<Expr> {
        let mut e = self.parse_assign()?;
        while self.consume_punct(",") {
            let r = decay(self.parse_assign()?);
            let ty = r.ty.clone();
            e = Expr {
                kind: ExprKind::Comma(Box::new(e), Box::new(r)),
                ty,
            };
        }
        Ok(e)
    }

    fn parse_assign(&mut self) -> Result<Expr> {
        let lhs = self.parse_conditional()?;
        let op = if self.peek().is_punct("=") {
            self.pos += 1;
            None
        } else if self.peek().is_punct("+=") {
            self.pos += 1;
            Some(BinOp::Add)
        } else if self.peek().is_punct("-=") {
            self.pos += 1;
            Some(BinOp::Sub)
        } else if self.peek().is_punct("*=") {
            self.pos += 1;
            Some(BinOp::Mul)
        } else if self.peek().is_punct("/=") {
            self.pos += 1;
            Some(BinOp::Div)
        } else if self.peek().is_punct("%=") {
            self.pos += 1;
            Some(BinOp::Mod)
        } else if self.peek().is_punct("<<=") {
            self.pos += 1;
            Some(BinOp::Shl)
        } else if self.peek().is_punct(">>=") {
            self.pos += 1;
            Some(BinOp::Shr)
        } else if self.peek().is_punct("&=") {
            self.pos += 1;
            Some(BinOp::BitAnd)
        } else if self.peek().is_punct("|=") {
            self.pos += 1;
            Some(BinOp::BitOr)
        } else if self.peek().is_punct("^=") {
            self.pos += 1;
            Some(BinOp::BitXor)
        } else {
            return Ok(lhs);
        };

        if !is_lvalue(&lhs) {
            return self.err("left operand of assignment is not an lvalue");
        }
        if lhs.ty.is_array() || lhs.ty.is_function() {
            return self.err("cannot assign to array or function");
        }
        let rhs = decay(self.parse_assign()?);
        let ty = lhs.ty.clone();
        if let Some(op) = op {
            self.check_compound(op, &lhs, &rhs)?;
            Ok(Expr {
                kind: ExprKind::CompoundAssign(op, Box::new(lhs), Box::new(rhs)),
                ty,
            })
        } else {
            if lhs.ty.is_struct_or_union() {
                if lhs.ty != rhs.ty {
                    return self.err("incompatible struct/union assignment");
                }
            }
            Ok(Expr {
                kind: ExprKind::Assign(Box::new(lhs), Box::new(rhs)),
                ty,
            })
        }
    }

    fn check_compound(&self, op: BinOp, lhs: &Expr, rhs: &Expr) -> Result<()> {
        match op {
            BinOp::Add | BinOp::Sub => {
                if lhs.ty.is_pointer() {
                    if !rhs.ty.is_integer() {
                        return Err(self.peek().error("pointer arithmetic requires integer operand"));
                    }
                } else if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return Err(self.peek().error("invalid operands to compound assignment"));
                }
            }
            BinOp::Shl | BinOp::Shr => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return Err(self.peek().error("invalid operands to shift assignment"));
                }
            }
            _ => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return Err(self.peek().error("invalid operands to compound assignment"));
                }
            }
        }
        Ok(())
    }

    fn parse_conditional(&mut self) -> Result<Expr> {
        let cond = self.parse_logor()?;
        if !self.consume_punct("?") {
            return Ok(cond);
        }
        let then = decay(self.parse_expr()?);
        self.expect_punct(":")?;
        let els = decay(self.parse_conditional()?);
        let ty = if then.ty.is_pointer() && els.ty.is_pointer() {
            then.ty.clone()
        } else if then.ty.is_pointer() && is_null_const(&els) {
            then.ty.clone()
        } else if els.ty.is_pointer() && is_null_const(&then) {
            els.ty.clone()
        } else if then.ty.is_pointer() || els.ty.is_pointer() {
            return self.err("incompatible pointer types in conditional expression");
        } else if then.ty.is_integer() && els.ty.is_integer() {
            usual_arith(&then.ty, &els.ty)
        } else if matches!(then.ty, Type::Void) || matches!(els.ty, Type::Void) {
            Type::Void
        } else {
            return self.err("incompatible operands to conditional expression");
        };
        Ok(Expr {
            kind: ExprKind::Cond(Box::new(cond), Box::new(then), Box::new(els)),
            ty,
        })
    }

    fn parse_logor(&mut self) -> Result<Expr> {
        let mut e = self.parse_logand()?;
        while self.consume_punct("||") {
            let r = self.parse_logand()?;
            e = self.mk_binary(BinOp::LogOr, e, r)?;
        }
        Ok(e)
    }

    fn parse_logand(&mut self) -> Result<Expr> {
        let mut e = self.parse_bitor()?;
        while self.consume_punct("&&") {
            let r = self.parse_bitor()?;
            e = self.mk_binary(BinOp::LogAnd, e, r)?;
        }
        Ok(e)
    }

    fn parse_bitor(&mut self) -> Result<Expr> {
        let mut e = self.parse_bitxor()?;
        while self.consume_punct("|") {
            let r = self.parse_bitxor()?;
            e = self.mk_binary(BinOp::BitOr, e, r)?;
        }
        Ok(e)
    }

    fn parse_bitxor(&mut self) -> Result<Expr> {
        let mut e = self.parse_bitand()?;
        while self.consume_punct("^") {
            let r = self.parse_bitand()?;
            e = self.mk_binary(BinOp::BitXor, e, r)?;
        }
        Ok(e)
    }

    fn parse_bitand(&mut self) -> Result<Expr> {
        let mut e = self.parse_eq()?;
        while self.consume_punct("&") {
            let r = self.parse_eq()?;
            e = self.mk_binary(BinOp::BitAnd, e, r)?;
        }
        Ok(e)
    }

    fn parse_eq(&mut self) -> Result<Expr> {
        let mut e = self.parse_rel()?;
        loop {
            if self.consume_punct("==") {
                let r = self.parse_rel()?;
                e = self.mk_binary(BinOp::Eq, e, r)?;
            } else if self.consume_punct("!=") {
                let r = self.parse_rel()?;
                e = self.mk_binary(BinOp::Ne, e, r)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_rel(&mut self) -> Result<Expr> {
        let mut e = self.parse_shift()?;
        loop {
            if self.consume_punct("<") {
                let r = self.parse_shift()?;
                e = self.mk_binary(BinOp::Lt, e, r)?;
            } else if self.consume_punct("<=") {
                let r = self.parse_shift()?;
                e = self.mk_binary(BinOp::Le, e, r)?;
            } else if self.consume_punct(">") {
                let r = self.parse_shift()?;
                e = self.mk_binary(BinOp::Gt, e, r)?;
            } else if self.consume_punct(">=") {
                let r = self.parse_shift()?;
                e = self.mk_binary(BinOp::Ge, e, r)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_shift(&mut self) -> Result<Expr> {
        let mut e = self.parse_add()?;
        loop {
            if self.consume_punct("<<") {
                let r = self.parse_add()?;
                e = self.mk_binary(BinOp::Shl, e, r)?;
            } else if self.consume_punct(">>") {
                let r = self.parse_add()?;
                e = self.mk_binary(BinOp::Shr, e, r)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_add(&mut self) -> Result<Expr> {
        let mut e = self.parse_mul()?;
        loop {
            if self.consume_punct("+") {
                let r = self.parse_mul()?;
                e = self.mk_binary(BinOp::Add, e, r)?;
            } else if self.consume_punct("-") {
                let r = self.parse_mul()?;
                e = self.mk_binary(BinOp::Sub, e, r)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_mul(&mut self) -> Result<Expr> {
        let mut e = self.parse_cast()?;
        loop {
            if self.consume_punct("*") {
                let r = self.parse_cast()?;
                e = self.mk_binary(BinOp::Mul, e, r)?;
            } else if self.consume_punct("/") {
                let r = self.parse_cast()?;
                e = self.mk_binary(BinOp::Div, e, r)?;
            } else if self.consume_punct("%") {
                let r = self.parse_cast()?;
                e = self.mk_binary(BinOp::Mod, e, r)?;
            } else {
                return Ok(e);
            }
        }
    }

    fn parse_cast(&mut self) -> Result<Expr> {
        if self.peek().is_punct("(") && self.is_typename(self.peek_at(1)) {
            self.pos += 1;
            let ds = self.parse_declspec()?;
            let (name, ty) = self.declarator(ds.ty)?;
            self.skip_attributes()?;
            if name.is_some() {
                return self.err("unexpected identifier in type name");
            }
            self.expect_punct(")")?;
            let e = self.parse_cast()?;
            let ty = ty.decay();
            return Ok(Expr {
                kind: ExprKind::Cast(Box::new(e)),
                ty,
            });
        }
        self.parse_unary()
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.consume_punct("+") {
            let e = decay(self.parse_cast()?);
            let ty = promote(&e.ty);
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::Plus, Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("-") {
            let e = decay(self.parse_cast()?);
            if !e.ty.is_integer() {
                return self.err("unary '-' requires an integer operand");
            }
            let ty = promote(&e.ty);
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::Neg, Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("!") {
            let e = decay(self.parse_cast()?);
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::Not, Box::new(e)),
                ty: Type::Int,
            });
        }
        if self.consume_punct("~") {
            let e = decay(self.parse_cast()?);
            if !e.ty.is_integer() {
                return self.err("unary '~' requires an integer operand");
            }
            let ty = promote(&e.ty);
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::BitNot, Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("&") {
            let e = self.parse_cast()?;
            if !is_lvalue(&e) && !matches!(e.kind, ExprKind::Str(_)) {
                return self.err("operand of '&' is not an lvalue");
            }
            let ty = Type::Ptr(Box::new(e.ty.clone()));
            return Ok(Expr {
                kind: ExprKind::Addr(Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("*") {
            let e = decay(self.parse_cast()?);
            let ty = match e.ty.pointee() {
                Some(t) => t.clone(),
                None => return self.err("operand of '*' is not a pointer"),
            };
            return Ok(Expr {
                kind: ExprKind::Deref(Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("++") {
            let e = self.parse_unary()?;
            if !is_lvalue(&e) || e.ty.is_array() || e.ty.is_function() {
                return self.err("operand of '++' is not a modifiable lvalue");
            }
            if !e.ty.is_integer() && !e.ty.is_pointer() {
                return self.err("operand of '++' has invalid type");
            }
            let ty = e.ty.clone();
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::PreInc, Box::new(e)),
                ty,
            });
        }
        if self.consume_punct("--") {
            let e = self.parse_unary()?;
            if !is_lvalue(&e) || e.ty.is_array() || e.ty.is_function() {
                return self.err("operand of '--' is not a modifiable lvalue");
            }
            if !e.ty.is_integer() && !e.ty.is_pointer() {
                return self.err("operand of '--' has invalid type");
            }
            let ty = e.ty.clone();
            return Ok(Expr {
                kind: ExprKind::Unary(UnOp::PreDec, Box::new(e)),
                ty,
            });
        }
        if self.consume_ident("sizeof") {
            let ty = if self.peek().is_punct("(") && self.is_typename(self.peek_at(1)) {
                self.pos += 1;
                let ds = self.parse_declspec()?;
                let (name, ty) = self.declarator(ds.ty)?;
                if name.is_some() {
                    return self.err("unexpected identifier in sizeof type name");
                }
                self.expect_punct(")")?;
                ty
            } else {
                let e = self.parse_unary()?;
                e.ty.clone()
            };
            let size = ty.size_of(&self.ctx) as i64;
            return Ok(Expr {
                kind: ExprKind::Num(size),
                ty: Type::ULong,
            });
        }
        if self.consume_ident("_Alignof") || self.consume_ident("__alignof__") {
            let ty = if self.peek().is_punct("(") && self.is_typename(self.peek_at(1)) {
                self.pos += 1;
                let ds = self.parse_declspec()?;
                let (name, ty) = self.declarator(ds.ty)?;
                if name.is_some() {
                    return self.err("unexpected identifier in alignof type name");
                }
                self.expect_punct(")")?;
                ty
            } else {
                let e = self.parse_unary()?;
                e.ty.clone()
            };
            let align = ty.align_of(&self.ctx) as i64;
            return Ok(Expr {
                kind: ExprKind::Num(align),
                ty: Type::ULong,
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            if self.consume_punct("[") {
                let idx = decay(self.parse_expr()?);
                self.expect_punct("]")?;
                let sum = self.mk_binary(BinOp::Add, e, idx)?;
                let ty = match sum.ty.pointee() {
                    Some(t) => t.clone(),
                    None => return self.err("subscripted value is not a pointer"),
                };
                e = Expr {
                    kind: ExprKind::Deref(Box::new(sum)),
                    ty,
                };
                continue;
            }
            if self.consume_punct("(") {
                let callee = decay(e);
                let mut args = Vec::new();
                if !self.consume_punct(")") {
                    loop {
                        let a = decay(self.parse_assign()?);
                        args.push(a);
                        if self.consume_punct(",") {
                            continue;
                        }
                        self.expect_punct(")")?;
                        break;
                    }
                }
                let ret = match callee.ty.func_parts() {
                    Some((r, _, _)) => r.clone(),
                    None => return self.err("called object is not a function"),
                };
                if ret.is_struct_or_union() {
                    return self.err("struct/union return values are not supported");
                }
                e = Expr {
                    kind: ExprKind::Call(Box::new(callee), args),
                    ty: ret,
                };
                continue;
            }
            if self.consume_punct(".") {
                let name = self.expect_ident()?.text;
                let (offset, ty) = self.member_of(&e.ty, &name)?;
                e = Expr {
                    kind: ExprKind::Member(Box::new(e), offset),
                    ty,
                };
                continue;
            }
            if self.consume_punct("->") {
                let base = decay(e);
                let pointee = match base.ty.pointee() {
                    Some(t) => t.clone(),
                    None => return self.err("operand of '->' is not a pointer"),
                };
                let name = self.expect_ident()?.text;
                let (offset, ty) = self.member_of(&pointee, &name)?;
                let deref = Expr {
                    kind: ExprKind::Deref(Box::new(base)),
                    ty: pointee,
                };
                e = Expr {
                    kind: ExprKind::Member(Box::new(deref), offset),
                    ty,
                };
                continue;
            }
            if self.consume_punct("++") {
                if !is_lvalue(&e) || e.ty.is_array() || e.ty.is_function() {
                    return self.err("operand of '++' is not a modifiable lvalue");
                }
                if !e.ty.is_integer() && !e.ty.is_pointer() {
                    return self.err("operand of '++' has invalid type");
                }
                let ty = e.ty.clone();
                e = Expr {
                    kind: ExprKind::Unary(UnOp::PostInc, Box::new(e)),
                    ty,
                };
                continue;
            }
            if self.consume_punct("--") {
                if !is_lvalue(&e) || e.ty.is_array() || e.ty.is_function() {
                    return self.err("operand of '--' is not a modifiable lvalue");
                }
                if !e.ty.is_integer() && !e.ty.is_pointer() {
                    return self.err("operand of '--' has invalid type");
                }
                let ty = e.ty.clone();
                e = Expr {
                    kind: ExprKind::Unary(UnOp::PostDec, Box::new(e)),
                    ty,
                };
                continue;
            }
            break;
        }
        Ok(e)
    }

    fn member_of(&self, ty: &Type, name: &str) -> Result<(usize, Type)> {
        let id = match self.ctx.struct_id(ty) {
            Some(id) => id,
            None => return self.err("member access on non-struct/union type"),
        };
        if !self.ctx.structs[id].complete {
            return self.err("member access on incomplete type");
        }
        match self.ctx.find_member(id, name) {
            Some(m) => Ok((m.offset, m.ty.clone())),
            None => self.err(format!("no member named '{}'", name)),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        if self.consume_punct("(") {
            let e = self.parse_expr()?;
            self.expect_punct(")")?;
            return Ok(e);
        }
        let t = self.peek().clone();
        match t.kind {
            TokKind::Num => {
                self.pos += 1;
                Ok(Expr {
                    kind: ExprKind::Num(t.ival),
                    ty: num_type(&t),
                })
            }
            TokKind::Char => {
                self.pos += 1;
                Ok(Expr {
                    kind: ExprKind::Num(t.ival),
                    ty: Type::Int,
                })
            }
            TokKind::Str => {
                let mut bytes = Vec::new();
                while self.peek().kind == TokKind::Str {
                    bytes.extend_from_slice(&self.peek().sval);
                    self.pos += 1;
                }
                let ty = Type::Array(Box::new(Type::Char), bytes.len() + 1);
                Ok(Expr {
                    kind: ExprKind::Str(bytes),
                    ty,
                })
            }
            TokKind::Ident => {
                self.pos += 1;
                match self.lookup(&t.text) {
                    Some(Sym::EnumConst(v)) => Ok(Expr {
                        kind: ExprKind::Num(v),
                        ty: Type::Int,
                    }),
                    Some(Sym::Var(id)) => Ok(Expr {
                        kind: ExprKind::Var(id),
                        ty: self.objs[id].ty.clone(),
                    }),
                    Some(Sym::Typedef(_)) => Err(t.error("unexpected typedef name in expression")),
                    None if t.text == "__builtin_offsetof" => {
                        self.expect_punct("(")?;
                        let ds = self.parse_declspec()?;
                        let (name, ty) = self.declarator(ds.ty)?;
                        self.skip_attributes()?;
                        if name.is_some() {
                            return self.err("unexpected identifier in offsetof type");
                        }
                        self.expect_punct(",")?;
                        let member = self.expect_ident()?.text;
                        self.expect_punct(")")?;
                        let (offset, _) = self.member_of(&ty, &member)?;
                        Ok(Expr {
                            kind: ExprKind::Num(offset as i64),
                            ty: Type::ULong,
                        })
                    }
                    None if t.text == "__func__" => {
                        let bytes = self.current_func_name.clone().into_bytes();
                        let ty = Type::Array(Box::new(Type::Char), bytes.len() + 1);
                        Ok(Expr {
                            kind: ExprKind::Str(bytes),
                            ty,
                        })
                    }
                    None => {
                        let ty = Type::Func {
                            ret: Box::new(Type::Int),
                            params: Vec::new(),
                            variadic: false,
                        };
                        let id = self.declare_function(&t.text, ty.clone(), false, false)?;
                        Ok(Expr {
                            kind: ExprKind::Var(id),
                            ty,
                        })
                    }
                }
            }
            _ => Err(t.error("expected expression")),
        }
    }

    fn mk_binary(&mut self, op: BinOp, lhs: Expr, rhs: Expr) -> Result<Expr> {
        let lhs = decay(lhs);
        let rhs = decay(rhs);
        let ty = match op {
            BinOp::Add => {
                if lhs.ty.is_pointer() && rhs.ty.is_integer() {
                    lhs.ty.clone()
                } else if rhs.ty.is_pointer() && lhs.ty.is_integer() {
                    rhs.ty.clone()
                } else if lhs.ty.is_integer() && rhs.ty.is_integer() {
                    usual_arith(&lhs.ty, &rhs.ty)
                } else {
                    return self.err("invalid operands to '+'");
                }
            }
            BinOp::Sub => {
                if lhs.ty.is_pointer() && rhs.ty.is_integer() {
                    lhs.ty.clone()
                } else if lhs.ty.is_pointer() && rhs.ty.is_pointer() {
                    Type::Long
                } else if lhs.ty.is_integer() && rhs.ty.is_integer() {
                    usual_arith(&lhs.ty, &rhs.ty)
                } else {
                    return self.err("invalid operands to '-'");
                }
            }
            BinOp::Mul | BinOp::Div | BinOp::Mod => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return self.err("invalid operands to arithmetic operator");
                }
                usual_arith(&lhs.ty, &rhs.ty)
            }
            BinOp::Shl | BinOp::Shr => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return self.err("invalid operands to shift operator");
                }
                promote(&lhs.ty)
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => {
                if !(lhs.ty.is_integer() || lhs.ty.is_pointer())
                    || !(rhs.ty.is_integer() || rhs.ty.is_pointer())
                {
                    return self.err("invalid operands to comparison");
                }
                Type::Int
            }
            BinOp::BitAnd | BinOp::BitXor | BinOp::BitOr => {
                if !lhs.ty.is_integer() || !rhs.ty.is_integer() {
                    return self.err("invalid operands to bitwise operator");
                }
                usual_arith(&lhs.ty, &rhs.ty)
            }
            BinOp::LogAnd | BinOp::LogOr => {
                if !(lhs.ty.is_integer() || lhs.ty.is_pointer())
                    || !(rhs.ty.is_integer() || rhs.ty.is_pointer())
                {
                    return self.err("invalid operands to logical operator");
                }
                Type::Int
            }
        };
        Ok(Expr {
            kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
            ty,
        })
    }

    fn eval_const(&self, e: &Expr) -> Result<i64> {
        match &e.kind {
            ExprKind::Num(v) => Ok(*v),
            ExprKind::Cast(inner) => self.eval_const(inner),
            ExprKind::Unary(op, inner) => {
                let v = self.eval_const(inner)?;
                Ok(match op {
                    UnOp::Plus => v,
                    UnOp::Neg => v.wrapping_neg(),
                    UnOp::Not => (v == 0) as i64,
                    UnOp::BitNot => !v,
                    _ => return Err(e_error("non-constant expression")),
                })
            }
            ExprKind::Binary(op, a, b) => {
                let x = self.eval_const(a)?;
                let y = self.eval_const(b)?;
                Ok(match op {
                    BinOp::Add => x.wrapping_add(y),
                    BinOp::Sub => x.wrapping_sub(y),
                    BinOp::Mul => x.wrapping_mul(y),
                    BinOp::Div => {
                        if y == 0 {
                            return Err(e_error("division by zero in constant expression"));
                        }
                        x.wrapping_div(y)
                    }
                    BinOp::Mod => {
                        if y == 0 {
                            return Err(e_error("division by zero in constant expression"));
                        }
                        x.wrapping_rem(y)
                    }
                    BinOp::Shl => x.wrapping_shl(y as u32),
                    BinOp::Shr => x.wrapping_shr(y as u32),
                    BinOp::Lt => (x < y) as i64,
                    BinOp::Le => (x <= y) as i64,
                    BinOp::Gt => (x > y) as i64,
                    BinOp::Ge => (x >= y) as i64,
                    BinOp::Eq => (x == y) as i64,
                    BinOp::Ne => (x != y) as i64,
                    BinOp::BitAnd => x & y,
                    BinOp::BitXor => x ^ y,
                    BinOp::BitOr => x | y,
                    BinOp::LogAnd => (x != 0 && y != 0) as i64,
                    BinOp::LogOr => (x != 0 || y != 0) as i64,
                })
            }
            ExprKind::Cond(c, a, b) => {
                if self.eval_const(c)? != 0 {
                    self.eval_const(a)
                } else {
                    self.eval_const(b)
                }
            }
            ExprKind::Comma(_, b) => self.eval_const(b),
            _ => Err(e_error("non-constant expression")),
        }
    }
}

fn e_error(msg: &str) -> Error {
    Error::plain(msg)
}

fn decay(e: Expr) -> Expr {
    if e.ty.is_array() || e.ty.is_function() {
        let ty = e.ty.decay();
        Expr {
            kind: ExprKind::Cast(Box::new(e)),
            ty,
        }
    } else {
        e
    }
}

fn is_lvalue(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::Var(_) | ExprKind::Deref(_) | ExprKind::Member(_, _)
    )
}

fn is_null_const(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Num(v) => *v == 0,
        ExprKind::Cast(inner) => is_null_const(inner),
        _ => false,
    }
}

fn num_type(t: &Token) -> Type {
    let v = t.ival;
    if t.is_unsigned {
        if t.is_long {
            Type::ULong
        } else if (v as u64) <= u32::MAX as u64 {
            Type::UInt
        } else {
            Type::ULong
        }
    } else if t.is_long {
        Type::Long
    } else if v >= i32::MIN as i64 && v <= i32::MAX as i64 {
        Type::Int
    } else if v >= 0 && v <= u32::MAX as i64 {
        Type::UInt
    } else {
        Type::Long
    }
}

fn infer_array_size(ty: Type, init: &Option<Init>) -> Result<Type> {
    if let Type::Array(elem, 0) = ty {
        let n = match init {
            Some(Init::Str(s)) => s.len() + 1,
            Some(Init::List(l)) => l.len(),
            Some(Init::Expr(_)) => {
                return Err(Error::plain("array initializer must be a brace list or string"))
            }
            None => 0,
        };
        return Ok(Type::Array(elem, n));
    }
    if let (Type::Array(elem, n), Some(Init::Str(s))) = (&ty, init) {
        if s.len() + 1 > *n && *n != 0 {
            return Err(Error::plain("string literal is too long for array"));
        }
        let _ = elem;
    }
    Ok(ty)
}
